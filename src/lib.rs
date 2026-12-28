//! Foundation modules for the IMAP caching proxy.
//!
//! The project is a persistent, synchronization-based local mailbox with a
//! client-facing IMAP interface. It is not a transparent TCP proxy. This crate
//! currently provides configuration, project-owned domain models, the mailbox
//! backend interface, and atomic filesystem message storage.

pub mod auth;
pub mod auth_attention;
pub mod cli;
pub mod config;
pub mod control;
pub mod database;
pub mod error;
pub mod gui;
pub mod internal;
pub mod keyring;
pub mod mailbox;
mod message_parse;
pub mod notifications;
pub mod oauth;
pub mod secrets;
pub mod server;
pub mod service;
pub mod smtp;
pub mod storage;
pub mod sync;
pub mod upstream;
