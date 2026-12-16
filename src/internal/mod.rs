//! Internal control-plane adapters over the M1-service contract.

mod contract;
pub mod imap_sync;
pub mod protocol;

#[cfg(unix)]
pub mod rpc;
