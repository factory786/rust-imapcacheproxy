//! Typed global configuration settings managed by the command-line editor.

use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;

use crate::error::{Error, Result};

/// One startup configuration field that `config set` and `config unset` can edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigOption {
    LocalAddr,
    AllowExternalListener,
    MaxFetchBytes,
    MaxConcurrentFetches,
    PollingIntervalSeconds,
    FullReconciliationIntervalSeconds,
    ReloadIntervalSeconds,
    CachedOnlyServing,
    LogLevel,
    ControlSocket,
    SecretMemoryTtlSeconds,
}

impl ConfigOption {
    pub fn parse(input: &str) -> Result<Self> {
        let normalized = input.trim().to_ascii_lowercase().replace('-', "_");
        match normalized.as_str() {
            "local_addr" => Ok(Self::LocalAddr),
            "allow_external_listener" => Ok(Self::AllowExternalListener),
            "max_fetch_bytes" => Ok(Self::MaxFetchBytes),
            "max_concurrent_fetches" => Ok(Self::MaxConcurrentFetches),
            "polling_interval_seconds" => Ok(Self::PollingIntervalSeconds),
            "full_reconciliation_interval_seconds" => Ok(Self::FullReconciliationIntervalSeconds),
            "reload_interval_seconds" => Ok(Self::ReloadIntervalSeconds),
            "cached_only_serving" => Ok(Self::CachedOnlyServing),
            "log_level" => Ok(Self::LogLevel),
            "control_socket" => Ok(Self::ControlSocket),
            "secret_memory_ttl_seconds" | "secret_ttl" | "secret_ttl_seconds" | "ttl" | "sttl" => {
                Ok(Self::SecretMemoryTtlSeconds)
            }
            _ => Err(Error::Config(format!(
                "unknown configuration option {input}; expected local-addr, \
                 allow-external-listener, max-fetch-bytes, max-concurrent-fetches, \
                 polling-interval-seconds, full-reconciliation-interval-seconds, \
                 reload-interval-seconds, cached-only-serving, log-level, control-socket, or \
                 secret-ttl"
            ))),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::LocalAddr => "local-addr",
            Self::AllowExternalListener => "allow-external-listener",
            Self::MaxFetchBytes => "max-fetch-bytes",
            Self::MaxConcurrentFetches => "max-concurrent-fetches",
            Self::PollingIntervalSeconds => "polling-interval-seconds",
            Self::FullReconciliationIntervalSeconds => "full-reconciliation-interval-seconds",
            Self::ReloadIntervalSeconds => "reload-interval-seconds",
            Self::CachedOnlyServing => "cached-only-serving",
            Self::LogLevel => "log-level",
            Self::ControlSocket => "control-socket",
            Self::SecretMemoryTtlSeconds => "secret-ttl",
        }
    }

    pub fn config_key(self) -> &'static str {
        match self {
            Self::LocalAddr => "local_addr",
            Self::AllowExternalListener => "allow_external_listener",
            Self::MaxFetchBytes => "max_fetch_bytes",
            Self::MaxConcurrentFetches => "max_concurrent_fetches",
            Self::PollingIntervalSeconds => "polling_interval_seconds",
            Self::FullReconciliationIntervalSeconds => "full_reconciliation_interval_seconds",
            Self::ReloadIntervalSeconds => "reload_interval_seconds",
            Self::CachedOnlyServing => "cached_only_serving",
            Self::LogLevel => "log_level",
            Self::ControlSocket => "control_socket",
            Self::SecretMemoryTtlSeconds => "secret_memory_ttl_seconds",
        }
    }

    pub fn parse_value(self, input: &str) -> Result<ConfigValue> {
        let input = input.trim();
        if input.is_empty() {
            return Err(Error::Config(format!(
                "configuration option {} requires a value",
                self.name()
            )));
        }
        match self {
            Self::LocalAddr => input
                .parse::<SocketAddr>()
                .map(ConfigValue::SocketAddr)
                .map_err(|_| self.invalid_value(input, "an IP address and port")),
            Self::AllowExternalListener | Self::CachedOnlyServing => parse_bool(input)
                .map(ConfigValue::Bool)
                .ok_or_else(|| self.invalid_value(input, "true or false")),
            Self::MaxFetchBytes
            | Self::PollingIntervalSeconds
            | Self::FullReconciliationIntervalSeconds
            | Self::ReloadIntervalSeconds
            | Self::SecretMemoryTtlSeconds => input
                .parse::<u64>()
                .map(ConfigValue::U64)
                .map_err(|_| self.invalid_value(input, "a non-negative integer")),
            Self::MaxConcurrentFetches => input
                .parse::<usize>()
                .map(ConfigValue::Usize)
                .map_err(|_| self.invalid_value(input, "a non-negative integer")),
            Self::LogLevel => Ok(ConfigValue::String(input.to_string())),
            Self::ControlSocket => Ok(ConfigValue::Path(PathBuf::from(input))),
        }
    }

    fn invalid_value(self, input: &str, expected: &str) -> Error {
        Error::Config(format!(
            "invalid value {input} for configuration option {}; expected {expected}",
            self.name()
        ))
    }
}

/// A typed global configuration value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigValue {
    U64(u64),
    Usize(usize),
    Bool(bool),
    String(String),
    SocketAddr(SocketAddr),
    Path(PathBuf),
}

impl fmt::Display for ConfigValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::U64(value) => write!(formatter, "{value}"),
            Self::Usize(value) => write!(formatter, "{value}"),
            Self::Bool(value) => write!(formatter, "{value}"),
            Self::String(value) => write!(formatter, "{value}"),
            Self::SocketAddr(value) => write!(formatter, "{value}"),
            Self::Path(value) => write!(formatter, "{}", value.display()),
        }
    }
}

fn parse_bool(input: &str) -> Option<bool> {
    match input.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hyphenated_names_and_values() {
        assert_eq!(
            ConfigOption::parse("polling-interval-seconds").unwrap(),
            ConfigOption::PollingIntervalSeconds
        );
        assert_eq!(
            ConfigOption::parse("local_addr").unwrap(),
            ConfigOption::LocalAddr
        );
        assert_eq!(
            ConfigOption::AllowExternalListener
                .parse_value("yes")
                .unwrap(),
            ConfigValue::Bool(true)
        );
        assert_eq!(
            ConfigOption::LocalAddr
                .parse_value("127.0.0.1:1143")
                .unwrap(),
            ConfigValue::SocketAddr("127.0.0.1:1143".parse().unwrap())
        );
        assert!(ConfigOption::MaxFetchBytes.parse_value("0").is_ok());
        assert!(ConfigOption::MaxFetchBytes.parse_value("many").is_err());
        assert_eq!(
            ConfigOption::parse("secret-ttl").unwrap(),
            ConfigOption::SecretMemoryTtlSeconds
        );
        assert_eq!(
            ConfigOption::SecretMemoryTtlSeconds
                .parse_value("3600")
                .unwrap(),
            ConfigValue::U64(3600)
        );
    }
}
