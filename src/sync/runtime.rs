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
pub async fn run_scheduler<F, Fut, E>(
    scheduler: Arc<SyncScheduler>,
    mut synchronize: F,
    mut shutdown: watch::Receiver<bool>,
    tick: Duration,
) where
    F: FnMut(SyncJob) -> Fut + Send,
    Fut: Future<Output = std::result::Result<SyncReport, E>> + Send,
    E: Display,
{
    loop {
        scheduler.enqueue_due(epoch_seconds());
        while let Some(job) = scheduler.next_job() {
            let result = synchronize(job.clone()).await;
            scheduler.complete(&job);
            match result {
                Ok(report) => log::info!(
                    "synchronized account {} ({} mailboxes, {} messages, {} downloads)",
                    job.account,
                    report.mailboxes_synced,
                    report.messages_discovered,
                    report.content_downloads_scheduled
                ),
                Err(error) => {
                    scheduler.record_failure(job.account, epoch_seconds());
                    log::warn!("synchronization of account {} failed: {error}", job.account)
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
    async fn failed_account_is_retried_on_the_next_poll() {
        let scheduler = Arc::new(SyncScheduler::new(SchedulerConfig {
            polling_interval: Duration::from_millis(20),
            full_reconciliation_interval: Duration::from_secs(3600),
            idle_timeout: Duration::from_secs(60),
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
            receiver,
            Duration::from_millis(5),
        ));

        tokio::time::sleep(Duration::from_millis(120)).await;
        shutdown.send(true).unwrap();
        runner.await.unwrap();
        assert!(attempts.load(Ordering::SeqCst) >= 2);
    }
}
