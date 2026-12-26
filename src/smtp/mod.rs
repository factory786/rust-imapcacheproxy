//! SMTP submission for locally composed messages.

mod client;
mod worker;

pub use client::{submit, SmtpMessage};
pub use worker::{
    start_outbox_worker, submit_due_outbox, OutboxAccount, OutboxReport, OutboxWorkerRuntime,
};
