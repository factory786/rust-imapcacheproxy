# Changelog

All notable changes to this project are documented in this file. Material
decisions behind these changes are tracked in `DECISIONS.md`; relevant IDs
include D001, D003, D007, D008, D011, D012, D019, D020, D021, and D064.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Cached-only account serving with a default-off global permission, a
  per-account opt-in, read-only IMAP command enforcement, upstream isolation,
  and lifecycle/usage reporting (G117; D029, D036, D037, D038, D043).
- Decision register (`DECISIONS.md`) with stable decision IDs, status,
  rationale, blockers, and document cross-references.
- Modular mailbox foundation: validated configuration, account/mailbox/message
  models, a protocol-independent `MailboxBackend`, and atomic filesystem
  message storage.
- Core models and interfaces: account authentication/TLS/status, message MIME
  structure, expanded mailbox backend, storage section/content-status access,
  and read-only upstream/synchronization boundaries.
- G97 for multiple upstream IMAP accounts; G94 narrowed to advanced mailbox
  policies.
- SQLite metadata database via SeaORM 2.0.4 with migrations, startup health
  check, WAL/foreign-key settings, and private database file permissions.
- Core metadata schema for accounts, mailboxes, messages, sync state, and
  pending operations with foreign keys and uniqueness constraints.
- Atomic message publication now updates database availability after the
  filesystem commit; stale temporary files are removed at startup.
- Header, body, MIME-part/attachment, and byte-range retrieval from stored
  messages.
- Startup storage recovery reconciles database references with filesystem
  content, clears missing references, and reports orphaned files.
- Storage usage reporting with complete/partial/unavailable counts, orphan
  counts, total bytes, and persisted growth snapshots.
- Opt-in retention and eviction with content age and storage-limit policies;
  eviction preserves metadata and marks content as evicted.
- Multiple upstream accounts with TOML configuration, validation, persistence,
  account-scoped mailbox names, and failure-isolated concurrent scheduling.
- Repair legacy SQLite `app_metadata` timestamp columns during migration so
  existing databases upgrade without a type-decoding failure.
- `README.md` and the project documentation map.
- Protocol smoke tests for `imap-codec`: command round-trip, UID FETCH,
  binary-safe literals, and rejection of incomplete input.
- SQLite FTS5 search index for message metadata and cached body text, with
  startup recovery and IMAP SEARCH completeness reporting.
- Background synchronization scheduler with lifecycle-managed shutdown.
- Offline flag changes, copy, move, and expunge backed by a persistent
  operation queue, upstream replay, retry states, and conflict detection for
  changed flags, missing messages, missing mailboxes, and rejected commands.
- M1-service ownership boundary: mailbox data access is enforced behind a typed
  internal service used by both the front-facing server and S1. S1 production
  code no longer opens the metadata database or message store.
- The M1-service contract is documented as transport-neutral, with deferred
  adapters for a custom IMAP synchronization extension, internal RPC or Unix
  socket, and a durable event log or outbox. Each adapter has its own deferred
  milestone and requires an external synchronizer.
- Full-message, header, and body FETCH sections stream from storage in chunks.
  Partial FETCH ranges stream without whole-message buffering. Buffered MIME
  and filtered-header sections are bounded by `max_fetch_bytes`, and concurrent
  FETCH commands are bounded by `max_concurrent_fetches`.
- Graceful listener and scheduler shutdown with database close on Ctrl-C.
- Per-account health and synchronization status reporting, including a JSON
  `--health` CLI mode and storage usage.
- Documented backup and restore procedure with post-restore health checks.
- Unix permissions of `0700` for storage/database directories and `0600` for
  message and database files.

### Changed

- Replaced the obsolete transparent TCP proxy with the modular foundation.
- Selected `imap-codec` 2.0.0-alpha.10, `imap-types` 2.0.0-alpha.8, and
  `imap-next` 0.3.4 as the IMAP protocol foundation (Milestone 1).
- Selected TOML as the configuration file format.
- Reconciled document filenames and refreshed `GOALS.md` status evidence.
- `WORKFLOW.md` now defines Interactive Mode and Bulk Goal Stack Mode.
- Multiple upstream IMAP accounts are now a required capability, with
  account-scoped namespaces, independent configuration, and failure isolation.

## [0.0.1] - 2025-07-02

### Added

- Initial repository state.
