//! Per-account synchronization job scheduling.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use crate::mailbox::{AccountId, MailboxId};

/// Kind of synchronization work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyncJobKind {
    Initial,
    Incremental,
    FullReconciliation,
    Idle,
    Manual,
    BodyDownload,
}

impl SyncJobKind {
    /// Metadata work takes priority over bulk body downloads.
    pub const fn is_metadata(self) -> bool {
        !matches!(self, SyncJobKind::BodyDownload)
    }

    pub const fn priority(self) -> u8 {
        if self.is_metadata() {
            0
        } else {
            1
        }
    }
}

/// One queued synchronization job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncJob {
    pub account: AccountId,
    pub kind: SyncJobKind,
    pub enqueued_at: i64,
}

/// Scheduler intervals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerConfig {
    pub polling_interval: Duration,
    pub full_reconciliation_interval: Duration,
    pub idle_timeout: Duration,
    /// Hard limit for one queued synchronization job.
    pub job_timeout: Duration,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            polling_interval: Duration::from_secs(5 * 60),
            full_reconciliation_interval: Duration::from_secs(24 * 60 * 60),
            idle_timeout: Duration::from_secs(29 * 60),
            job_timeout: Duration::from_secs(10 * 60),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct AccountSchedule {
    next_poll: i64,
    next_full: i64,
    backoff_seconds: u64,
}

#[derive(Default)]
struct SchedulerState {
    queued: Vec<SyncJob>,
    active: HashSet<(AccountId, SyncJobKind)>,
    schedules: HashMap<AccountId, AccountSchedule>,
    /// Client demand for one mailbox: coalesced, keyed by mailbox, ordered by
    /// the sequence of the latest request so the newest demand runs first.
    demand: HashMap<(AccountId, MailboxId), u64>,
    /// Demand already claimed by a worker. A claimed entry stays until the
    /// worker finishes, so a pass starting meanwhile cannot claim it twice;
    /// a newer request during the claim re-queues it (see `clear_demand`).
    claimed_demand: HashMap<(AccountId, MailboxId), u64>,
}

/// Queues synchronization jobs with duplicate suppression and priority.
pub struct SyncScheduler {
    config: SchedulerConfig,
    state: Mutex<SchedulerState>,
    /// Monotonic sequence stamped on each demand request; also the version
    /// used by the demand watch channel to wake waiting workers.
    demand_sequence: AtomicU64,
    demand_watch: tokio::sync::watch::Sender<u64>,
}

impl SyncScheduler {
    pub fn new(config: SchedulerConfig) -> Self {
        let (demand_watch, _) = tokio::sync::watch::channel(0);
        Self {
            config,
            state: Mutex::new(SchedulerState::default()),
            demand_sequence: AtomicU64::new(1),
            demand_watch,
        }
    }

    /// Record that a client wants `mailbox` synchronized next. Repeated
    /// requests coalesce into one entry carrying the newest sequence, and
    /// waiting workers are woken. Returns the stamped sequence.
    pub fn request_mailbox(&self, account: AccountId, mailbox: MailboxId) -> u64 {
        let sequence = self.demand_sequence.fetch_add(1, Ordering::SeqCst);
        {
            let mut state = self.lock();
            state.demand.insert((account, mailbox), sequence);
        }
        let _ = self.demand_watch.send(sequence);
        sequence
    }

    /// Subscribe to demand notifications. The receiver observes every
    /// `request_mailbox` stamp, including ones already claimed.
    pub fn demand_receiver(&self) -> tokio::sync::watch::Receiver<u64> {
        self.demand_watch.subscribe()
    }

    /// Claim the newest unclaimed demand for `account`, returning the mailbox
    /// and its demand sequence. Claimed demand is invisible to other workers
    /// until `clear_demand` finishes it.
    pub fn claim_demand(&self, account: AccountId) -> Option<(MailboxId, u64)> {
        let mut state = self.lock();
        let ((_, mailbox), sequence) = state
            .demand
            .iter()
            .filter(|((demand_account, _), _)| *demand_account == account)
            .max_by_key(|(_, sequence)| **sequence)
            .map(|(key, sequence)| (*key, *sequence))?;
        state.demand.remove(&(account, mailbox));
        state.claimed_demand.insert((account, mailbox), sequence);
        Some((mailbox, sequence))
    }

    /// Claim demand for one specific mailbox. Used by the running account
    /// pass so the parallel worker cannot run the same demand again.
    pub fn claim_mailbox_demand(&self, account: AccountId, mailbox: MailboxId) -> Option<u64> {
        let mut state = self.lock();
        let key = (account, mailbox);
        let sequence = state.demand.remove(&key)?;
        state.claimed_demand.insert(key, sequence);
        Some(sequence)
    }

    /// Return a claimed demand to the pending set when no connection slot is
    /// free. A newer request that arrived during the claim stays pending and
    /// is not overwritten. Wakes waiting workers and the running pass.
    pub fn requeue_demand(&self, account: AccountId, mailbox: MailboxId, sequence: u64) {
        let key = (account, mailbox);
        let wake = {
            let mut state = self.lock();
            if state.claimed_demand.get(&key) != Some(&sequence) {
                return;
            }
            state.claimed_demand.remove(&key);
            *state.demand.entry(key).or_insert(sequence)
        };
        let _ = self.demand_watch.send(wake);
    }

    /// Newest-first mailbox order among `mailboxes` demands still unclaimed.
    /// Pure peek: nothing is claimed or removed.
    pub fn demanded_mailboxes(
        &self,
        account: AccountId,
        mailboxes: &[MailboxId],
    ) -> Vec<MailboxId> {
        let state = self.lock();
        let mut demanded: Vec<(MailboxId, u64)> = mailboxes
            .iter()
            .filter_map(|mailbox| {
                state
                    .demand
                    .get(&(account, *mailbox))
                    .map(|sequence| (*mailbox, *sequence))
            })
            .collect();
        demanded.sort_by_key(|(_, sequence)| std::cmp::Reverse(*sequence));
        demanded.into_iter().map(|(mailbox, _)| mailbox).collect()
    }

    /// Finish a claimed demand. If a newer request arrived while it was being
    /// worked, that request stays pending for the next worker.
    pub fn clear_demand(&self, account: AccountId, mailbox: MailboxId, sequence: u64) {
        let mut state = self.lock();
        if state.claimed_demand.get(&(account, mailbox)) == Some(&sequence) {
            state.claimed_demand.remove(&(account, mailbox));
        }
    }

    /// Whether another worker already claimed this mailbox.
    pub fn is_mailbox_claimed(&self, account: AccountId, mailbox: MailboxId) -> bool {
        self.lock().claimed_demand.contains_key(&(account, mailbox))
    }

    /// Whether `mailbox` still has unclaimed or claimed demand.
    pub fn has_pending_mailbox_demand(&self, account: AccountId, mailbox: MailboxId) -> bool {
        let state = self.lock();
        state.demand.contains_key(&(account, mailbox))
            || state.claimed_demand.contains_key(&(account, mailbox))
    }

    /// Whether any unclaimed demand exists for `account`.
    pub fn has_demand(&self, account: AccountId) -> bool {
        let state = self.lock();
        state
            .demand
            .keys()
            .any(|(demand_account, _)| *demand_account == account)
    }

    /// Drop all demand for an account (unregister or auth failure).
    pub fn clear_account_demand(&self, account: AccountId) {
        let mut state = self.lock();
        state
            .demand
            .retain(|(demand_account, _), _| *demand_account != account);
        state
            .claimed_demand
            .retain(|(demand_account, _), _| *demand_account != account);
    }

    pub fn config(&self) -> SchedulerConfig {
        self.config
    }

    /// Register an account and queue its initial synchronization.
    pub fn register_account(&self, account: AccountId, now: i64) -> bool {
        self.register_account_with_backoff(account, now, 30)
    }

    /// Register an account with its configured failure backoff.
    pub fn register_account_with_backoff(
        &self,
        account: AccountId,
        now: i64,
        backoff_seconds: u64,
    ) -> bool {
        {
            let mut state = self.lock();
            if state.schedules.contains_key(&account) {
                return false;
            }
            state.schedules.insert(
                account,
                AccountSchedule {
                    next_poll: now + self.config.polling_interval.as_secs() as i64,
                    next_full: now + self.config.full_reconciliation_interval.as_secs() as i64,
                    backoff_seconds,
                },
            );
        }
        self.enqueue(account, SyncJobKind::Initial, now)
    }

    /// Delay the next poll after a failed synchronization attempt.
    pub fn record_failure(&self, account: AccountId, now: i64) -> bool {
        let mut state = self.lock();
        let Some(schedule) = state.schedules.get_mut(&account) else {
            return false;
        };
        schedule.next_poll = now.saturating_add(schedule.backoff_seconds as i64);
        true
    }

    /// Return the currently registered accounts.
    pub fn registered_accounts(&self) -> Vec<AccountId> {
        self.lock().schedules.keys().copied().collect()
    }

    /// Remove an account and discard its queued jobs.
    pub fn unregister_account(&self, account: AccountId) -> bool {
        let removed = {
            let mut state = self.lock();
            let removed = state.schedules.remove(&account).is_some();
            state.queued.retain(|job| job.account != account);
            removed
        };
        self.clear_account_demand(account);
        removed
    }

    /// Queue a job once. Active and queued duplicates are rejected.
    pub fn enqueue(&self, account: AccountId, kind: SyncJobKind, now: i64) -> bool {
        let mut state = self.lock();
        let key = (account, kind);
        if state.active.contains(&key)
            || state
                .queued
                .iter()
                .any(|job| job.account == account && job.kind == kind)
        {
            return false;
        }
        state.queued.push(SyncJob {
            account,
            kind,
            enqueued_at: now,
        });
        true
    }

    /// Queue periodic and full-reconciliation jobs that are due.
    pub fn enqueue_due(&self, now: i64) -> Vec<SyncJob> {
        let due = {
            let mut state = self.lock();
            let accounts = state
                .schedules
                .iter()
                .map(|(account, schedule)| (*account, *schedule))
                .collect::<Vec<_>>();
            let mut due = Vec::new();
            for (account, schedule) in accounts {
                if now >= schedule.next_full {
                    state.schedules.insert(
                        account,
                        AccountSchedule {
                            next_poll: now + self.config.polling_interval.as_secs() as i64,
                            next_full: now
                                + self.config.full_reconciliation_interval.as_secs() as i64,
                            backoff_seconds: schedule.backoff_seconds,
                        },
                    );
                    due.push((account, SyncJobKind::FullReconciliation));
                } else if now >= schedule.next_poll {
                    state.schedules.insert(
                        account,
                        AccountSchedule {
                            next_poll: now + self.config.polling_interval.as_secs() as i64,
                            next_full: schedule.next_full,
                            backoff_seconds: schedule.backoff_seconds,
                        },
                    );
                    due.push((account, SyncJobKind::Incremental));
                }
            }
            due
        };
        due.into_iter()
            .filter_map(|(account, kind)| {
                self.enqueue(account, kind, now).then_some(SyncJob {
                    account,
                    kind,
                    enqueued_at: now,
                })
            })
            .collect()
    }

    /// Take the highest-priority queued job.
    pub fn next_job(&self) -> Option<SyncJob> {
        let mut state = self.lock();
        let index = state
            .queued
            .iter()
            .enumerate()
            .min_by_key(|(_, job)| (job.kind.priority(), job.enqueued_at, job.account))
            .map(|(index, _)| index)?;
        let job = state.queued.remove(index);
        state.active.insert((job.account, job.kind));
        Some(job)
    }

    /// Mark an active job complete.
    pub fn complete(&self, job: &SyncJob) -> bool {
        self.lock().active.remove(&(job.account, job.kind))
    }

    pub fn pending(&self) -> usize {
        self.lock().queued.len()
    }

    pub fn active_jobs(&self) -> usize {
        self.lock().active.len()
    }

    pub fn is_pending(&self, account: AccountId, kind: SyncJobKind) -> bool {
        let state = self.lock();
        state.active.contains(&(account, kind))
            || state
                .queued
                .iter()
                .any(|job| job.account == account && job.kind == kind)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SchedulerState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_documented_intervals() {
        let config = SchedulerConfig::default();
        assert_eq!(config.polling_interval, Duration::from_secs(300));
        assert_eq!(
            config.full_reconciliation_interval,
            Duration::from_secs(86_400)
        );
    }

    #[test]
    fn registration_queues_initial_once() {
        let scheduler = SyncScheduler::new(SchedulerConfig::default());
        let account = AccountId::new(1);
        assert!(scheduler.register_account(account, 0));
        assert!(!scheduler.register_account(account, 0));
        let job = scheduler.next_job().unwrap();
        assert_eq!(job.kind, SyncJobKind::Initial);
        assert!(scheduler.complete(&job));
        assert!(scheduler.next_job().is_none());
    }

    #[test]
    fn failed_accounts_use_configured_backoff() {
        let scheduler = SyncScheduler::new(SchedulerConfig::default());
        let account = AccountId::new(1);
        scheduler.register_account_with_backoff(account, 0, 120);
        let job = scheduler.next_job().unwrap();
        assert!(scheduler.complete(&job));
        assert!(scheduler.record_failure(account, 10));
        assert!(scheduler.enqueue_due(129).is_empty());
        assert_eq!(scheduler.enqueue_due(130).len(), 1);
    }

    #[test]
    fn periodic_and_full_reconciliation_are_due_on_schedule() {
        let scheduler = SyncScheduler::new(SchedulerConfig::default());
        let account = AccountId::new(1);
        scheduler.register_account(account, 0);
        scheduler.complete(&scheduler.next_job().unwrap());

        assert!(scheduler.enqueue_due(299).is_empty());
        let periodic = scheduler.enqueue_due(300);
        assert_eq!(periodic.len(), 1);
        assert_eq!(periodic[0].kind, SyncJobKind::Incremental);
        scheduler.complete(&periodic[0]);

        let full = scheduler.enqueue_due(86_400);
        assert_eq!(full.len(), 1);
        assert_eq!(full[0].kind, SyncJobKind::FullReconciliation);
    }

    #[test]
    fn duplicate_active_jobs_are_prevented() {
        let scheduler = SyncScheduler::new(SchedulerConfig::default());
        let account = AccountId::new(1);
        assert!(scheduler.enqueue(account, SyncJobKind::Manual, 0));
        assert!(!scheduler.enqueue(account, SyncJobKind::Manual, 0));
        let job = scheduler.next_job().unwrap();
        assert!(!scheduler.enqueue(account, SyncJobKind::Manual, 0));
        assert!(scheduler.complete(&job));
        assert!(scheduler.enqueue(account, SyncJobKind::Manual, 0));
    }

    #[test]
    fn metadata_jobs_precede_body_downloads() {
        let scheduler = SyncScheduler::new(SchedulerConfig::default());
        let account = AccountId::new(1);
        assert!(scheduler.enqueue(account, SyncJobKind::BodyDownload, 0));
        assert!(scheduler.enqueue(account, SyncJobKind::Manual, 1));
        assert_eq!(scheduler.next_job().unwrap().kind, SyncJobKind::Manual);
        assert_eq!(
            scheduler.next_job().unwrap().kind,
            SyncJobKind::BodyDownload
        );
    }

    #[test]
    fn demand_is_newest_first_coalesced_and_claimed_once() {
        let scheduler = SyncScheduler::new(SchedulerConfig::default());
        let account = AccountId::new(1);
        let inbox = MailboxId::new(1);
        let sent = MailboxId::new(2);
        let first = scheduler.request_mailbox(account, inbox);
        let second = scheduler.request_mailbox(account, sent);
        // A repeat request for INBOX coalesces and becomes the newest demand.
        let third = scheduler.request_mailbox(account, inbox);
        assert!(first < second && second < third);
        assert_eq!(
            scheduler.demanded_mailboxes(account, &[inbox, sent]),
            vec![inbox, sent]
        );
        // Peek does not claim: a second peek sees the same order.
        assert_eq!(
            scheduler.demanded_mailboxes(account, &[sent, inbox]),
            vec![inbox, sent]
        );
        assert_eq!(scheduler.claim_demand(account), Some((inbox, third)));
        // The parallel worker claimed INBOX; the pass must not claim it again.
        assert_eq!(scheduler.claim_demand(account), Some((sent, second)));
        assert_eq!(scheduler.claim_demand(account), None);
        // A request arriving while INBOX is being worked re-queues it.
        let fourth = scheduler.request_mailbox(account, inbox);
        scheduler.clear_demand(account, inbox, third);
        assert_eq!(scheduler.claim_demand(account), Some((inbox, fourth)));
        scheduler.clear_demand(account, sent, second);
        scheduler.clear_demand(account, inbox, fourth);
        assert!(!scheduler.has_demand(account));
    }

    #[test]
    fn requeued_demand_stays_visible_and_keeps_newer_requests() {
        let scheduler = SyncScheduler::new(SchedulerConfig::default());
        let account = AccountId::new(1);
        let inbox = MailboxId::new(1);
        let first = scheduler.request_mailbox(account, inbox);
        assert_eq!(scheduler.claim_demand(account), Some((inbox, first)));
        scheduler.requeue_demand(account, inbox, first);
        assert!(scheduler.has_demand(account));
        assert_eq!(scheduler.claim_mailbox_demand(account, inbox), Some(first));
        // A newer request during a claim must not be replaced by requeue.
        let newer = scheduler.request_mailbox(account, inbox);
        scheduler.requeue_demand(account, inbox, first);
        assert_eq!(scheduler.claim_mailbox_demand(account, inbox), Some(newer));
        scheduler.clear_demand(account, inbox, newer);
        assert!(!scheduler.has_demand(account));
    }

    #[test]
    fn demand_does_not_leak_across_accounts() {
        let scheduler = SyncScheduler::new(SchedulerConfig::default());
        let first_account = AccountId::new(1);
        let second_account = AccountId::new(2);
        let mailbox = MailboxId::new(7);
        scheduler.request_mailbox(first_account, mailbox);
        assert!(!scheduler.has_demand(second_account));
        assert_eq!(scheduler.claim_demand(second_account), None);
        scheduler.clear_account_demand(first_account);
        assert!(!scheduler.has_demand(first_account));
    }

    #[test]
    fn accounts_are_scheduled_independently() {
        let scheduler = SyncScheduler::new(SchedulerConfig::default());
        let first = AccountId::new(1);
        let second = AccountId::new(2);
        scheduler.register_account(first, 0);
        scheduler.register_account(second, 0);
        let first_job = scheduler.next_job().unwrap();
        let second_job = scheduler.next_job().unwrap();
        assert_ne!(first_job.account, second_job.account);
        assert!(scheduler.complete(&first_job));
        assert!(scheduler.is_pending(second_job.account, SyncJobKind::Initial));
        assert!(scheduler.complete(&second_job));
    }
}
