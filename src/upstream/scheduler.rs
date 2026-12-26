//! Per-account synchronization job scheduling.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use crate::mailbox::AccountId;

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
}

/// Queues synchronization jobs with duplicate suppression and priority.
pub struct SyncScheduler {
    config: SchedulerConfig,
    state: Mutex<SchedulerState>,
}

impl SyncScheduler {
    pub fn new(config: SchedulerConfig) -> Self {
        Self {
            config,
            state: Mutex::new(SchedulerState::default()),
        }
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
        let mut state = self.lock();
        let removed = state.schedules.remove(&account).is_some();
        state.queued.retain(|job| job.account != account);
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
