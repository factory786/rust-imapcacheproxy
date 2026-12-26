//! Secret input channels that never place secrets in process arguments.

use std::io::Read;
use std::path::{Path, PathBuf};

use secrecy::SecretString;

use crate::error::{Error, Result};

const MAX_SECRET_BYTES: u64 = 64 * 1024;

/// Supported ways to supply a secret without exposing it in `argv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretInput {
    File(PathBuf),
    FileDescriptor(i32),
    Prompt,
}

impl SecretInput {
    /// Read the secret and trim only trailing line endings.
    pub fn read(&self) -> Result<SecretString> {
        self.read_labeled("Secret")
    }

    /// Read the secret with a terminal prompt label.
    pub fn read_labeled(&self, label: &str) -> Result<SecretString> {
        match self {
            Self::File(path) => read_secret_file(path),
            Self::FileDescriptor(fd) => read_secret_fd(*fd),
            Self::Prompt => prompt_secret(label),
        }
    }
}

fn read_secret_file(path: &Path) -> Result<SecretString> {
    let mut file = std::fs::File::open(path)
        .map_err(|error| Error::Config(format!("open secret file: {error}")))?;
    let metadata = file
        .metadata()
        .map_err(|error| Error::Config(format!("read secret file metadata: {error}")))?;
    if !metadata.is_file() {
        return Err(Error::Config(
            "secret source must be a regular file".to_string(),
        ));
    }
    if metadata.len() > MAX_SECRET_BYTES {
        return Err(Error::Config("secret file is too large".to_string()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = metadata.permissions().mode();
        // Kubernetes and Docker mount secrets read-only with group read access.
        if mode & 0o022 != 0 {
            return Err(Error::Config(
                "secret file must not be writable by group or others".to_string(),
            ));
        }
    }
    read_secret(&mut file)
}

fn read_secret_fd(fd: i32) -> Result<SecretString> {
    if fd < 0 {
        return Err(Error::Config(
            "secret file descriptor must not be negative".to_string(),
        ));
    }
    #[cfg(unix)]
    {
        let mut file = std::fs::File::open(format!("/dev/fd/{fd}"))
            .map_err(|error| Error::Config(format!("open secret file descriptor: {error}")))?;
        read_secret(&mut file)
    }
    #[cfg(not(unix))]
    {
        let _ = fd;
        Err(Error::Unsupported(
            "file-descriptor secret input is only supported on Unix".to_string(),
        ))
    }
}

fn read_secret(reader: &mut impl Read) -> Result<SecretString> {
    let mut buffer = Vec::new();
    reader
        .take(MAX_SECRET_BYTES + 1)
        .read_to_end(&mut buffer)
        .map_err(|error| Error::Config(format!("read secret: {error}")))?;
    if buffer.len() as u64 > MAX_SECRET_BYTES {
        return Err(Error::Config("secret input is too large".to_string()));
    }
    while matches!(buffer.last(), Some(b'\n' | b'\r')) {
        buffer.pop();
    }
    if buffer.is_empty() {
        return Err(Error::Config("secret input is empty".to_string()));
    }
    let value = String::from_utf8(buffer)
        .map_err(|_| Error::Config("secret input is not valid UTF-8".to_string()))?;
    Ok(SecretString::from(value))
}

fn prompt_secret(label: &str) -> Result<SecretString> {
    let value = rpassword::prompt_password(format!("{label}: "))
        .map_err(|error| Error::Config(format!("read {label}: {error}")))?;
    if value.is_empty() {
        return Err(Error::Config(format!("{label} is empty")));
    }
    Ok(SecretString::from(value))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::atomic::{AtomicU64, Ordering};

    use secrecy::ExposeSecret;

    use super::*;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_file(contents: &[u8], mode: u32) -> PathBuf {
        let nonce = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "imapcacheproxy-secret-{}-{}",
            std::process::id(),
            nonce
        ));
        std::fs::write(&path, contents).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        #[cfg(not(unix))]
        let _ = mode;
        path
    }

    #[test]
    fn trims_line_endings_and_rejects_empty_values() {
        let secret = read_secret(&mut Cursor::new(b"value\r\n".to_vec())).unwrap();
        assert_eq!(secret.expose_secret(), "value");
        assert!(read_secret(&mut Cursor::new(b"\n".to_vec())).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn accepts_read_only_mounted_secret_files() {
        let path = temp_file(b"value\n", 0o644);
        assert!(SecretInput::File(path.clone()).read().is_ok());
        std::fs::remove_file(path).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn rejects_writable_secret_files() {
        let path = temp_file(b"value\n", 0o666);
        assert!(SecretInput::File(path.clone()).read().is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn reads_protected_secret_files() {
        let path = temp_file(b"value\n", 0o600);
        let secret = SecretInput::File(path.clone()).read().unwrap();
        assert_eq!(secret.expose_secret(), "value");
        std::fs::remove_file(path).unwrap();
    }
}
