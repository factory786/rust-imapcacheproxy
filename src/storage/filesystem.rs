use std::fs::{self, File};
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{Error, Result};
use crate::mailbox::{MessageId, MessageSection};

use super::{MessageStore, SectionStream, StorageReference, StoredContent, StoredContentStatus};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[cfg(unix)]
fn restrict_directory(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|error| storage_error("restrict storage directory", path, error))
}

#[cfg(not(unix))]
fn restrict_directory(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(unix)]
fn restrict_file(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict_file(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Filesystem-backed message store.
///
/// Content is written to a temporary file, flushed, then renamed into place so
/// that an interrupted write is never published as a complete message.
#[derive(Debug, Clone)]
pub struct FilesystemMessageStore {
    root: PathBuf,
    temp_dir: PathBuf,
}

impl FilesystemMessageStore {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        let temp_dir = root.join("tmp");
        fs::create_dir_all(&temp_dir)
            .map_err(|error| storage_error("create storage directory", &temp_dir, error))?;
        restrict_directory(&root)?;
        restrict_directory(&temp_dir)?;
        let _ = cleanup_temp_dir(&temp_dir)?;
        Ok(Self { root, temp_dir })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path_for(&self, reference: &StorageReference) -> PathBuf {
        self.root.join(reference.as_str())
    }

    fn open_file(&self, reference: &StorageReference) -> Result<Option<File>> {
        let path = self.path_for(reference);
        match File::open(&path) {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(storage_error("open message", &path, error)),
        }
    }
}

impl MessageStore for FilesystemMessageStore {
    fn store(&self, id: MessageId, content: &[u8]) -> Result<StorageReference> {
        if content.is_empty() {
            return Err(Error::InvalidData(
                "message content must not be empty".to_string(),
            ));
        }
        let reference = StorageReference::new(format!("{}.eml", id.get()))?;
        let final_path = self.path_for(&reference);
        let nonce = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp_path =
            self.temp_dir
                .join(format!("{}.{}.{}.tmp", id.get(), std::process::id(), nonce));

        let result = (|| -> io::Result<()> {
            let mut file = File::create(&temp_path)?;
            restrict_file(&temp_path)?;
            file.write_all(content)?;
            file.sync_all()?;
            fs::rename(&temp_path, &final_path)?;
            Ok(())
        })();

        if let Err(error) = result {
            let _ = fs::remove_file(&temp_path);
            return Err(storage_error("store message", &final_path, error));
        }

        Ok(reference)
    }

    fn load(&self, reference: &StorageReference) -> Result<Option<Vec<u8>>> {
        let path = self.path_for(reference);
        match fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(storage_error("load message", &path, error)),
        }
    }

    fn open(&self, reference: &StorageReference) -> Result<Option<Box<dyn Read + Send>>> {
        Ok(self
            .open_file(reference)?
            .map(|file| Box::new(io::BufReader::new(file)) as Box<dyn Read + Send>))
    }

    fn open_section(
        &self,
        reference: &StorageReference,
        section: &MessageSection,
    ) -> Result<Option<SectionStream>> {
        let Some(file) = self.open_file(reference)? else {
            return Ok(None);
        };
        let path = self.path_for(reference);
        match section {
            MessageSection::Full => {
                let length = file
                    .metadata()
                    .map_err(|error| storage_error("inspect message size", &path, error))?
                    .len();
                Ok(Some(SectionStream {
                    reader: Box::new(io::BufReader::new(file)),
                    length,
                }))
            }
            MessageSection::Headers => {
                let mut reader = io::BufReader::new(file);
                let (headers, _, _) = read_header_block(&mut reader)
                    .map_err(|error| storage_error("read message headers", &path, error))?;
                let length = headers.len() as u64;
                Ok(Some(SectionStream {
                    reader: Box::new(Cursor::new(headers)),
                    length,
                }))
            }
            MessageSection::Body => {
                let mut reader = io::BufReader::new(file);
                let (headers, separator_len, _) = read_header_block(&mut reader)
                    .map_err(|error| storage_error("read message body", &path, error))?;
                if separator_len == 0 {
                    return Ok(Some(SectionStream {
                        reader: Box::new(Cursor::new(Vec::new())),
                        length: 0,
                    }));
                }
                let start = (headers.len() + separator_len) as u64;
                let mut file = reader.into_inner();
                let total = file
                    .metadata()
                    .map_err(|error| storage_error("inspect message size", &path, error))?
                    .len();
                file.seek(SeekFrom::Start(start))
                    .map_err(|error| storage_error("seek message body", &path, error))?;
                Ok(Some(SectionStream {
                    reader: Box::new(io::BufReader::new(file)),
                    length: total.saturating_sub(start),
                }))
            }
            MessageSection::MimePart(section_id) => {
                let Some(content) = self.load(reference)? else {
                    return Ok(None);
                };
                let Some((offset, length)) = mime_part_range(&content, section_id) else {
                    return Ok(None);
                };
                drop(content);
                let mut file = self.open_file(reference)?.ok_or_else(|| {
                    Error::Storage(format!(
                        "message {} disappeared while opening a MIME section",
                        path.display()
                    ))
                })?;
                file.seek(SeekFrom::Start(offset as u64))
                    .map_err(|error| storage_error("seek MIME section", &path, error))?;
                Ok(Some(SectionStream {
                    reader: Box::new(io::BufReader::new(file.take(length as u64))),
                    length: length as u64,
                }))
            }
        }
    }

    fn list_references(&self) -> Result<Vec<StorageReference>> {
        let entries = fs::read_dir(&self.root)
            .map_err(|error| storage_error("list message storage", &self.root, error))?;
        let mut references = Vec::new();
        for entry in entries {
            let entry = entry
                .map_err(|error| storage_error("read message storage entry", &self.root, error))?;
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|error| storage_error("inspect message storage entry", &path, error))?;
            if file_type.is_file() {
                if let Ok(reference) = StorageReference::new(entry.file_name().to_string_lossy()) {
                    references.push(reference);
                }
            }
        }
        references.sort();
        Ok(references)
    }

    fn cleanup_temporary_files(&self) -> Result<usize> {
        cleanup_temp_dir(&self.temp_dir)
    }

    fn content_size(&self, reference: &StorageReference) -> Result<Option<u64>> {
        let path = self.path_for(reference);
        match fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => Ok(Some(metadata.len())),
            Ok(_) => Err(Error::Storage(format!(
                "inspect message {}: not a regular file",
                path.display()
            ))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(storage_error("inspect message size", &path, error)),
        }
    }

    fn read_range(
        &self,
        reference: &StorageReference,
        offset: u64,
        length: usize,
    ) -> Result<Option<Vec<u8>>> {
        let Some(mut file) = self.open_file(reference)? else {
            return Ok(None);
        };
        let path = self.path_for(reference);
        file.seek(SeekFrom::Start(offset))
            .map_err(|error| storage_error("seek message", &path, error))?;
        let mut bytes = Vec::with_capacity(length.min(64 * 1024));
        file.take(length as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| storage_error("read message range", &path, error))?;
        Ok(Some(bytes))
    }

    fn read_section(
        &self,
        reference: &StorageReference,
        section: &MessageSection,
    ) -> Result<StoredContent> {
        match section {
            MessageSection::Full => match self.load(reference)? {
                Some(bytes) => Ok(StoredContent::Available(bytes)),
                None => Ok(StoredContent::NotCached),
            },
            MessageSection::Headers => {
                let Some(file) = self.open_file(reference)? else {
                    return Ok(StoredContent::NotCached);
                };
                let path = self.path_for(reference);
                let mut reader = io::BufReader::new(file);
                let (headers, _, _) = read_header_block(&mut reader)
                    .map_err(|error| storage_error("read message headers", &path, error))?;
                Ok(StoredContent::Available(headers))
            }
            MessageSection::Body => {
                let Some(file) = self.open_file(reference)? else {
                    return Ok(StoredContent::NotCached);
                };
                let path = self.path_for(reference);
                let mut reader = io::BufReader::new(file);
                let (_, separator_len, mut body) = read_header_block(&mut reader)
                    .map_err(|error| storage_error("read message body", &path, error))?;
                if separator_len == 0 {
                    return Ok(StoredContent::Available(Vec::new()));
                }
                reader
                    .read_to_end(&mut body)
                    .map_err(|error| storage_error("read message body", &path, error))?;
                Ok(StoredContent::Available(body))
            }
            MessageSection::MimePart(section_id) => {
                let Some(content) = self.load(reference)? else {
                    return Ok(StoredContent::NotCached);
                };
                match extract_mime_part(&content, section_id) {
                    Some(bytes) => Ok(StoredContent::Available(bytes)),
                    None => Ok(StoredContent::Unsupported(section.clone())),
                }
            }
        }
    }

    fn remove(&self, reference: &StorageReference) -> Result<()> {
        let path = self.path_for(reference);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(storage_error("remove message", &path, error)),
        }
    }

    fn content_status(&self, reference: &StorageReference) -> Result<StoredContentStatus> {
        let path = self.path_for(reference);
        match fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => Ok(StoredContentStatus::Complete),
            Ok(_) => Err(Error::Storage(format!(
                "inspect message {}: not a regular file",
                path.display()
            ))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Ok(StoredContentStatus::Missing)
            }
            Err(error) => Err(storage_error("inspect message", &path, error)),
        }
    }
}

fn read_header_block(reader: &mut impl Read) -> io::Result<(Vec<u8>, usize, Vec<u8>)> {
    let mut headers = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            return Ok((headers, 0, Vec::new()));
        }
        for (index, &byte) in buffer[..read].iter().enumerate() {
            headers.push(byte);
            if headers.ends_with(b"\r\n\r\n") {
                headers.truncate(headers.len() - 4);
                return Ok((headers, 4, buffer[index + 1..read].to_vec()));
            }
            if headers.ends_with(b"\n\n") {
                headers.truncate(headers.len() - 2);
                return Ok((headers, 2, buffer[index + 1..read].to_vec()));
            }
        }
    }
}

fn extract_mime_part(content: &[u8], section: &str) -> Option<Vec<u8>> {
    let (offset, length) = mime_part_range(content, section)?;
    Some(content[offset..offset + length].to_vec())
}

fn mime_part_range(content: &[u8], section: &str) -> Option<(usize, usize)> {
    let parsed = mailparse::parse_mail(content).ok()?;
    let segments: Vec<usize> = section
        .split('.')
        .map(|part| part.parse().ok())
        .collect::<Option<_>>()?;
    let mut current = &parsed;
    for (index, segment) in segments.iter().enumerate() {
        if *segment == 0 {
            return None;
        }
        if current.subparts.is_empty() {
            if index == segments.len() - 1 && *segment == 1 {
                let body = raw_part_body(current);
                let offset = body.as_ptr() as usize - content.as_ptr() as usize;
                return Some((offset, body.len()));
            }
            return None;
        }
        current = current.subparts.get(segment - 1)?;
    }
    let body = raw_part_body(current);
    let offset = body.as_ptr() as usize - content.as_ptr() as usize;
    Some((offset, body.len()))
}

fn raw_part_body<'a>(parsed: &'a mailparse::ParsedMail<'a>) -> &'a [u8] {
    split_raw_headers_body(parsed.raw_bytes).1
}

fn split_raw_headers_body(raw: &[u8]) -> (&[u8], &[u8]) {
    if let Some(index) = find_bytes(raw, b"\r\n\r\n") {
        (&raw[..index], &raw[index + 4..])
    } else if let Some(index) = find_bytes(raw, b"\n\n") {
        (&raw[..index], &raw[index + 2..])
    } else {
        (raw, &[])
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn cleanup_temp_dir(temp_dir: &Path) -> Result<usize> {
    let entries = fs::read_dir(temp_dir)
        .map_err(|error| storage_error("read temporary directory", temp_dir, error))?;
    let mut removed = 0;
    for entry in entries {
        let entry =
            entry.map_err(|error| storage_error("read temporary entry", temp_dir, error))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| storage_error("inspect temporary entry", &path, error))?;
        if file_type.is_file() {
            fs::remove_file(&path)
                .map_err(|error| storage_error("remove stale temporary file", &path, error))?;
            removed += 1;
        }
    }
    Ok(removed)
}

fn storage_error(action: &str, path: &Path, error: io::Error) -> Error {
    Error::Storage(format!("{action} {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mailbox::MessageSection;
    use crate::storage::StoredContent;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let nonce = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "imapcacheproxy-test-{}-{}",
                std::process::id(),
                nonce
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn store(dir: &TestDir) -> FilesystemMessageStore {
        FilesystemMessageStore::open(&dir.0).unwrap()
    }

    #[test]
    fn open_creates_storage_and_temp_directories() {
        let dir = TestDir::new();
        let root = dir.0.join("nested/messages");
        let store = FilesystemMessageStore::open(&root).unwrap();
        assert!(root.is_dir());
        assert!(root.join("tmp").is_dir());
        assert_eq!(store.root(), root);
    }

    #[test]
    fn store_and_load_preserve_binary_content() {
        let dir = TestDir::new();
        let store = store(&dir);
        let content = b"Subject: test\r\n\r\nbody\0with binary\r\n".to_vec();

        let reference = store.store(MessageId::new(7), &content).unwrap();

        assert_eq!(store.load(&reference).unwrap(), Some(content));
        assert_eq!(fs::read_dir(dir.0.join("tmp")).unwrap().count(), 0);
    }

    #[test]
    fn failed_store_removes_temporary_file_and_leaves_no_partial_message() {
        let dir = TestDir::new();
        let store = store(&dir);
        fs::create_dir_all(dir.0.join("12.eml")).unwrap();

        let result = store.store(MessageId::new(12), b"partial content");

        assert!(result.is_err());
        assert_eq!(fs::read_dir(dir.0.join("tmp")).unwrap().count(), 0);
        assert!(dir.0.join("12.eml").is_dir());
    }

    #[test]
    fn open_section_streams_full_headers_and_body() {
        let dir = TestDir::new();
        let store = store(&dir);
        let content = b"Subject: test\r\nFrom: a@example.com\r\n\r\nbody\r\n".to_vec();
        let reference = store.store(MessageId::new(8), &content).unwrap();

        for (section, expected) in [
            (MessageSection::Full, content.as_slice()),
            (
                MessageSection::Headers,
                b"Subject: test\r\nFrom: a@example.com".as_slice(),
            ),
            (MessageSection::Body, b"body\r\n".as_slice()),
        ] {
            let mut stream = store.open_section(&reference, &section).unwrap().unwrap();
            let mut bytes = Vec::new();
            stream.reader.read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes, expected);
            assert_eq!(stream.length, expected.len() as u64);
        }
    }

    #[test]
    fn store_rejects_empty_content() {
        let dir = TestDir::new();
        let store = store(&dir);
        assert!(matches!(
            store.store(MessageId::new(6), b""),
            Err(Error::InvalidData(_))
        ));
        assert_eq!(fs::read_dir(dir.0.join("tmp")).unwrap().count(), 0);
    }

    #[test]
    fn open_removes_stale_temporary_files() {
        let dir = TestDir::new();
        let first = store(&dir);
        let stale = dir.0.join("tmp/stale.tmp");
        fs::write(&stale, b"incomplete").unwrap();
        assert!(stale.exists());

        drop(first);
        let _reopened = store(&dir);
        assert!(!stale.exists());
        assert_eq!(fs::read_dir(dir.0.join("tmp")).unwrap().count(), 0);
    }

    #[test]
    fn load_missing_content_returns_none() {
        let dir = TestDir::new();
        let store = store(&dir);
        let reference = StorageReference::new("missing.eml").unwrap();
        assert_eq!(store.load(&reference).unwrap(), None);
    }

    #[test]
    fn storing_again_replaces_content() {
        let dir = TestDir::new();
        let store = store(&dir);
        let reference = store.store(MessageId::new(1), b"first").unwrap();
        let second = store.store(MessageId::new(1), b"second").unwrap();

        assert_eq!(reference, second);
        assert_eq!(store.load(&reference).unwrap(), Some(b"second".to_vec()));
    }

    #[test]
    fn remove_is_idempotent() {
        let dir = TestDir::new();
        let store = store(&dir);
        let reference = store.store(MessageId::new(2), b"body").unwrap();

        store.remove(&reference).unwrap();
        assert_eq!(store.load(&reference).unwrap(), None);
        store.remove(&reference).unwrap();
    }

    #[test]
    fn open_streams_large_message_in_chunks() {
        let dir = TestDir::new();
        let store = store(&dir);
        let content: Vec<u8> = (0..1_048_576).map(|index| (index % 251) as u8).collect();
        let reference = store.store(MessageId::new(8), &content).unwrap();

        let mut reader = store.open(&reference).unwrap().unwrap();
        let mut buffer = [0u8; 8192];
        let mut total = 0usize;
        loop {
            let read = reader.read(&mut buffer).unwrap();
            if read == 0 {
                break;
            }
            total += read;
        }
        assert_eq!(total, content.len());
    }

    #[test]
    fn open_missing_content_returns_none() {
        let dir = TestDir::new();
        let store = store(&dir);
        let reference = StorageReference::new("missing.eml").unwrap();
        assert!(store.open(&reference).unwrap().is_none());
    }

    #[test]
    fn stored_message_survives_store_reopen() {
        let dir = TestDir::new();
        let content = b"Subject: restart\r\n\r\nbody".to_vec();
        let reference = {
            let store = store(&dir);
            store.store(MessageId::new(9), &content).unwrap()
        };

        let reopened = store(&dir);
        assert_eq!(reopened.load(&reference).unwrap(), Some(content));
        assert!(reopened.open(&reference).unwrap().is_some());
    }

    #[test]
    fn read_section_full_returns_stored_content() {
        let dir = TestDir::new();
        let store = store(&dir);
        let content = b"Subject: test\r\n\r\nbody".to_vec();
        let reference = store.store(MessageId::new(3), &content).unwrap();

        assert_eq!(
            store
                .read_section(&reference, &MessageSection::Full)
                .unwrap(),
            StoredContent::Available(content)
        );
    }

    #[test]
    fn read_section_headers_and_body() {
        let dir = TestDir::new();
        let store = store(&dir);
        let content = b"Subject: test\r\nFrom: a@example.com\r\n\r\nhello\r\nworld".to_vec();
        let reference = store.store(MessageId::new(4), &content).unwrap();

        assert_eq!(
            store
                .read_section(&reference, &MessageSection::Headers)
                .unwrap(),
            StoredContent::Available(b"Subject: test\r\nFrom: a@example.com".to_vec())
        );
        assert_eq!(
            store
                .read_section(&reference, &MessageSection::Body)
                .unwrap(),
            StoredContent::Available(b"hello\r\nworld".to_vec())
        );
    }

    #[test]
    fn open_section_streams_mime_part_body() {
        let dir = TestDir::new();
        let store = store(&dir);
        let content = b"From: a@example.com\r\nSubject: multipart\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"BOUND\"\r\n\r\n--BOUND\r\nContent-Type: text/plain\r\n\r\nhello\r\n--BOUND\r\nContent-Type: application/octet-stream\r\n\r\nAAECAw==\r\n--BOUND--\r\n".to_vec();
        let reference = store.store(MessageId::new(5), &content).unwrap();

        let mut stream = store
            .open_section(&reference, &MessageSection::mime_part("2").unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(stream.length, 8);
        let mut bytes = Vec::new();
        stream.reader.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"AAECAw==");
    }

    #[test]
    fn read_section_mime_parts() {
        let dir = TestDir::new();
        let store = store(&dir);
        let content = b"From: a@example.com\r\nSubject: multipart\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"BOUND\"\r\n\r\n--BOUND\r\nContent-Type: text/plain\r\n\r\nhello\r\n--BOUND\r\nContent-Type: application/octet-stream\r\nContent-Transfer-Encoding: base64\r\n\r\nAAECAw==\r\n--BOUND--\r\n".to_vec();
        let reference = store.store(MessageId::new(5), &content).unwrap();

        match store
            .read_section(&reference, &MessageSection::mime_part("1").unwrap())
            .unwrap()
        {
            StoredContent::Available(bytes) => assert_eq!(bytes, b"hello"),
            other => panic!("unexpected part 1 result: {other:?}"),
        }
        match store
            .read_section(&reference, &MessageSection::mime_part("2").unwrap())
            .unwrap()
        {
            StoredContent::Available(bytes) => assert_eq!(bytes, b"AAECAw=="),
            other => panic!("unexpected part 2 result: {other:?}"),
        }
        assert_eq!(
            store
                .read_section(&reference, &MessageSection::mime_part("3").unwrap())
                .unwrap(),
            StoredContent::Unsupported(MessageSection::MimePart("3".to_string()))
        );
    }

    #[test]
    fn read_range_returns_requested_bytes() {
        let dir = TestDir::new();
        let store = store(&dir);
        let reference = store.store(MessageId::new(6), b"0123456789").unwrap();

        assert_eq!(
            store.read_range(&reference, 2, 3).unwrap(),
            Some(b"234".to_vec())
        );
        assert_eq!(
            store.read_range(&reference, 20, 5).unwrap(),
            Some(Vec::new())
        );
        assert_eq!(
            store
                .read_range(&StorageReference::new("missing.eml").unwrap(), 0, 1)
                .unwrap(),
            None
        );
    }

    #[test]
    fn read_section_missing_full_returns_not_cached() {
        let dir = TestDir::new();
        let store = store(&dir);
        let reference = StorageReference::new("missing.eml").unwrap();

        assert_eq!(
            store
                .read_section(&reference, &MessageSection::Full)
                .unwrap(),
            StoredContent::NotCached
        );
    }

    #[test]
    fn content_status_reports_complete_and_missing() {
        let dir = TestDir::new();
        let store = store(&dir);
        let reference = store.store(MessageId::new(5), b"body").unwrap();

        assert_eq!(
            store.content_status(&reference).unwrap(),
            StoredContentStatus::Complete
        );
        store.remove(&reference).unwrap();
        assert_eq!(
            store.content_status(&reference).unwrap(),
            StoredContentStatus::Missing
        );
    }
    #[cfg(unix)]
    #[test]
    fn storage_directories_and_files_are_private() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TestDir::new();
        let store = store(&dir);
        let reference = store.store(MessageId::new(7), b"private").unwrap();
        let root_mode = fs::metadata(store.root()).unwrap().permissions().mode() & 0o777;
        let temp_mode = fs::metadata(store.root().join("tmp"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let file_mode = fs::metadata(store.root().join(reference.as_str()))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(root_mode, 0o700);
        assert_eq!(temp_mode, 0o700);
        assert_eq!(file_mode, 0o600);
    }
}
