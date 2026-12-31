//! SMTP submission for locally composed messages.

mod client;
mod server;
mod worker;

pub use client::{submit, SmtpMessage};
pub use server::{bind as bind_smtp_listener, SmtpFallbackRoute, SmtpListenerHandle, SmtpRoute};
pub use worker::{
    start_outbox_worker, start_outbox_worker_with_global, submit_due_global_outbox,
    submit_due_outbox, GlobalOutboxRoute, OutboxAccount, OutboxReport, OutboxWorkerRuntime,
};
