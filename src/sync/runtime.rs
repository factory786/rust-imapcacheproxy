//! Long-lived synchronization scheduler runtime.

use std::fmt::Display;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::watch;

use crate::upstream::scheduler::{SyncJob, SyncScheduler};

use super::SyncReport;

/// Run queued synchronization jobs until shutdown is requested.
///
/// A failed job is completed and left to the next polling interval, so the
/// scheduler keeps serving local clients and retries without a tight loop.
pub async fn run_scheduler<F, Fut, E, O, OFut>(
    scheduler: Arc<SyncScheduler>,
    mut synchronize: F,
    on_timeout: O,
    mut shutdown: watch::Receiver<bool>,
    tick: Duration,
) where
    F: FnMut(SyncJob) -> Fut + Send,
    Fut: Future<Output = std::result::Result<SyncReport, E>> + Send,
    E: Display,
    O: Fn(SyncJob) -> OFut + Send,
    OFut: Future<Output = ()> + Send,
{
    loop {
        scheduler.enqueue_due(epoch_seconds());
        while let Some(job) = scheduler.next_job() {
            let timeout = scheduler.config().job_timeout;
            let result = tokio::time::timeout(timeout, synchronize(job.clone())).await;
            scheduler.complete(&job);
            match result {
                Ok(Ok(report)) => log::info!(
                    "synchronized account {} ({} mailboxes, {} messages, {} downloads)",
                    job.account,
                    report.mailboxes_synced,
                    report.messages_discovered,
                    report.content_downloads_scheduled
                ),
                Ok(Err(error)) => {
                    scheduler.record_failure(job.account, epoch_seconds());
                    log::warn!("synchronization of account {} failed: {error}", job.account)
                }
                Err(_) => {
                    scheduler.record_failure(job.account, epoch_seconds());
                    log::warn!(
                        "synchronization of account {} exceeded {} seconds; abandoned the job and retrying on the next poll",
                        job.account,
                        timeout.as_secs()
                    );
                    on_timeout(job.clone()).await;
                }
            }
        }

        tokio::select! {
            _ = tokio::time::sleep(tick) => {}
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
        }
    }
}

/// Run one client-demanded mailbox at a time until shutdown.
///
/// Each demand is claimed exactly once. The `synchronize` closure reports
/// whether it ran the mailbox in parallel (`Ok(true)`), could not because no
/// connection slot was free (`Ok(false)` — the running account pass preempts
/// for it instead), or failed (`Err` — the demand is dropped so a broken
/// mailbox cannot spin this worker). Demand arriving while a mailbox is
/// being worked is picked up on the next iteration.
pub async fn run_demand_worker<F, Fut>(
    scheduler: Arc<SyncScheduler>,
    mut synchronize: F,
    mut shutdown: watch::Receiver<bool>,
) where
    F: FnMut(crate::mailbox::AccountId, crate::mailbox::MailboxId) -> Fut + Send,
    Fut: Future<Output = std::result::Result<bool, String>> + Send,
{
    let mut demand = scheduler.demand_receiver();
    loop {
        if *shutdown.borrow() {
            break;
        }
        let mut progressed = false;
        for account in scheduler.registered_accounts() {
            let Some((mailbox, sequence)) = scheduler.claim_demand(account) else {
                continue;
            };
            progressed = true;
            match synchronize(account, mailbox).await {
                Ok(true) => {
                    log::info!(
                        "client-demanded mailbox {} synchronized in parallel for account {}",
                        mailbox,
                        account
                    );
                    scheduler.clear_demand(account, mailbox, sequence);
                }
                Ok(false) => {
                    log::debug!(
                        "no free connection slot for demanded mailbox {} of account {}; the running pass will preempt for it",
                        mailbox,
                        account
                    );
                    scheduler.requeue_demand(account, mailbox, sequence);
                    // Give the running pass a chance to observe the demand and
                    // preempt instead of reclaiming it in a tight loop.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(error) => {
                    log::warn!(
                        "client-demanded mailbox {} synchronization failed for account {}: {error}",
                        mailbox,
                        account
                    );
                    scheduler.clear_demand(account, mailbox, sequence);
                }
            }
        }
        if progressed {
            continue;
        }
        tokio::select! {
            _ = demand.changed() => {}
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
        }
    }
}

pub fn epoch_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::mailbox::AccountId;
    use crate::upstream::scheduler::SchedulerConfig;

    use super::*;

    #[tokio::test]
    async fn hung_job_is_abandoned_and_later_attempts_run() {
        let scheduler = Arc::new(SyncScheduler::new(SchedulerConfig {
            polling_interval: Duration::from_millis(10),
            full_reconciliation_interval: Duration::from_secs(3600),
            idle_timeout: Duration::from_secs(60),
            job_timeout: Duration::from_millis(30),
        }));
        scheduler.register_account(AccountId::new(1), epoch_seconds());

        let attempts = Arc::new(AtomicUsize::new(0));
        let timeouts = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&attempts);
        let timeout_counter = Arc::clone(&timeouts);
        let (shutdown, receiver) = watch::channel(false);
        let runner = tokio::spawn(run_scheduler(
            Arc::clone(&scheduler),
            move |_job| {
                let attempt = counter.fetch_add(1, Ordering::SeqCst);
                async move {
                    if attempt == 0 {
                        tokio::time::sleep(Duration::from_secs(60)).await;
                    }
                    Ok::<_, String>(SyncReport {
                        mailboxes_synced: 1,
                        ..SyncReport::default()
                    })
                }
            },
            move |_job| {
                timeout_counter.fetch_add(1, Ordering::SeqCst);
                async {}
            },
            receiver,
            Duration::from_millis(5),
        ));

        tokio::time::sleep(Duration::from_millis(150)).await;
        shutdown.send(true).unwrap();
        runner.await.unwrap();
        assert!(attempts.load(Ordering::SeqCst) >= 2);
        assert_eq!(timeouts.load(Ordering::SeqCst), 1);
        assert_eq!(scheduler.active_jobs(), 0);
    }

    #[tokio::test]
    async fn demand_worker_claims_each_demand_once() {
        use crate::mailbox::MailboxId;

        let scheduler = Arc::new(SyncScheduler::new(SchedulerConfig::default()));
        let account = AccountId::new(1);
        let first = MailboxId::new(1);
        let second = MailboxId::new(2);
        scheduler.register_account(account, 0);
        scheduler.request_mailbox(account, first);
        // Coalesced repeat: still one claim for this mailbox.
        scheduler.request_mailbox(account, first);
        scheduler.request_mailbox(account, second);

        let claimed = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = Arc::clone(&claimed);
        let (shutdown, receiver) = watch::channel(false);
        let runner = tokio::spawn(run_demand_worker(
            Arc::clone(&scheduler),
            move |claimed_account, mailbox| {
                let seen = Arc::clone(&seen);
                async move {
                    assert_eq!(claimed_account, account);
                    seen.lock().unwrap().push(mailbox);
                    Ok::<_, String>(true)
                }
            },
            receiver,
        ));

        tokio::time::sleep(Duration::from_millis(100)).await;
        shutdown.send(true).unwrap();
        runner.await.unwrap();
        let claimed = claimed.lock().unwrap().clone();
        assert_eq!(claimed.len(), 2, "each mailbox claimed once: {claimed:?}");
        assert!(claimed.contains(&first) && claimed.contains(&second));
        assert!(!scheduler.has_demand(account));
    }

    #[tokio::test]
    async fn demand_worker_requeues_when_no_connection_slot_is_free() {
        use crate::mailbox::MailboxId;

        let scheduler = Arc::new(SyncScheduler::new(SchedulerConfig::default()));
        let account = AccountId::new(1);
        let mailbox = MailboxId::new(1);
        scheduler.register_account(account, 0);
        scheduler.request_mailbox(account, mailbox);

        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&attempts);
        let (shutdown, receiver) = watch::channel(false);
        let runner = tokio::spawn(run_demand_worker(
            Arc::clone(&scheduler),
            move |_claimed_account, _mailbox| {
                let counter = Arc::clone(&counter);
                async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Ok::<_, String>(false)
                }
            },
            receiver,
        ));

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while attempts.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(attempts.load(Ordering::SeqCst) >= 1);
        while !scheduler.has_demand(account) && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(
            scheduler.has_demand(account),
            "a declined demand must remain pending for the running pass"
        );
        shutdown.send(true).unwrap();
        runner.await.unwrap();
    }

    #[tokio::test]
    async fn failed_account_is_retried_on_the_next_poll() {
        let scheduler = Arc::new(SyncScheduler::new(SchedulerConfig {
            polling_interval: Duration::from_millis(20),
            full_reconciliation_interval: Duration::from_secs(3600),
            idle_timeout: Duration::from_secs(60),
            job_timeout: Duration::from_secs(5),
        }));
        scheduler.register_account_with_backoff(AccountId::new(1), epoch_seconds(), 0);

        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&attempts);
        let (shutdown, receiver) = watch::channel(false);
        let runner = tokio::spawn(run_scheduler(
            Arc::clone(&scheduler),
            move |_job| {
                let attempt = counter.fetch_add(1, Ordering::SeqCst);
                async move {
                    if attempt == 0 {
                        Err("upstream unavailable".to_string())
                    } else {
                        Ok(SyncReport {
                            mailboxes_synced: 1,
                            ..SyncReport::default()
                        })
                    }
                }
            },
            |_job| async {},
            receiver,
            Duration::from_millis(5),
        ));

        tokio::time::sleep(Duration::from_millis(120)).await;
        shutdown.send(true).unwrap();
        runner.await.unwrap();
        assert!(attempts.load(Ordering::SeqCst) >= 2);
    }
}
