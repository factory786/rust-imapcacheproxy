//! Generic user-facing notifications with a best-effort desktop backend.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Severity of a user-facing notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeSeverity {
    Info,
    Warning,
    Error,
}

/// A generic notification. It must never contain secret material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub severity: NoticeSeverity,
    pub title: String,
    pub body: String,
    /// Notices with the same key are suppressed during the cooldown window.
    pub dedup_key: Option<String>,
}

impl Notice {
    pub fn new(
        severity: NoticeSeverity,
        title: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        Self {
            severity,
            title: title.into(),
            body: body.into(),
            dedup_key: None,
        }
    }

    pub fn with_dedup_key(mut self, key: impl Into<String>) -> Self {
        self.dedup_key = Some(key.into());
        self
    }
}

/// Backend that delivers one notice.
pub trait NoticeSink: Send + Sync {
    fn send(&self, notice: &Notice) -> Result<(), String>;
}

/// Freedesktop desktop-notification backend.
pub struct DesktopNoticeSink;

impl NoticeSink for DesktopNoticeSink {
    fn send(&self, notice: &Notice) -> Result<(), String> {
        notify_rust::Notification::new()
            .appname("imapcacheproxy")
            .summary(&notice.title)
            .body(&notice.body)
            .show()
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

/// Dispatches generic notices without knowing their source.
pub struct NotificationService {
    sink: Arc<dyn NoticeSink>,
    cooldown: Duration,
    last_sent: Mutex<HashMap<String, Instant>>,
}

impl NotificationService {
    pub fn desktop(cooldown: Duration) -> Self {
        Self::with_sink(Arc::new(DesktopNoticeSink), cooldown)
    }

    pub fn with_sink(sink: Arc<dyn NoticeSink>, cooldown: Duration) -> Self {
        Self {
            sink,
            cooldown,
            last_sent: Mutex::new(HashMap::new()),
        }
    }

    /// Deliver a notice unless its deduplication key is in cooldown.
    ///
    /// A failed delivery does not start the cooldown, so a later startup or
    /// authentication event can retry once the notification service exists.
    pub fn notify(&self, notice: &Notice) -> bool {
        if let Some(key) = &notice.dedup_key {
            let now = Instant::now();
            let last_sent = self
                .last_sent
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if last_sent
                .get(key)
                .is_some_and(|sent| now.duration_since(*sent) < self.cooldown)
            {
                return false;
            }
        }
        match self.sink.send(notice) {
            Ok(()) => {
                if let Some(key) = &notice.dedup_key {
                    self.last_sent
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .insert(key.clone(), Instant::now());
                }
                true
            }
            Err(error) => {
                log::warn!(
                    "desktop notification failed: {error}; {}: {}",
                    notice.title,
                    notice.body
                );
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingSink {
        count: Arc<AtomicUsize>,
        fail: bool,
    }

    impl NoticeSink for CountingSink {
        fn send(&self, _notice: &Notice) -> Result<(), String> {
            self.count.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                Err("no session bus".to_string())
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn deduplicates_notices_during_cooldown() {
        let count = Arc::new(AtomicUsize::new(0));
        let service = NotificationService::with_sink(
            Arc::new(CountingSink {
                count: Arc::clone(&count),
                fail: false,
            }),
            Duration::from_secs(60),
        );
        let notice = Notice::new(NoticeSeverity::Warning, "title", "body").with_dedup_key("key");

        assert!(service.notify(&notice));
        assert!(!service.notify(&notice));
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    struct FlakySink {
        calls: Arc<AtomicUsize>,
    }

    impl NoticeSink for FlakySink {
        fn send(&self, _notice: &Notice) -> Result<(), String> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                Err("notification service was not running".to_string())
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn failed_delivery_does_not_start_cooldown() {
        let calls = Arc::new(AtomicUsize::new(0));
        let service = NotificationService::with_sink(
            Arc::new(FlakySink {
                calls: Arc::clone(&calls),
            }),
            Duration::from_secs(60),
        );
        let notice = Notice::new(NoticeSeverity::Info, "title", "body").with_dedup_key("startup");

        assert!(!service.notify(&notice));
        assert!(service.notify(&notice));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn backend_failure_is_reported_to_log_and_not_panicked() {
        let count = Arc::new(AtomicUsize::new(0));
        let service = NotificationService::with_sink(
            Arc::new(CountingSink { count, fail: true }),
            Duration::from_secs(60),
        );

        assert!(!service.notify(&Notice::new(NoticeSeverity::Error, "title", "body")));
    }
}
