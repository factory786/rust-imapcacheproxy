//! Atomic edits of startup settings in the configuration file.

use std::path::Path;

use toml_edit::{Item, Value};

use crate::error::{Error, Result};

use super::config_command::{ConfigOption, ConfigValue};
use super::policy_edit::edit_file;

/// Set one startup configuration value and validate the result atomically.
pub fn set_global_config(path: &Path, option: ConfigOption, value: ConfigValue) -> Result<()> {
    edit_file(path, true, |document| {
        document[option.config_key()] = Item::Value(config_toml_value(value)?);
        Ok(())
    })
}

/// Remove one startup configuration value so its built-in default applies.
pub fn unset_global_config(path: &Path, option: ConfigOption) -> Result<()> {
    edit_file(path, true, |document| {
        document.remove(option.config_key());
        Ok(())
    })
}

fn config_toml_value(value: ConfigValue) -> Result<Value> {
    match value {
        ConfigValue::U64(value) => i64::try_from(value)
            .map(Value::from)
            .map_err(|_| Error::Config("configuration value is too large for TOML".to_string())),
        ConfigValue::Usize(value) => i64::try_from(value)
            .map(Value::from)
            .map_err(|_| Error::Config("configuration value is too large for TOML".to_string())),
        ConfigValue::Bool(value) => Ok(Value::from(value)),
        ConfigValue::String(value) => Ok(Value::from(value)),
        ConfigValue::SocketAddr(value) => Ok(Value::from(value.to_string())),
        ConfigValue::Path(value) => Ok(Value::from(value.display().to_string())),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::config::load_config_file;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_file(contents: &str) -> PathBuf {
        let nonce = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "imapcacheproxy-config-edit-{}-{}.toml",
            std::process::id(),
            nonce
        ));
        fs::write(&path, contents).unwrap();
        path
    }

    const CONFIG: &str = r#"
user = "alice"
database-path = "/tmp/imapcacheproxy-data/metadata.db"
storage-path = "/tmp/imapcacheproxy-data/messages"
"#;

    #[test]
    fn sets_and_unsets_global_config_values() {
        let path = temp_file(CONFIG);
        set_global_config(
            &path,
            ConfigOption::PollingIntervalSeconds,
            ConfigValue::U64(120),
        )
        .unwrap();
        set_global_config(
            &path,
            ConfigOption::CachedOnlyServing,
            ConfigValue::Bool(true),
        )
        .unwrap();
        set_global_config(
            &path,
            ConfigOption::LogLevel,
            ConfigValue::String("debug".to_string()),
        )
        .unwrap();
        set_global_config(
            &path,
            ConfigOption::SecretMemoryTtlSeconds,
            ConfigValue::U64(3600),
        )
        .unwrap();
        let config = load_config_file(&path).unwrap();
        assert_eq!(config.polling_interval.as_secs(), 120);
        assert!(config.cached_only_serving);
        assert_eq!(config.log_level, "debug");
        assert_eq!(config.secret_memory_ttl.as_secs(), 3600);
        let contents = fs::read_to_string(&path).unwrap();
        assert!(contents.contains("user = \"alice\""), "{contents}");
        assert!(
            contents.contains("polling_interval_seconds = 120"),
            "{contents}"
        );

        unset_global_config(&path, ConfigOption::PollingIntervalSeconds).unwrap();
        unset_global_config(&path, ConfigOption::CachedOnlyServing).unwrap();
        unset_global_config(&path, ConfigOption::LogLevel).unwrap();
        unset_global_config(&path, ConfigOption::SecretMemoryTtlSeconds).unwrap();
        let config = load_config_file(&path).unwrap();
        assert_eq!(config.polling_interval.as_secs(), 300);
        assert!(!config.cached_only_serving);
        assert_eq!(config.log_level, "info");
        assert_eq!(config.secret_memory_ttl.as_secs(), 0);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn invalid_config_edit_leaves_the_file_unchanged() {
        let path = temp_file(CONFIG);
        let before = fs::read_to_string(&path).unwrap();
        let error =
            set_global_config(&path, ConfigOption::MaxFetchBytes, ConfigValue::U64(0)).unwrap_err();
        assert!(error.to_string().contains("greater than zero"));
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        fs::remove_file(path).unwrap();
    }
}
