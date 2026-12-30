# imapcacheproxy — Goals and Status

**Document type:** Canonical goal register and implementation status  
**Project:** imapcacheproxy  
**Status:** Active development — Milestones 21–28 are complete. Milestone 26 delivered G122 and G123; G121 was retired because G124 removed the vault. Cached-only access, capability-based auto authentication, operator GUI, single-user runtime prompt authentication, dynamic authentication attention, account namespace/Exchange special-use fixes G117–G120, G122–G126, runtime usability fixes G127–G141 are implemented. G128 is complete after operator confirmation that Sent Items lists messages; G131 fixes the per-mailbox network failure that kept later folders unsynchronized, G132 exposes scheduler state and adds a manual synchronization command, and G133–G135 bound scheduler jobs, trigger the authentication prompt on client login, and notify on lifetime synchronization events; G136 reports credential storage, upstream acceptance, and rejection separately and makes prompt focus reliable; G137 prevents one slow mailbox from starving Sent Items and makes the one-shot prompt genuinely single-account; G138 prioritizes client-demanded mailboxes, and G139 keeps that demand pending when the connection limit is full, and G140 distinguishes a never-synchronized mailbox from a completed empty one, and G141 gives demanded mailboxes a longer newest-first slice while reducing SQLite write contention. G145 extends the policy model for tiered and interactive sync; G148 now gives an interactive body FETCH priority over a background pass so a client does not hang behind the only upstream connection. G118 and G120 were superseded by G124, which removed the encrypted vault and local multi-user support.

This document is the single source of truth for what `imapcacheproxy` aims to achieve, what has been implemented, and what remains.

It allows a developer or autonomous coding agent to understand the project's progress without having to reconstruct its history from previous conversations or inspect every source file.

## How to use this file

- **Before starting work:** Read this file and identify the goals that remain incomplete.
- **When adding a goal:** Assign a stable ID (`G<n>`). Never renumber existing goals.
- **When completing a goal:** Update its status and provide implementation evidence.
- **When partially completing a goal:** Mark it Partial and explain what remains.
- **When changing architecture:** Update the relevant requirements/design documents and affected goals.
- **When discovering additional requirements:** Append new goals in the appropriate section.
- **When reopening an achieved goal:** Explain why it has been reopened.
- Do not implement an already achieved goal again unless explicitly required.
- Do not mark a goal achieved merely because its code exists. Its acceptance criteria must be verified.

### Document responsibilities

| Document | Responsibility |
|---|---|
| `README.md` | Project overview, purpose, setup and usage |
| `REQUIREMENTS.md` | What the project must achieve |
| `DESIGN.md` | System architecture and component interactions |
| `IMPLEMENTATION_PLAN.md` | Implementation strategy and technology decisions |
| `GOALS.md` | Goal register, progress and completion evidence |
| `DECISIONS.md` | Decision register: decided, partial, undecided, blocked, and ruled-out decisions |

`REQUIREMENTS.md`, `DESIGN.md`, and `IMPLEMENTATION_PLAN.md` define the intended system. This document tracks progress toward building it.

Open questions, blockers, and ruled-out options are recorded in
`DECISIONS.md`. A pending goal may depend on an open decision; check the decision
register before starting that goal. The reverse index from goal area to decision
IDs is in `DECISIONS.md` §11.3.

### Status legend

| Marker | Meaning |
|---|---|
| ✅ Achieved | Implemented and verified against acceptance criteria. |
| 🟡 Partial | Some functionality implemented, but acceptance criteria are not fully satisfied. |
| ⬜ Not achieved | Planned but not yet implemented or verified. |
| 🔴 Blocked | Cannot proceed because of an unresolved dependency or decision. |
| ⏸ Deferred | Intentionally postponed to a later development phase. |

A goal may only be marked Achieved when there is evidence such as tests, source files, successful commands, or documented manual verification.

## Status summary

All goals initially start as Not achieved. This is a planning baseline, not a claim that the repository contains no existing implementation.

_Last updated: 2026-12-15._

| Area | Achieved | Partial | Not achieved | Deferred |
|---|---:|---:|---:|---:|
| 1. Foundation and architecture | 8 | 0 | 0 | 0 |
| 2. IMAP server integration | 6 | 0 | 0 | 0 |
| 3. Core mailbox and data models | 7 | 0 | 0 | 0 |
| 4. Database and message storage | 9 | 0 | 0 | 0 |
| 5. Upstream connectivity | 6 | 0 | 0 | 0 |
| 6. Synchronization engine | 10 | 0 | 0 | 0 |
| 7. Caching and download policy | 7 | 0 | 0 | 0 |
| 8. Client-facing IMAP functionality | 8 | 0 | 0 | 0 |
| 9. Offline operation | 7 | 0 | 0 | 0 |
| 10. Search and indexing | 5 | 0 | 0 | 0 |
| 11. Offline modifications | 5 | 0 | 0 | 0 |
| 12. Reliability and recovery | 6 | 0 | 0 | 0 |
| 13. Security | 5 | 0 | 0 | 0 |
| 14. Testing and validation | 7 | 0 | 0 | 0 |
| 15. Future extensions | 6 | 0 | 0 | 0 |
| 15.1 IMAP client compatibility | 4 | 0 | 0 | 0 |
| 15.2 Remaining backlog completion | 8 | 0 | 0 | 0 |
| 15.3 Account management and runtime authentication | 7 | 0 | 0 | 0 |
| 15.4 Post-release hardening backlog | 2 | 0 | 0 | 1 |
| **Total** | **124** | **0** | **0** | **1** |

### Foundation delivery — 2026-12-15

The obsolete transparent TCP proxy implementation was removed. It contradicted
the architecture in `AGENTS.md` §6 and `DESIGN.md` §1.1. It was replaced with a
compiling, tested foundation:

- `src/config/` — `Config`, `UpstreamConfig`, `SecurityMode`; loopback-by-default
  validation, explicit external-listener opt-in, and clear configuration errors.
- `src/error.rs` — project-owned `Error` type and `Result` alias.
- `src/mailbox/model.rs` — `Account`, `Mailbox`, `Message`, `MessageIdentity`,
  `ContentAvailability`, `Flags`, `Envelope`, `SyncState`.
- `src/mailbox/backend.rs` — protocol-independent `MailboxBackend` trait and a
  `MessageContent::NotCached` state that distinguishes a cache miss from a
  missing message.
- `src/storage/` — `MessageStore` trait and `FilesystemMessageStore` with atomic
  publication (temporary file, flush, rename) and path-safe `StorageReference`.
- `src/main.rs` — configuration validation and storage preparation only.

Validation: `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
all pass (25 unit tests at that delivery). The binary does not serve IMAP or
synchronize upstream yet.

### Milestone 1 delivery — 2026-12-15

Candidate Rust IMAP server crates were verified against the crates.io API and
their published sources:

- `rusmes-imap` 0.0.1 — BUSL-1.1, transitional release with no code.
- `elektromail` 0.1.1 — EUPL-1.2 test server with its own storage; no pluggable
  mailbox backend.
- `lightmail` — no such crate on crates.io.
- `stalwart` 0.16.0 — AGPL-3.0-only wrapper around `stalwart-lite`.
- `imap-codec` 2.0.0-alpha.10 + `imap-types` 2.0.0-alpha.8 + `imap-next` 0.3.4 —
  MIT OR Apache-2.0, actively maintained, literal-aware, fuzz-tested.

No embeddable server with a pluggable mailbox backend and a compatible license
was found. The production front-facing layer is therefore project-owned in
`src/server/`; `imap-codec` remains a development dependency for protocol smoke
tests. The initial plan selected `imap-codec` + `imap-types` + `imap-next`, but
the production implementation did not adopt their alpha API. The full evaluation
and decision are in `IMPLEMENTATION_PLAN.md` §3.2–§3.5 and `DECISIONS.md` D003, D051.

`tests/imap_codec_smoke.rs` verifies the pinned crate on the project toolchain:
command decode/encode round trip, UID FETCH decoding, binary-safe literal
handling in a FETCH response, and rejection of incomplete input. All 4 tests
pass. Configuration format TOML was also selected (`DECISIONS.md` D007, D010).

### Milestone 2 delivery — 2026-12-15

Milestone 2 defined and unit-tested the project-owned core models and
interfaces. The exit condition is met: the models and interfaces compile and
have unit tests without a production dependency on a specific IMAP server.

- `src/mailbox/model.rs` — completed `Account` (opaque auth reference, TLS
  settings, status), `Message` MIME structure, and `MessageSection`.
- `src/mailbox/backend.rs` — full `MailboxBackend` operation surface:
  selection, search, fetch, flags, copy, move, delete, and expunge, with
  validated project-owned request/response types.
- `src/storage/` — `MessageStore::read_section` and `content_status`, explicit
  `StoredContent::Unsupported`, and filesystem content-status reporting.
- `src/upstream/` — read-only `UpstreamSource` interface and remote models.
- `src/sync/` — `SynchronizationEngine` interface and run/status types.
- `src/error.rs` — `Error::Unsupported` for explicit unsupported operations.

Validation: `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
all pass (50 unit tests + 4 protocol integration tests). `cargo tree --edges
normal` confirms `imap-codec` is not a production dependency.

Still pending at the end of Milestone 2: persistence (Milestone 3), upstream
client selection (Milestone 4), synchronization implementation (Milestone 5),
and the front-facing server (Milestone 7). G13–G17, G4, and G22 were partial at
that point because their persistence or implementation criteria were not yet
met. G97 was partial: multi-account configuration, persistence, namespace
routing, and a failure-isolated account scheduler were implemented; runtime
synchronization and client authentication were pending.

Subsequent milestones resolved these items. As of the 2026-12-15 audit,
G13–G17, G2, G3, G4, G5, G14–G19, G36, G47, G54, G93, G97, and G102 are
achieved. QRESYNC/VANISHED synchronization and SMTP/Outbox are implemented and
covered by tests.

---

# 1. Foundation and architecture

### G1 — Establish authoritative project documentation ✅

Maintain the project's documentation as the authoritative source of requirements, architecture, implementation decisions, and progress.

**Requirements:**
- Maintain `README.md`.
- Maintain `REQUIREMENTS.md`.
- Maintain `DESIGN.md`.
- Maintain `IMPLEMENTATION_PLAN.md`.
- Maintain `GOALS.md`.
- Ensure documents do not contradict each other.
- Ensure newer architectural decisions supersede obsolete decisions.

**Acceptance criteria:**
- All five documents exist.
- Each document has a clearly defined responsibility.
- Coding agents can understand the intended architecture by reading these documents.

**Implementation evidence (2026-12-15):**
- `README.md` created with overview, project status, build, usage, and documentation map.
- Stale references reconciled: `REQUIREMENT.md` → `REQUIREMENTS.md` and `IMPLEMENTATION.md` → `IMPLEMENTATION_PLAN.md` in `GOALS.md`, `DESIGN.md`, `REQUIREMENTS.md`, and `IMPLEMENTATION_PLAN.md`.
- Status summary table corrected to cover all 97 goals.
- `WORKFLOW.md` now defines Interactive Mode (default) and Bulk Goal Stack
  Mode, including goal selection, merge/sync, and stop conditions.

### G2 — Establish modular Rust application architecture ✅

Create a modular Rust application with clear subsystem responsibilities.

**Requirements:**
- Separate IMAP server integration, mailbox, database, storage, upstream, synchronization, search, authentication, and configuration.
- Maintain clear dependency direction.
- Avoid circular dependencies.
- Keep protocol-specific types out of internal mailbox models.

**Acceptance criteria:**
- Application compiles with the established module boundaries.
- Internal mailbox models do not depend on the selected IMAP server's internal types.
- Modules have independently testable responsibilities.

**Implementation evidence (2026-12-15 audit):**
- `src/lib.rs` exposes `config`, `database`, `error`, `internal`, `mailbox`,
  `server`, `service`, `storage`, `sync`, and `upstream`.
- Responsibilities are separated: protocol handling in `server`, mailbox
  ownership in `service`, persistence in `database`, message bytes in
  `storage`, remote connectivity in `upstream`, scheduling and remote-state
  application in `sync`, search in `database::search`, and local
  authentication in `server::auth`.
- Dependency direction is acyclic: `server` and `sync` depend on
  `service`; `service` depends on `database`, `storage`, and project-owned
  mailbox models; `database` and `storage` do not depend on `server` or
  `sync`.
- `src/mailbox/model.rs` and `src/mailbox/api.rs` contain no IMAP protocol,
  SeaORM, or filesystem types.
- Modules have independent tests: mailbox model/API, database, storage,
  upstream client/sync, service, and server integration tests.
- Remaining: none.

### G3 — Separate client serving from upstream synchronization ✅

Implement client-facing IMAP handling independently of upstream synchronization.

**Requirements:**
- Client requests must be served through the local mailbox backend.
- Synchronization must run independently of client connections.
- Client sessions must not own the synchronization lifecycle.
- Upstream failures must not terminate the local IMAP service.

**Acceptance criteria:**
- Background synchronization works without connected clients.
- Clients can access locally available messages without an upstream connection.

**Implementation evidence (2026-12-15 audit):**
- `src/main.rs` starts the synchronization scheduler independently of the local
  IMAP listener and keeps the listener running when an account fails.
- `src/server/session.rs` serves all mailbox reads through `MailboxService`;
  client sessions never own the upstream connection or scheduler lifecycle.
- `src/sync/runtime.rs` runs scheduled jobs without client sessions, and
  `failed_account_is_retried_on_the_next_poll` exercises this path.
- `src/sync/mod.rs::account_failures_are_isolated` and
  `src/upstream/sync.rs::one_account_failure_does_not_stop_other_accounts`
  verify failure isolation.
- `src/server/mod.rs::offline_cache_miss_is_distinct_from_missing_message` and
  `offline_large_and_mime_sections_are_served` verify local access without
  upstream connectivity.
- Remaining: none.

### G4 — Establish protocol-independent mailbox backend ✅

Create a project-owned mailbox API.

**Requirements:**
- Provide mailbox listing and selection.
- Provide message searching and retrieval.
- Provide metadata and flags operations.
- Provide message modification operations.
- Provide explicit content availability information.

**Acceptance criteria:**
- The backend can be tested without starting the IMAP server.
- The backend can be used by both the IMAP adapter and synchronization engine.

**Implementation evidence (2026-12-15 audit):**
- `MailboxService` in `src/service.rs` is the project-owned,
  protocol-independent mailbox backend. It provides mailbox listing and
  resolution, snapshots, search, metadata and content retrieval, flags, copy,
  move, delete, expunge, local append, and local mailbox management.
- `LocalBackend` in `src/server/backend.rs` adapts `MailboxService` to the
  client session layer; the synchronization engine uses the same service.
- Project-owned request types live in `src/mailbox/api.rs`: `SearchQuery`,
  `SearchFilter`, `SearchResult`, `UidRange`, `FlagUpdate`, and
  `FlagUpdateMode`.
- The earlier unimplemented `MailboxBackend` trait was removed because
  `MailboxService` is the implemented boundary. It duplicated the service API
  and could not represent its asynchronous operations.
- Tests: `service_is_usable_without_an_imap_server`,
  `service_owns_the_store_handle`,
  `client_flag_update_queues_an_outbound_operation`, and
  `synchronizes_accounts_independently_and_schedules_bodies`.
- Remaining: none.

### G5 — Maintain replaceable technology boundaries ✅

Ensure the front-facing protocol layer, database, storage engine, and search engine can be replaced without redesigning the entire application.

**Acceptance criteria:**
- Protocol-specific dependencies are isolated.
- Storage-specific dependencies are isolated.
- Database-specific dependencies are isolated.
- Internal interfaces use project-owned data models.

**Implementation evidence (2026-12-15 audit):**
- Protocol: the client-facing parser and response encoder live in `src/server/`.
  No third-party IMAP server is a production dependency. `imap-codec` is a
  development dependency used only by protocol smoke tests.
- Upstream protocol: `async-imap` is confined to `src/upstream/`; the rest of
  the application uses the `UpstreamSource` boundary and project-owned remote
  models.
- Database: SeaORM imports are confined to `src/database/`; `MailboxService`
  exposes owned types such as `ScopedMailbox`, `MailboxSnapshot`, and
  `Message` rather than database entities.
- Storage: `MessageStore` is the storage interface. `FilesystemMessageStore`
  is constructed only in `src/main.rs` and tests, then injected into
  `MailboxService`.
- Search: SQLite FTS5 is confined to `src/database/search.rs`; the server and
  synchronization engine use the project-owned `SearchQuery`/`SearchResult`
  API through `MailboxService`. Replacing the search implementation is
  localized to the database search module.
- Internal interfaces use `src/mailbox/model.rs` and `src/mailbox/api.rs`;
  protocol, synchronization, and service code do not depend on SeaORM entities
  or filesystem paths.
- Tests/evidence: `service_is_usable_without_an_imap_server`,
  `service_owns_the_store_handle`, server integration tests, and upstream
  synchronization tests.
- Remaining: none.

### G6 — Establish configuration-driven behaviour ✅

Implement centralized configuration with sensible defaults.

**Requirements:**
- Local IMAP listener.
- Multiple upstream account settings and per-account overrides.
- TLS configuration.
- Database and storage paths.
- Synchronization intervals.
- Download policy.
- Retention policy.
- Connection limits.
- Logging.

**Acceptance criteria:**
- Application starts with valid default configuration.
- Configuration can override defaults.
- Invalid settings produce clear errors.
- Multiple accounts can be configured independently.
- Secrets are not exposed in logs.

---

**Implementation evidence (2026-12-15):**
- `Config`, `UpstreamConfig`, and `SecurityMode` in `src/config/settings.rs` with documented defaults.
- `Config::validate` rejects non-loopback listeners unless explicitly allowed, empty hosts/usernames, zero ports, empty paths, zero sync intervals, zero fetch limits, and blank log levels.
- `src/config/file.rs` loads the complete application configuration from one
  TOML file via `--config-file`, including listener, paths, fetch limits,
  polling and full-reconciliation intervals, logging, retention, internal
  adapters, and `[[accounts]]`.
- `--accounts-file` remains available for account-only configuration; CLI flags
  cover single-account and global overrides when no full config file is used.
  (Superseded by G115: account import is the migration path; see D061.)
- The scheduler receives the configured polling and full-reconciliation
  intervals; `log_level` supplies the default `env_logger` filter while
  `RUST_LOG` can still override it.
- Secrets remain environment-backed; configuration files contain credential
  references only.
- Tests: `synchronization_and_logging_defaults_are_explicit`,
  `zero_sync_intervals_and_blank_log_level_are_rejected`,
  `loads_global_settings_and_accounts_from_one_file`, and
  `omitted_settings_use_documented_defaults`.
- Remaining: none.
- Commit: `7a96464` (merge of `feature/G6-configuration-settings`).

### G97 — Support multiple upstream IMAP accounts ✅

Support multiple independently configured upstream IMAP accounts through one
local IMAP endpoint.

**Requirements:**
- Configure one or more upstream accounts with stable local names.
- Independent host, port, username, authentication reference, and TLS settings per account.
- Account-scoped local mailbox namespace.
- Per-account synchronization policy overrides and status.
- Per-account connection limits and backoff.
- Failure isolation between accounts.
- Account-scoped mailbox and message identity.
- Configuration validation rejects duplicate names and incomplete accounts.
- Local authentication maps clients to allowed accounts.

**Acceptance criteria:**
- Two or more accounts can be configured and synchronized concurrently.
- Mailboxes and messages from different accounts never collide.
- Local clients can distinguish account mailboxes through the namespace.
- One account's failure does not stop other accounts or the local listener.
- Per-account status and errors are observable.
- Tests cover configuration validation, identity scoping, and failure isolation.

**Implementation evidence (2026-12-15, Milestone 3):**
- `AccountConfig` and `Config.accounts` in `src/config/settings.rs` define independent host, port, username, auth reference, TLS, connection limit, backoff, local users, and sync-policy overrides.
- `Config::validate` rejects duplicate account names, incomplete accounts, plaintext without opt-in, zero connection limits, zero backoff, and duplicate local users.
- `src/config/accounts_file.rs` loads multiple accounts from TOML via `--accounts-file`; CLI flags still configure one account. (Superseded by G115: accounts are database-authoritative; see D007 and D061.)
- `src/database/accounts.rs` provides `Database::sync_accounts`, which inserts or updates accounts without duplicates and preserves runtime status.
- `src/mailbox/namespace.rs` builds and parses account-scoped mailbox names (`account/mailbox`), preventing cross-account collisions.
- `src/sync/mod.rs` provides `synchronize_accounts`, which runs accounts concurrently and returns per-account outcomes; one account's error does not stop the others.
- Tests: 19 configuration tests, 3 accounts-file tests, `sync_accounts_inserts_and_updates_without_duplicates`, 2 namespace tests, and `account_failures_are_isolated`.
- Manual verification: two accounts loaded from TOML, persisted to SQLite, and logged independently at startup.
- Milestone 7 adds client-facing namespace/auth wiring: `src/server/auth.rs` maps a local user to allowed account IDs, and `src/server/backend.rs` routes account-scoped mailbox names.
- `src/database/migrations/m20261215_000006_add_account_runtime_settings.rs`
  persists per-account connection limits and backoff values; `Account` exposes
  `connection_limit` and `backoff`.
- `src/upstream/limiter.rs` enforces per-account connection limits with an
  independent semaphore per account. `sync_configured_accounts_with_limiter`
  holds a permit for the full upstream connection lifetime.
- `src/sync/runtime.rs` records failed attempts through
  `SyncScheduler::record_failure`, applying the account's configured backoff.
- `src/main.rs` persists runtime status transitions: `Active` after success,
  `AuthenticationFailed` for authentication errors, `Unreachable` for network
  or TLS errors, and `Unknown` for other failures.
- Tests: `runtime_settings_and_status_are_persisted`,
  `failed_accounts_use_configured_backoff`,
  `limit_blocks_extra_connections_for_one_account`, and
  `different_accounts_have_independent_limits`.
- Remaining: none.
- Commit: `9f5b004` (initial multi-account support); `81ea4a7` (merge of
  runtime limits and status transitions).

### G98 — Enforce the M1-service ownership boundary ✅

**Decision links:** D013, D014, D058.

Make M1-service the sole owner of local mailbox data and expose a typed internal
API to the front-facing server and S1.

**Requirements:**
- M1-service is the only component that opens the metadata database or message store.
- The front-facing IMAP server uses M1-service for queries and client mutations.
- S1 uses M1-service for remote-state application, content publication, checkpoints, and operation-queue processing.
- S1 production code does not access mailbox tables or message files directly.
- Remote-state application does not enqueue outbound operations.
- Client mutation and outbound queue enqueue are atomic.
- The client-facing IMAP port is not used as S1's internal API.
- Process separation, if needed later, uses a dedicated internal RPC, not client IMAP.
- The contract uses owned, transport-neutral request and response types and can be implemented by future adapters.

**Acceptance criteria:**
- `MailboxService` owns the database and message-store handles.
- Sync, discovery, fetch, and operation replay call `MailboxService`, not `Database` or `MessageStore`.
- Tests cover remote-state versus client-mutation behavior and queue atomicity.
- The contract is documented as transport-neutral; G99–G101 adapters are implemented.
- The full validation suite passes.

**Implementation:**
- `src/service.rs` defines `MailboxService`, `MailboxSnapshot`, and `ScopedMailbox`. The database and message-store handles are private.
- `src/server/backend.rs` re-exports `MailboxService` as the client-facing `LocalBackend`; the server session uses the same typed service.
- `src/main.rs` constructs one `MailboxService` and passes it to both the front-facing server and the synchronization scheduler.
- `src/upstream/discovery.rs`, `src/upstream/fetch.rs`, `src/upstream/sync.rs`, and `src/sync/operations.rs` now call the service. Their production code no longer imports `Database` or `MessageStore`.
- Remote-state application uses `apply_remote_flags` and does not enqueue outbound operations. Client mutation uses `update_flags`, which enqueues atomically with the local change.
- Content publication, section reads, content removal, checkpoints, pending body downloads, and operation-queue transitions are service operations.
- Service tests cover remote flags without an outbound operation, client flags with an outbound operation, content publication/removal, and service-owned content reads.

**Validation:**
- `cargo fmt --check` passed.
- `cargo check` passed.
- `cargo clippy --all-targets --all-features -- -D warnings` passed.
- `cargo test` passed: 191 library tests, 4 IMAP codec smoke tests, and 1 ignored real-client test that requires Mutt, Alpine, and Emacs.
- No live upstream account was required.

**Commit:** `91adf48`.

**Status:** Achieved.

---

# 2. IMAP server integration

### G7 — Evaluate existing Rust IMAP server implementations ✅

Identify a suitable existing Rust IMAP server to provide the front-facing protocol implementation.

**Candidates to investigate:**
- rusmes-imap
- elektromail
- LightMail
- Stalwart
- Other suitable Rust implementations discovered during evaluation.

**Evaluation criteria:**
- Library or embedding support.
- Custom mailbox backend support.
- Custom message storage support.
- IMAP command coverage.
- Correct literal handling.
- UID and UIDVALIDITY support.
- FETCH and SEARCH functionality.
- IDLE support.
- Async Rust compatibility.
- License and maintenance status.

**Acceptance criteria:**
- At least one candidate is evaluated in detail.
- Alternatives and limitations are documented.
- The chosen candidate has a documented rationale.

**Implementation evidence (2026-12-15):**
- Candidate metadata and sources verified from crates.io and crate tarballs: `rusmes-imap` 0.0.1 (BUSL-1.1, no code), `elektromail` 0.1.1 (EUPL-1.2 test server), `lightmail` (does not exist), `stalwart` 0.16.0 (AGPL-3.0-only wrapper), `imap-codec` 2.0.0-alpha.10 and `imap-types` 2.0.0-alpha.8 (MIT OR Apache-2.0), `imap-next` 0.3.4 (MIT OR Apache-2.0), `imap-proto` 0.17.0 (MIT OR Apache-2.0 fallback).
- Evaluation matrix, constraints, and rationale recorded in `IMPLEMENTATION_PLAN.md` §3.2–§3.5 and `DECISIONS.md` D003, D051.
- No suitable embeddable server with a pluggable mailbox backend was found. The production front-facing layer is project-owned in `src/server/`; `imap-codec` is retained only as a development dependency for protocol smoke tests.
- Verification: `tests/imap_codec_smoke.rs` compiles and passes (4 tests) with the pinned crate.

### G8 — Prove custom mailbox backend integration ✅

Build a minimal proof of concept for the selected front-facing protocol layer.

**Requirements:**
- Start the server.
- Connect using an external IMAP client.
- Authenticate.
- List a mailbox provided by our own backend.
- Select the mailbox.
- Fetch a locally stored message.

**Acceptance criteria:**
- The server successfully serves mailbox data from our own implementation.
- The candidate's own storage backend is not required.
- The proof of concept is reproducible.

**Implementation evidence (2026-12-15, Milestone 7):**
- `src/server/` implements the project-owned IMAP session layer, command parser,
  response encoder, and `LocalBackend` adapter. No candidate server's storage
  backend is required.
- `server::tests::client_can_list_select_search_and_fetch_cached_messages`
  connects over TCP, authenticates, lists `work/INBOX`, selects it, searches,
  and fetches cached headers and partial full content.
- Reproducible with `cargo test server::tests`.
- Commit: 7c81e5b.


### G9 — Isolate IMAP server integration behind an adapter ✅

Implement an adapter between the selected IMAP server and the project-owned mailbox backend.

**Acceptance criteria:**
- Server-specific types are confined to the adapter.
- Backend operations use internal project models.
- Replacing the server implementation does not require redesigning mailbox storage.

**Implementation evidence (2026-12-15, Milestone 7):**
- `src/server/backend.rs` defines `LocalBackend`, `ScopedMailbox`, and
  `MailboxSnapshot`. Protocol handlers in `src/server/session.rs` operate on
  these project-owned types, not on database entities or server-specific types.
- Mailbox lookup uses `crate::mailbox::namespace` and account-scoped names.
- Replacing the session layer does not change storage or synchronization code.
- Commit: 7c81e5b.


### G10 — Implement local client authentication ✅

Implement authentication for local IMAP clients.

**Requirements:**
- Define local authentication policy.
- Separate local client credentials from upstream credentials.
- Handle authentication failures safely.
- Support multiple client sessions.

**Acceptance criteria:**
- Authorized clients can connect.
- Unauthorized clients cannot access mailbox data.
- Authentication failures do not expose sensitive information.

**Implementation evidence (2026-12-15, Milestone 7):**
- `src/server/auth.rs` defines the `LocalAuthenticator` boundary,
  `StaticAuthenticator` for embedders/tests, and `EnvPasswordAuthenticator` for
  the binary.
- The binary reads `IMAPCACHEPROXY_LOCAL_USER` (or the first configured local
  user) and requires `IMAPCACHEPROXY_LOCAL_PASSWORD`; it refuses to start the
  listener without a password.
- Authentication compares credentials in constant time and returns only the
  account IDs authorized by `Config::accounts_for_local_user`.
- Failed LOGIN returns `NO [AUTHENTICATIONFAILED]`; passwords are never logged.
- Tests: `authentication_failure_and_read_only_select_are_reported` and the
  static-authenticator unit tests.
- Commit: 7c81e5b.


### G11 — Implement local IMAP listener ✅

Expose the front-facing IMAP server using configurable bind address and port.

**Default:**
- Address: `127.0.0.1`
- Port: `1143`

**Acceptance criteria:**
- Server accepts multiple client connections.
- Server handles client disconnects safely.
- Upstream disconnection does not terminate the listener.

**Implementation evidence (2026-12-15, Milestone 7):**
- `src/server/mod.rs` binds the configured address with `tokio::net::TcpListener`,
  validates loopback exposure, accepts connections concurrently, and spawns one
  session task per client.
- `src/main.rs` starts the listener after storage recovery and account
  persistence; the process now serves IMAP instead of exiting.
- `multiple_clients_have_independent_sessions` verifies two concurrent clients,
  independent selection state, and safe logout of one client.
- Default remains `127.0.0.1:1143`; external binding still requires
  `--allow-external-listener`.
- Commit: 7c81e5b.


### G12 — Validate server protocol behaviour ✅

Verify that the front-facing server and adapter preserve correct IMAP semantics.

**Requirements:**
- Tagged and untagged responses.
- Continuation responses.
- IMAP literals.
- UID operations.
- Sequence numbers.
- Mailbox selection state.
- Partial FETCH.
- IDLE notifications.

**Acceptance criteria:**
- Integrated protocol tests pass.
- No incorrect assumptions are made about line-based IMAP framing.
- Synchronizing and non-synchronizing command literals are accepted, including
  multiple literals in one command.
- Invalid or oversized command literals produce a tagged error and leave the
  session usable.
- Only supported capabilities are advertised.

**Implementation evidence (2026-12-15, Milestone 7):**
- Integrated tests cover tagged/untagged responses, LOGIN failure, LIST, SELECT,
  EXAMINE, STATUS, SEARCH, UID SEARCH, FETCH, UID FETCH, response literals,
  partial FETCH, IDLE continuation, and only `IMAP4rev1 IDLE` advertised.
- Sequence numbers are derived from sorted UIDs; UID identity is preserved
  within the selected UIDVALIDITY.
- Incoming command literals are accepted for synchronizing (`{n}`) and
  non-synchronizing (`{n+}`) forms, including multiple literals in one command.
  Literals are read by declared octet count, decoded as UTF-8 for text
  arguments, and reconstructed before command dispatch. APPEND content remains
  raw bytes.
- Invalid UTF-8 literals and literals above the configured limit return a
  tagged error without terminating the session.
- Tests: `command_literals_are_accepted_for_text_arguments` and
  `invalid_and_oversized_command_literals_keep_the_session_usable` in
  `tests/imap_integration.rs`.
- Validation: `cargo fmt --check`, `cargo check`, and `cargo test` passed; 225
  library tests, 18 integration tests, 4 codec tests, 3 sync-adapter tests, and
  3 RPC-adapter tests passed; 1 real-client test ignored by design.
- Commit: `eb592d4` on `feature/G12-command-literals`.


---

# 3. Core mailbox and data models

### G13 — Implement account model ✅

Represent upstream accounts independently.

**Requirements:**
- Account identity.
- Connection information.
- Authentication reference.
- TLS configuration.
- Account status.
- Multiple accounts can coexist.

**Acceptance criteria:**
- Mailboxes can be associated with an account.
- Internal identifiers are independent of upstream usernames.
- Accounts are independently identifiable and can be namespaced for local clients.

**Implementation evidence (2026-12-15, Milestone 2):**
- `Account`, `AccountId`, `AuthReference`, `TlsConfig`/`TlsMode`, and `AccountStatus` in `src/mailbox/model.rs`.
- `AuthReference` is an opaque, validated credential reference; it does not contain secret material.
- `TlsConfig::validate` rejects blank or whitespace server names and plaintext mode without `allow_plaintext`.
- `Account::new`/`Account::validate` reject empty names, hosts, and usernames, zero ports, and invalid TLS settings.
- Tests: `auth_reference_rejects_empty_or_control_values`, `tls_config_rejects_plaintext_without_opt_in`, `tls_config_rejects_blank_server_name`, `account_status_defaults_to_unknown`, `account_new_validates_connection_fields`.
- The model supports multiple account instances; multi-account configuration and persistence are provided by G97.
- `src/database/accounts.rs` persists account identity, connection settings,
  credential references, TLS settings, connection limits, backoff, and status.
- Runtime status transitions are persisted by the scheduler: `Active` after a
  successful synchronization, `AuthenticationFailed` for authentication
  errors, `Unreachable` for network or TLS errors, and `Unknown` otherwise.
- Account identifiers are local database IDs, independent of upstream
  usernames, and mailbox names are account-scoped.
- Tests: account model validation tests, `sync_accounts_inserts_and_updates_without_duplicates`,
  and `runtime_settings_and_status_are_persisted`.
- Remaining: none.
- Commit: `f6609bb` (initial model); `81ea4a7` (merge of G97 persistence and
  runtime status).

### G14 — Implement mailbox model ✅

Represent remote mailboxes locally.

**Requirements:**
- Mailbox identity.
- Account association.
- Remote mailbox name.
- Attributes.
- UIDVALIDITY.
- UIDNEXT.
- Highest known MODSEQ.
- Synchronization status.

**Acceptance criteria:**
- Mailbox metadata survives restart.
- Mailbox identity is scoped to its account.

**Implementation evidence (2026-12-15 audit):**
- `Mailbox`, `MailboxId`, `MailboxAttributes`, and `SyncState` in `src/mailbox/model.rs`.
- `src/database/mailboxes.rs` persists remote name, attributes, UIDVALIDITY,
  UIDNEXT, highest MODSEQ, synchronization status, and account association.
- Mailbox identity is scoped by account through the database schema and the
  account-scoped local namespace.
- Tests: `migrations_are_idempotent`, `migrated_database_survives_reopen`,
  `uidvalidity_change_removes_previous_generation`, and mailbox discovery tests.
- Remaining: none.

### G15 — Implement message model ✅

Represent messages independently of IMAP server types.

**Requirements:**
- Internal message identifier.
- Mailbox association.
- UIDVALIDITY.
- UID.
- Flags.
- Internal date.
- Size.
- Message-ID.
- Envelope.
- Headers.
- MIME structure.
- Content availability.

**Acceptance criteria:**
- Message identity remains stable across application restarts.
- Metadata and actual message content are separate.

**Implementation evidence (2026-12-15, Milestone 2):**
- `Message`, `MessageId`, `Envelope`, `Flags`, `MimePart`, and `MimeStructure` in `src/mailbox/model.rs`.
- `Message.mime` holds an optional validated MIME tree; metadata and content remain separate (`headers`, `content`, `storage_reference`).
- `MimeStructure` validates section identifiers, rejects duplicate sections, and enforces parent/child section relationships.
- Tests: `mime_part_rejects_invalid_sections_and_media_tokens`, `mime_structure_finds_nested_parts`, `mime_structure_rejects_duplicate_sections`, `mime_structure_rejects_child_outside_parent`, `mime_structure_requires_empty_root_section`.
- `src/message_parse.rs` parses envelope, headers, and MIME structure from
  downloaded or appended messages.
- `src/database/messages.rs` persists message identity, flags, internal date,
  size, envelope, headers, MIME structure, content state, and storage
  reference; message metadata survives restart independently of content.
- Tests: `parses_envelope_headers_and_mime_structure`,
  `upsert_message_metadata_preserves_identity`, and storage recovery tests.
- Remaining: none.
- Commit: `86df6cd` (initial model); persistence and MIME parsing added later.

### G16 — Implement UID and UIDVALIDITY identity management ✅

Maintain correct upstream message identity.

**Identity:**

`Account + Mailbox + UIDVALIDITY + UID`

**Acceptance criteria:**
- UIDs are not treated as globally unique.
- UIDVALIDITY changes invalidate old UID mappings.
- Sequence numbers are not used as permanent message identifiers.
- Reconciliation restores valid mailbox mappings.

**Implementation evidence (2026-12-15):**
- `MessageIdentity` in `src/mailbox/model.rs` is scoped to account, mailbox, UIDVALIDITY, and UID.
- `MessageIdentity::new` rejects zero UIDVALIDITY and zero UID.
- Tests: `identity_requires_non_zero_uidvalidity_and_uid`, `identity_is_scoped_by_account_mailbox_and_epoch`.
- UIDVALIDITY changes remove the previous message generation and restart
  reconciliation against the new epoch.
- Sequence numbers are recomputed from sorted UIDs and never persisted.
- Tests: `uidvalidity_change_removes_previous_generation` and
  `uidvalidity_change_invalidates_local_generation`.
- Remaining: none.

### G17 — Implement message availability state model ✅

Track whether content is available locally.

**States:**
- MetadataAvailable
- HeadersAvailable
- CompleteMessageAvailable
- DownloadPending
- DownloadInProgress
- DownloadFailed
- ContentEvicted

**Acceptance criteria:**
- Cache availability is independent of remote message existence.
- Uncached messages are not reported as nonexistent.

**Implementation evidence (2026-12-15 audit):**
- `ContentAvailability` in `src/mailbox/model.rs` defines all seven required
  states and predicates (`is_complete`, `has_headers`,
  `is_download_in_flight`, `is_evicted`).
- `src/database/messages.rs` persists and parses every state, including
  download-pending, in-progress, failed, and evicted.
- Pending body downloads have their own durable queue; content publication,
  eviction, and storage recovery update availability consistently.
- Tests: `content_availability_predicates`,
  `publish_updates_database_after_store`,
  `recover_downgrades_complete_without_reference`, and eviction tests.
- Remaining: none.

### G18 — Implement mailbox session model ✅

Represent client mailbox selection and access state.

**Requirements:**
- Selected mailbox.
- Read-only/read-write mode.
- Message sequence mapping.
- Current mailbox state.
- Session-specific selection information.

**Acceptance criteria:**
- Multiple sessions can access the same mailbox.
- One client's selected mailbox does not alter another client's session state.

**Implementation evidence (2026-12-15 audit):**
- `Session` in `src/server/session.rs` owns its selected `MailboxSnapshot`,
  read-only/read-write mode, and sequence-number mapping.
- Sequence numbers are derived per session from the selected snapshot; they are
  never stored in shared mailbox state.
- `multiple_clients_have_independent_sessions` verifies that one client's
  selection and logout do not change another client's selected state.
- Remaining: none.

### G19 — Implement mailbox consistency rules ✅

Maintain consistent metadata and content references.

**Acceptance criteria:**
- Concurrent operations cannot create duplicate message identities.
- Metadata does not point to incomplete content as complete.
- Remote changes are reflected without corrupting local state.

**Implementation evidence (2026-12-15 audit):**
- Database uniqueness constraints cover account names and
  mailbox/UIDVALIDITY/UID message identity.
- Atomic publish and recovery keep `content_state` consistent with stored
  content; incomplete or missing files are downgraded rather than reported as
  complete.
- Remote-state application, UIDVALIDITY resets, and client mutations use
  transactions and the M1-service boundary.
- Tests: `unique_account_name_is_enforced`,
  `unique_message_identity_is_enforced`, `rolled_back_transaction_leaves_no_rows`,
  `recover_downgrades_complete_without_reference`,
  `uidvalidity_change_removes_previous_generation`, and synchronization tests.
- Remaining: none.

---

# 4. Database and message storage

### G20 — Select and integrate persistent database ✅

Evaluate and select a suitable embedded database.

**Evaluation criteria:**
- Transaction support.
- Crash recovery.
- Concurrent access.
- Rust ecosystem.
- Migration support.
- Deployment simplicity.

**Acceptance criteria:**
- Selected database is documented in `IMPLEMENTATION_PLAN.md`.
- Database opens and operates reliably.
- Schema migrations are supported.

**Implementation evidence (2026-12-15, Milestone 3):**
- `src/database/mod.rs` provides `DatabaseConfig`, `DatabaseDriver`, and `Database` over SeaORM 2.0.4.
- SQLite is the default: WAL, `foreign_keys = ON`, `busy_timeout = 5s`, five connections, and `0600` file permissions on Unix.
- `src/database/migrations/` contains the `Migrator` and the initial `app_metadata` migration.
- `src/main.rs` opens the database, applies migrations, runs a health check, and closes the pool during startup.
- Tests: `sqlite_database_opens_and_migrates`, `migrations_are_idempotent`, `migrated_database_survives_reopen`, `sqlite_database_file_is_private`, `config_rejects_invalid_pool_settings`, `from_url_defers_postgres_and_mysql`.
- PostgreSQL and MySQL URLs are recognized but deferred (D035, D049); the domain schema and directory permissions were implemented in later goals.
- Commit: `faa369a` (merge of G20 database integration).

### G21 — Implement database schema and migrations ✅

Persist:
- Accounts.
- Mailboxes.
- Messages.
- Synchronization checkpoints.
- Content availability.
- Pending operations.

**Acceptance criteria:**
- Schema is versioned.
- Migrations can be applied safely.
- Existing data survives upgrades.

**Implementation evidence (2026-12-15, Milestone 3):**
- Migration `m20261215_000002_create_core_schema` creates `accounts`, `mailboxes`, `messages`, `sync_state`, and `pending_operations`.
- Foreign keys cascade from accounts to mailboxes/messages/sync state/pending operations; pending-operation message references use `SET NULL`.
- Unique constraints cover account local names, mailbox names per account, message identity `(mailbox_id, uidvalidity, uid)`, and one sync-state row per mailbox.
- `src/database/entities/` defines SeaORM entities for every table.
- Tests: `core_schema_tables_exist`, `foreign_keys_are_enforced`, `unique_account_name_is_enforced`, `unique_message_identity_is_enforced`, `core_records_survive_reopen`.
- Migration `m20261215_000003_fix_app_metadata_timestamps` repairs legacy SQLite `app_metadata` tables whose timestamp columns were created as TEXT, preserving rows and converting timestamps to INTEGER.
- Test `legacy_app_metadata_timestamps_are_migrated` reproduces the legacy schema and verifies the repair.
- Message content-state persistence was added by G23; repository operations were completed by G97.
- Commit: `daf0369` (merge of G21 core schema); legacy timestamp repair: `97b3277`.

### G22 — Implement filesystem message storage ✅

Implement persistent storage of raw messages.

**Requirements:**
- Store complete RFC 5322 messages.
- Use stable internal identifiers.
- Support streaming reads.
- Support large messages.
- Avoid unsafe paths based on remote data.

**Acceptance criteria:**
- Stored messages can be retrieved after restart.
- Storage does not depend on remote UIDs as the sole identity.

**Implementation evidence (2026-12-15):**
- `MessageStore` trait in `src/storage/mod.rs`.
- `FilesystemMessageStore` in `src/storage/filesystem.rs` implements store, load, and remove with path-safe `StorageReference`.
- Tests: `store_and_load_preserve_binary_content`, `load_missing_content_returns_none`, `storing_again_replaces_content`, `remove_is_idempotent`, `open_creates_storage_and_temp_directories`, `read_section_full_returns_stored_content`, `read_section_reports_unsupported_sections`, `read_section_missing_full_returns_not_cached`, `content_status_reports_complete_and_missing`.
- `content_status` reports `Complete`/`Missing` from filesystem metadata; header, body, and MIME-part extraction are added by G24.
- `MessageStore::open` provides a streaming `Read` reader; `FilesystemMessageStore` returns a buffered file reader.
- Tests: `open_streams_large_message_in_chunks` (1 MiB read in 8 KiB chunks), `open_missing_content_returns_none`, `stored_message_survives_store_reopen`.
- Database linkage is provided by G23: `publish_message` updates content availability after filesystem publication.

### G23 — Implement atomic message publication ✅

Ensure interrupted downloads cannot appear as complete messages.

**Requirements:**
- Temporary storage.
- Content validation.
- Atomic publication.
- Database availability update after successful commit.

**Acceptance criteria:**
- Failed downloads do not appear as complete messages.
- Crash recovery handles temporary content safely.

**Implementation evidence (2026-12-15, Milestone 2):**
- `FilesystemMessageStore::store` writes to `tmp/`, calls `sync_all`, then renames into place.
- Test: `store_and_load_preserve_binary_content` also asserts the temporary directory is empty after publication.

**Implementation evidence (2026-12-15, Milestone 3):**
- `FilesystemMessageStore::store` rejects empty content and keeps the temporary-file, `sync_all`, and rename publication sequence.
- `FilesystemMessageStore::open` removes stale temporary files left by interrupted writes.
- `publish_message` stores content first, then calls `ContentStateWriter::mark_content_available`.
- `Database` implements `ContentStateWriter`, updating `content_state = complete` and `storage_reference` only after publication succeeds.
- Tests: `store_rejects_empty_content`, `open_removes_stale_temporary_files`, `publish_updates_database_after_store`, `publish_missing_message_returns_not_found`, `publish_rejects_empty_content`.
- Full content validation beyond non-empty content and orphaned published-file recovery remain G25.
- Commit: `9fce692` (merge of G23 atomic publication).

### G24 — Implement message section retrieval ✅

Support retrieval of:

- Complete message.
- Header.
- Body.
- MIME section.
- Attachment.
- Partial byte ranges where supported.

**Acceptance criteria:**
- Requested sections can be retrieved without requiring unnecessary full-message materialization.
- Message content remains binary-safe.

**Implementation evidence (2026-12-15, Milestone 3):**
- `FilesystemMessageStore::read_section` supports full messages, headers, body, and MIME parts.
- Header and body retrieval stream from the stored file; headers stop at the header/body separator without materializing the body.
- `mailparse` 0.19 parses MIME parts; attachments are retrievable through their MIME section identifier, and raw encoded body bytes are preserved.
- `MessageStore::read_range` and the filesystem implementation provide efficient byte-range reads.
- Tests: `read_section_headers_and_body`, `read_section_mime_parts`, `read_range_returns_requested_bytes`.
- IMAP `BODY[section]` and `BODY[]<offset.length>` command wiring remains in the front-facing server milestone.
- MIME-part retrieval materializes the full message for parsing; header/body retrieval does not.
- Commit: `117b152` (merge of G24 message sections).

### G25 — Implement storage recovery ✅

Detect and recover from:

- Incomplete downloads.
- Orphaned storage objects.
- Missing message files.
- Inconsistent database references.

**Acceptance criteria:**
- Recovery does not silently corrupt metadata.
- Missing content is marked unavailable rather than fabricated.

**Implementation evidence (2026-12-15, Milestone 3):**
- `src/storage/recovery.rs` provides `recover_storage`, `RecoveryReport`, and the `ContentIndex` boundary.
- `src/database/recovery.rs` implements the database side of recovery.
- Startup removes stale temporary files, clears references to missing files, downgrades complete records without references, and promotes existing references to complete.
- Orphaned files are counted and reported but not deleted; retention/eviction remains G27.
- Tests: `recover_clears_missing_files_and_reports_orphans`, `recover_downgrades_complete_without_reference`, `recover_promotes_reference_with_existing_file`.
- Commit: `e2a5861` (merge of G25 storage recovery).

### G26 — Implement storage usage reporting ✅

Report:
- Total message storage.
- Number of complete messages.
- Number of partially cached messages.
- Available and unavailable content.
- Storage growth.

**Implementation evidence (2026-12-15, Milestone 3):**
- `src/storage/usage.rs` provides `measure_storage`, `StorageUsageReport`, and the `UsageSnapshotStore` boundary.
- `src/database/usage.rs` persists the last total in `app_metadata` and reports growth against that snapshot.
- Startup logs total bytes, complete/partial/unavailable counts, missing files, orphaned files, and growth.
- Tests: `usage_counts_content_and_tracks_growth`, `usage_snapshot_survives_database_reopen`.
- Growth is the delta from the previous startup snapshot, not a time-series history.
- Commit: `3687896` (merge of G26 storage usage).

### G27 — Implement configurable retention and eviction ✅

Support configurable retention policies.

**Default:**
- Metadata retention: indefinite.
- Downloaded message retention: indefinite.
- Storage limit: unlimited.

**Acceptance criteria:**
- Eviction is disabled by default.
- Configured eviction preserves metadata.
- Evicted content is distinguishable from content never downloaded.

**Implementation evidence (2026-12-15, Milestone 3):**
- `RetentionConfig` defaults to no content retention and no storage limit.
- CLI flags `--content-retention-days` and `--storage-limit-bytes` configure the policy.
- `src/storage/eviction.rs` provides `RetentionPolicy`, `evict_content`, and `EvictionReport`.
- `src/database/eviction.rs` selects complete messages and marks them `content_evicted` without deleting metadata.
- Eviction removes files only after the database state changes, preserving message rows and flags.
- Tests: `eviction_is_disabled_by_default`, `time_based_eviction_preserves_metadata`, `storage_limit_evicts_oldest_content`.
- Metadata retention remains indefinite; eviction applies to downloaded content only.
- Commit: `0cc6d23` (merge of G27 retention).

---

### G95 — Define message section and content-status storage interface ✅

Define the storage boundary for retrieving message content by section.

**Requirements:**
- Full-message retrieval.
- Header retrieval.
- Body retrieval.
- MIME-part retrieval by section identifier.
- Explicit content status.
- Explicit unsupported-section result.
- No dependency on IMAP protocol types.

**Acceptance criteria:**
- The interface is project-owned and unit-tested.
- Unsupported sections return an explicit result, not fabricated content.
- The filesystem store implements full-message retrieval and content status.

**Implementation evidence (2026-12-15, Milestone 2):**
- `StoredContent` and `StoredContentStatus` in `src/storage/mod.rs`.
- `MessageStore::read_section` returns `Available`, `NotCached`, or `Unsupported(section)`; `content_status` reports `Complete` or `Missing`.
- `FilesystemMessageStore` implements `content_status` with filesystem metadata and inherits the default section behavior.
- `Error::Unsupported` added for explicit unsupported operations.
- Tests: `read_section_full_returns_stored_content`, `read_section_reports_unsupported_sections`, `read_section_missing_full_returns_not_cached`, `content_status_reports_complete_and_missing`, `unsupported_error_reports_context`.
- Header, body, and MIME-part extraction are implemented by G24.
- Commit: `abd0562` (merge of `feature/G95-storage-interface`).

---

# 5. Upstream connectivity

### G28 — Select Rust IMAP client implementation ✅

Evaluate existing Rust IMAP client libraries.

**Requirements:**
- Async operation.
- TLS.
- Authentication.
- UID FETCH.
- UID SEARCH.
- IDLE.
- Partial FETCH.
- Literal handling.
- Large-message handling.

**Acceptance criteria:**
- Candidate selection is documented.
- Actual crate APIs are verified.
- The selected library can perform required synchronization operations.

**Implementation evidence (2026-12-15, Milestone 4):**
- Selected `async-imap` 0.12.0 with the `runtime-tokio` feature; decision
  recorded in `IMPLEMENTATION_PLAN.md` §4.2 and `DECISIONS.md` D006, D032.
- Added `async-imap`, `tokio-rustls`, `rustls`, `rustls-native-certs`,
  `rustls-pemfile`, `futures-util`, and `secrecy` to `Cargo.toml`.
- Verified the 0.12.0 source APIs for LOGIN, CAPABILITY, LIST, EXAMINE,
  UID FETCH/SEARCH, IDLE, literals, and partial FETCH.
- `cargo check` passes with the selected dependencies.
- Known limitation: `async-imap` buffers message literals; oversized messages
  are rejected by the client instead of being streamed.
- Commit: f3d4450.

### G29 — Implement upstream connection management ✅

Implement:
- TCP connection.
- TLS establishment.
- Certificate verification.
- Connection timeout.
- Connection lifecycle.
- Graceful disconnection.

**Acceptance criteria:**
- Secure connections work.
- Invalid certificates are rejected.
- Network errors are reported clearly.

**Implementation evidence (2026-12-15, Milestone 4):**
- `src/upstream/tls.rs` loads system roots and an optional PEM CA file,
  builds a rustls connector with mandatory verification, and resolves DNS/IP
  server names.
- `src/upstream/connection.rs` implements TCP connect, implicit TLS, STARTTLS,
  per-phase timeouts, greeting handling, and clear network/TLS errors.
- Plaintext-only upstream connections are explicitly rejected in Milestone 4.
- Tests use a local TLS/STARTTLS IMAP server and verify successful handshakes,
  rejection of an untrusted self-signed certificate, STARTTLS upgrade, timeout
  reporting, and plaintext rejection.
- `cargo test`: 103 unit tests and 4 protocol integration tests pass.
- Commit: 9850608.

### G30 — Implement upstream authentication ✅

Support the authentication mechanisms required by selected providers.

**Acceptance criteria:**
- Credentials are handled securely.
- Authentication errors are distinguished from network failures.
- Credentials are not logged.

**Implementation evidence (2026-12-15, Milestone 4):**
- `src/upstream/credentials.rs` provides `CredentialProvider` and
  `EnvironmentCredentialProvider`; environment keys are derived from the opaque
  account `auth_reference`.
- Passwords are wrapped in `secrecy::SecretString`, which redacts debug output
  and zeroizes on drop.
- `src/upstream/client.rs` authenticates with `async-imap` LOGIN, applies the
  connection timeout, and maps authentication failures to
  `Error::Authentication`.
- Tests verify successful login, authentication failure, environment-key
  normalization, and that error text does not contain the supplied password.
- `cargo test`: 108 unit tests and 4 protocol integration tests pass.
- Commit: 9a1c561.

### G31 — Implement upstream capability discovery ✅

Discover and record upstream capabilities.

**Acceptance criteria:**
- Synchronization can choose QRESYNC/CONDSTORE or fallback behaviour.
- Unsupported commands are not assumed to exist.

**Implementation evidence (2026-12-15, Milestone 4):**
- `ImapUpstream::capabilities` maps the upstream CAPABILITY response to
  `UpstreamCapabilities`.
- CONDSTORE, QRESYNC, IDLE, MOVE, UIDPLUS, and STARTTLS are detected; all
  unsupported flags default to false.
- Tests verify both a fully capable server and a server advertising only
  IMAP4rev1.
- `cargo test`: 110 unit tests and 4 protocol integration tests pass.
- Commit: 9a0002d.

### G32 — Implement upstream mailbox discovery ✅

Discover accessible mailboxes and persist them locally.

**Acceptance criteria:**
- Mailbox hierarchy and attributes are stored.
- Changes to mailbox lists can be detected.

**Implementation evidence (2026-12-15, Milestone 4):**
- `ImapUpstream::list_mailboxes` uses LIST, maps `\Noselect`, `\Marked`,
  `\HasChildren`, `\HasNoChildren`, and the hierarchy delimiter, then reads
  UIDVALIDITY, UIDNEXT, and HIGHESTMODSEQ with EXAMINE.
- `src/database/mailboxes.rs` persists mailboxes with account scoping,
  attributes and delimiter JSON, UID state, and preserved sync status.
- `src/upstream/discovery.rs` upserts discovered mailboxes and reports
  discovered, updated, and locally-removed names without deleting cached data.
- Tests verify hierarchy persistence, non-selectable mailboxes, UID state,
  updates, and removal detection.
- `cargo test`: 114 unit tests and 4 protocol integration tests pass.
- Commit: f2c380d.

### G33 — Implement upstream message retrieval ✅

Retrieve:
- Message metadata.
- Headers.
- Flags.
- Complete messages.
- MIME sections.

**Acceptance criteria:**
- Large messages are handled safely.
- Content is stored persistently.
- Duplicate downloads are avoided.

**Implementation evidence (2026-12-15, Milestone 4):**
- `ImapUpstream::fetch_metadata` issues one UID FETCH for UID, FLAGS,
  INTERNALDATE, RFC822.SIZE, ENVELOPE, headers, and BODYSTRUCTURE, and maps
  them into project-owned envelope, flag, and MIME models.
- `ImapUpstream::fetch_content` checks RFC822.SIZE before requesting
  `BODY.PEEK[]`; oversized messages return `Error::Unavailable` without a
  body download.
- `ImapUpstream::fetch_section` retrieves full content, headers, text, or a
  numbered MIME part.
- `src/database/messages.rs` persists metadata, flags, envelope, headers, and
  MIME structure while preserving existing content state.
- `src/upstream/fetch.rs` persists metadata first, publishes content through
  the filesystem store, and skips download when complete content already
  exists.
- Tests cover metadata mapping, section retrieval, persistent content,
  duplicate-download avoidance, and oversized-message rejection.
- `cargo test`: 118 unit tests and 4 protocol integration tests pass.
- Commit: e63ba74.

---

# 6. Synchronization engine

### G34 — Implement initial account synchronization ✅

Synchronize each newly configured account independently.

**Requirements:**
- Connect.
- Authenticate.
- Discover capabilities.
- Discover mailboxes.
- Discover message UIDs.
- Download metadata and headers.
- Schedule body downloads.

**Acceptance criteria:**
- Local mailbox metadata accurately represents the upstream mailbox.
- Synchronization progress is persisted.
- One account's synchronization does not block another.

**Implementation evidence (2026-12-15, Milestone 4):**
- `ImapUpstream::select_mailbox` and `search_all_uids` provide the UID
  discovery needed after mailbox discovery.
- `src/upstream/sync.rs` runs capabilities, mailbox discovery, UID search,
  batched metadata/header FETCH, metadata persistence, and body-download
  scheduling for one account.
- `sync_configured_accounts` connects and synchronizes configured accounts
  concurrently; one account's connection or failure does not serialize the
  others.
- Mailbox sync status and last-success timestamps are persisted through
  `mark_mailbox_sync_started`, `mark_mailbox_sync_completed`, and
  `mark_mailbox_sync_failed`.
- Body downloads are queued once per message in `pending_operations` through
  `enqueue_body_download`.
- `Database::list_accounts` and `find_account` provide the account boundary
  used by the synchronizer.
- Tests cover concurrent synchronization of two accounts, mailbox/message
  persistence, body scheduling, and duplicate scheduling avoidance.
- `cargo test`: 120 unit tests and 4 protocol integration tests pass.
- Commit: af9ddfb.

### G35 — Implement incremental mailbox synchronization ✅

Detect:
- New messages.
- Changed flags.
- Deleted messages.
- Mailbox metadata changes.

**Acceptance criteria:**
- Only necessary information is transferred during normal incremental synchronization.
- Repeated synchronization does not create duplicate records.

**Implementation evidence (2026-12-15, Milestone 4):**
- `ImapUpstream::search_uids_since` transfers only UIDs above the stored
  cursor; `fetch_flags_changed_since` uses CONDSTORE when available and
  `fetch_flags` is the non-CONDSTORE fallback.
- `src/database/sync_state.rs` persists `last_uid_checked` and
  `highest_modseq` per mailbox, with local maximum UID used as the cursor
  fallback for existing caches.
- UIDVALIDITY changes delete the previous message generation and cursor in
  `upsert_mailbox`, then resynchronize from scratch.
- Upstream deletions remove local rows and cached content after comparing
  upstream UIDs with local UIDs.
- Repeated synchronization reuses message identity, so no duplicate records
  are created.
- Tests cover new-message-only transfer, flag changes, deletion, repeated
  synchronization, and UIDVALIDITY invalidation.
- `cargo test`: 123 unit tests and 4 protocol integration tests pass.
- Commit: 64acb84.

### G36 — Implement QRESYNC/CONDSTORE synchronization ✅

Use QRESYNC and CONDSTORE when supported.

**Acceptance criteria:**
- Changed messages and flags can be detected efficiently.
- Highest known MODSEQ is persisted.
- Fallback behaviour works when extensions are unavailable.

**Implementation evidence (2026-12-16, Milestone 20):**
- CONDSTORE is used when advertised: changed flags are fetched with
  `CHANGEDSINCE`, and the highest MODSEQ is persisted per mailbox in
  `sync_state`.
- QRESYNC is used when the upstream advertises it and a persisted UIDVALIDITY
  and MODSEQ exist. `src/upstream/qresync.rs` opens a short-lived authenticated
  connection, issues `SELECT <mailbox> (QRESYNC (<uidvalidity> <modseq>))` over
  the public `async-imap` raw response API, and parses `VANISHED (EARLIER)`.
- Expunged UIDs are deleted directly without a full UID scan. New messages are
  still discovered with `UID SEARCH UID <last+1>:*`; flag changes use
  CONDSTORE.
- Without QRESYNC, or on an initial sync without a MODSEQ checkpoint, the
  existing UID/CONDSTORE full reconciliation path runs. This fallback is tested.
- Tests: `upstream::qresync::tests::selects_qresync_and_collects_vanished_uids`,
  `upstream::sync::tests::qresync_vanished_uids_remove_local_messages`, and the
  existing CONDSTORE/fallback tests.
- G102 is achieved. Validation: `cargo fmt --check`, `cargo check`,
  `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
  pass.

### G37 — Implement UID-based fallback synchronization ✅

Provide fallback synchronization using UID-based operations.

**Acceptance criteria:**
- New messages are discovered.
- Deletions are detected.
- Flag changes are reconciled.
- UIDVALIDITY changes trigger mailbox reconciliation.

**Implementation evidence (2026-12-15, Milestone 4):**
- New messages are discovered with `UID SEARCH UID <cursor+1>:*` through
  `ImapUpstream::search_uids_since`.
- Deletions are detected by comparing `UID SEARCH ALL` with local UIDs and
  removing stale rows and cached content.
- Flag changes are reconciled with `UID FETCH ... (UID FLAGS)`, used both as
  the non-CONDSTORE fallback and for initial flag state.
- UIDVALIDITY changes delete the previous message generation and cursor,
  forcing a full mailbox reconciliation.
- Tests cover each acceptance criterion, including a no-CONDSTORE server.
- `cargo test`: 124 unit tests and 4 protocol integration tests pass.
- Commit: see feature/G37-uid-fallback.

### G38 — Implement IDLE-based change detection ✅

Use upstream IDLE where supported.

**Acceptance criteria:**
- Remote mailbox changes trigger synchronization.
- IDLE connection failures are handled.
- Periodic polling remains available as fallback.

**Implementation evidence (2026-12-15, Milestone 4):**
- `ImapUpstream::idle_wait` enters IDLE, waits with a bounded timeout, leaves
  IDLE cleanly, and returns the reusable session plus an `IdleOutcome`.
- `sync_account_on_idle` runs a normal synchronization when IDLE reports new
  data and returns without synchronizing on timeout.
- IDLE connection errors are mapped to project errors so callers can reconnect
  or poll.
- A timeout leaves the session usable; the test then performs a normal
  synchronization on the same connection.
- Tests cover change-triggered synchronization, timeout-based polling, and
  IDLE connection failure.
- `cargo test`: 127 unit tests and 4 protocol integration tests pass.
- Commit: b18085f.

### G39 — Implement synchronization scheduler ✅

Schedule:
- Initial synchronization.
- Periodic synchronization.
- IDLE-triggered synchronization.
- Manual synchronization.
- Body downloads.
- Full reconciliation.

**Default:**
- Background polling interval: 5 minutes.
- Full reconciliation interval: 24 hours.

**Acceptance criteria:**
- Duplicate jobs are prevented.
- Metadata synchronization has priority over bulk downloads.
- Each account is scheduled independently.

**Implementation evidence (2026-12-15, Milestone 4):**
- `src/upstream/scheduler.rs` defines initial, incremental, full
  reconciliation, IDLE, manual, and body-download job kinds.
- Defaults are 300-second polling and 86,400-second full reconciliation,
  verified by test.
- Queued and active jobs are tracked per `(account, kind)`, so duplicate jobs
  are rejected until completion.
- `next_job` orders metadata jobs before `BodyDownload` jobs.
- Per-account schedules track independent polling and full-reconciliation
  deadlines.
- `cargo test`: 133 unit tests and 4 protocol integration tests pass.
- Milestone 9 added `src/sync/runtime.rs`, a long-lived runner that enqueues
  due jobs, executes them, and completes them; `main.rs` starts it for accounts
  whose credential environment variable is present and keeps the shutdown
  sender alive for the process lifetime. The runner's retry test verifies that
  a failed account is attempted again on the next poll.
- Commit: 099a4c9.

### G40 — Implement reconnect and retry strategy ✅

**Defaults:**
- Initial retry: 30 seconds.
- Maximum retry: 15 minutes.
- Exponential backoff.
- Connection timeout: 30 seconds.

**Acceptance criteria:**
- Transient failures are retried.
- Authentication failures are reported separately.
- Synchronization resumes when connectivity returns.

**Implementation evidence (2026-12-15, Milestone 4):**
- `src/upstream/retry.rs` defines the 30-second initial delay, 15-minute cap,
  exponential backoff, and 30-second connection timeout defaults.
- `retry_operation` retries network failures with capped exponential backoff
  and can wrap connection plus synchronization attempts.
- Authentication and protocol failures are terminal and returned without
  retrying.
- Tests cover backoff growth and capping, transient recovery, authentication
  short-circuiting, and attempt limits.
- `cargo test`: 139 unit tests and 4 protocol integration tests pass.
- Commit: e147377.

### G41 — Implement synchronization checkpoint persistence ✅

Persist:
- Last successful synchronization.
- Last attempted synchronization.
- Last UID checked.
- Highest known MODSEQ.
- Current synchronization state.
- Last synchronization error.

**Acceptance criteria:**
- Synchronization resumes after process restart.
- Checkpoints are only advanced after corresponding operations are safely committed.

**Implementation evidence (2026-12-15, Milestone 4):**
- The `sync_state` table persists last successful and attempted timestamps,
  last UID checked, highest MODSEQ, status, and last error.
- `Database::load_mailbox_checkpoint` returns the full checkpoint;
  `MailboxSyncCursor` remains the lightweight cursor used by synchronization.
- `sync_mailbox` writes the cursor only after metadata, flag, and deletion
  work has completed, so an interrupted run repeats safely from the prior
  checkpoint.
- A restart test closes and reopens the database, verifies the checkpoint,
  and confirms the next synchronization transfers no duplicate messages.
- A failed-status test confirms the last successful timestamp is preserved
  while the error is recorded.
- `cargo test`: 141 unit tests and 4 protocol integration tests pass.
- Commit: a603822.

### G42 — Implement remote deletion reconciliation ✅

Detect messages removed from upstream.

**Acceptance criteria:**
- Deleted messages are no longer presented as active remote mailbox messages.
- Retained local content is not confused with an active remote message.
- Deletions are correctly handled after restart.

**Implementation evidence (2026-12-15, Milestone 4):**
- `sync_mailbox` compares upstream UIDs with local UIDs for the mailbox
  generation and deletes stale message rows.
- Cached content is removed before the metadata row, so retained storage
  cannot be mistaken for an active remote message.
- Pending body-download operations for a deleted message are removed by
  `delete_message_by_uid`.
- A restart test synchronizes two messages, reopens the database, synchronizes
  a server with one message, and confirms the deleted message is absent.
- `cargo test`: 142 unit tests and 4 protocol integration tests pass.
- Commit: 3fe02b7.

---

### G96 — Define upstream and synchronization interfaces ✅

Define the read-only boundary between the synchronization engine and an
upstream IMAP source.

**Requirements:**
- Upstream capability description.
- Remote mailbox discovery.
- Remote message metadata retrieval.
- Remote message content retrieval.
- Synchronization engine entry points.
- Project-owned request and response types.
- No dependency on a specific IMAP client library.

**Acceptance criteria:**
- The interfaces compile and have unit tests.
- The upstream boundary is read-only at this milestone.
- Local modification replay was delivered by the offline-modification goals G70–G74.

**Implementation evidence (2026-12-15, Milestone 2):**
- `src/upstream/mod.rs`: `UpstreamSource` trait and `UpstreamCapabilities`, `RemoteMailbox`, `RemoteMessageMetadata`, `RemoteMessageContent`.
- `src/sync/mod.rs`: `SynchronizationEngine` trait and `SyncReport`, `SynchronizationStatus`.
- Both boundaries use project-owned mailbox models and have no IMAP client dependency.
- Tests: `upstream_capabilities_default_to_disabled`, `upstream_source_is_object_safe`, `sync_report_defaults_to_empty`, `synchronization_engine_is_object_safe`.
- The upstream boundary was read-only at this milestone; local modification replay was implemented by G70–G74.
- Commit: `fb22fc0` (merge of `feature/G96-sync-interfaces`).

---

# 7. Caching and download policy

### G43 — Implement metadata-first caching ✅

Synchronize mailbox and message metadata proactively.

**Acceptance criteria:**
- Mailbox listings are available locally.
- Message summaries can be displayed without downloading bodies.

**Implementation evidence (2026-12-15, Milestone 4):**
- Mailbox discovery persists every selectable mailbox locally, and
  `Database::list_mailboxes` serves listings without upstream access.
- Message metadata, envelopes, flags, sizes, and headers are persisted during
  synchronization while complete bodies are only queued.
- The concurrency synchronization test verifies local mailbox listings and
  message summaries with `content.is_complete() == false`.
- `cargo test`: 142 unit tests and 4 protocol integration tests pass.
- Commit: 2458744.

### G44 — Implement proactive header synchronization ✅

Download headers for all discovered messages according to configured policy.

**Acceptance criteria:**
- Headers remain available offline.
- Repeated synchronization does not download unchanged headers unnecessarily.

**Implementation evidence (2026-12-15, Milestone 4):**
- `fetch_metadata` requests `BODY.PEEK[HEADER]` together with envelope,
  flags, size, and MIME structure.
- `upsert_message_metadata` persists headers and advances the message to the
  headers-available content state.
- Incremental synchronization searches only UIDs above the cursor, so
  unchanged headers are not fetched again; the repeated-sync test asserts
  zero new messages on the second pass.
- Headers are served from the local database after restart.
- `cargo test`: 142 unit tests and 4 protocol integration tests pass.
- Commit: 389758a.

### G45 — Implement recent-message body synchronization ✅

**Default:** Download complete messages received within the most recent 90 days.

**Acceptance criteria:**
- Recent messages are downloaded in the background.
- Downloads survive restarts.
- The period can be changed through configuration.

**Implementation evidence (2026-12-15, Milestone 4):**
- `AccountSyncContext` defaults to a 90-day body window and can be changed
  with `with_body_download_window`; `None` downloads every body.
- Synchronization queues only messages inside the window and records
  `scheduled_downloads`.
- Pending body downloads are persisted in `pending_operation`, so they survive
  process restarts.
- `process_pending_body_downloads` claims queued operations, downloads and
  stores content, then marks each operation completed or failed.
- Tests cover recent scheduling, restart recovery, old-message exclusion, and
  a custom window.
- `cargo test`: 144 unit tests and 4 protocol integration tests pass.
- Commit: 411d484.

### G46 — Implement lazy retrieval of older message bodies ✅

Older message bodies should be downloaded when requested.

**Acceptance criteria:**
- Cached content is served immediately.
- Missing content is fetched online.
- Retrieved content is persisted.
- Offline cache misses return appropriate errors.

**Implementation evidence (2026-12-15, Milestone 4):**
- `load_cached_content` reads complete content from the message store without
  an upstream call.
- `get_or_fetch_message_content` returns cached content first and otherwise
  fetches, persists, and returns the missing body.
- A network failure during a cache miss becomes `Error::Unavailable`, which
  distinguishes an offline miss from a nonexistent message.
- Tests verify one upstream body fetch followed by a cache hit, and the
  offline error mapping.
- `cargo test`: 146 unit tests and 4 protocol integration tests pass.
- Commit: b2bfe7e.

### G47 — Implement attachment handling ✅

Preserve attachments with complete downloaded messages.

Fetch missing content on demand when online.

**Acceptance criteria:**
- Cached attachments remain available offline.
- Missing attachments are not fabricated.
- Large attachment retrieval is handled efficiently.

**Implementation evidence (2026-12-15, Milestone 4):**
- Complete downloads store the raw MIME message, so attachment bytes are
  preserved with the body.
- `MessageStore::read_section` serves headers, body, and MIME-part sections
  from cached content and returns `NotCached` or `Unsupported` instead of
  fabricating missing data.
- Oversized messages are rejected with `Unavailable` while metadata remains
  usable.
- Client-facing MIME-part FETCH now streams the requested part directly from
  the stored message file after resolving its byte range, so large attachment
  sections no longer need a section-sized buffer.
- FETCH of any non-header section ensures the complete message is retrieved and
  published before serving it, so individually requested sections are persisted
  as part of the complete message.
- Tests: `open_section_streams_mime_part_body`,
  `read_section_mime_parts`, and
  `streamed_mime_part_ignores_buffering_limit`.
- Remaining: none.
- Commit: 219eeb2 (initial attachment handling); `b3b28d3` (merge of MIME-part
  streaming).

### G48 — Implement duplicate-download prevention ✅

Coordinate concurrent requests for the same uncached content.

**Acceptance criteria:**
- Multiple clients requesting the same missing content do not cause unnecessary duplicate upstream FETCH operations.
- All waiting clients receive the resulting content or a clear error.

**Implementation evidence (2026-12-15, Milestone 4):**
- `ContentFetchCoordinator` keeps one async lock per mailbox generation and
  UID, releasing unused entries as callers finish.
- `get_or_fetch_message_content_coordinated` serializes cache misses and
  re-checks the cache after acquiring the lock, so waiting callers reuse the
  first result.
- A concurrent two-session test confirms both callers receive identical
  content with exactly one upstream body fetch.
- `cargo test`: 148 unit tests and 4 protocol integration tests pass.
- Commit: 219eeb2.

### G49 — Implement configurable caching policies ✅

Support:
- Lazy.
- Recent.
- Background.
- Full.
- Hybrid.

**Acceptance criteria:**
- Global policy is configurable.
- Default behaviour follows `REQUIREMENTS.md`.
- Future per-mailbox overrides can be added without redesigning the cache subsystem.

**Implementation evidence (2026-12-15, Milestone 4):**
- `CachePolicy` models Lazy, Recent(window), Background, Full, and
  Hybrid(window) policies.
- `AccountSyncContext::with_cache_policy` configures the global policy; the
  default is Hybrid with the 90-day recent window required by
  `REQUIREMENTS.md`.
- Policy selection is isolated in `should_download_body`, so a future
  per-mailbox override only needs to supply a mailbox-specific policy.
- Tests cover every policy variant and the default.
- `cargo test`: 148 unit tests and 4 protocol integration tests pass.
- Commit: 219eeb2.

---

# 8. Client-facing IMAP functionality

### G50 — Implement mailbox listing ✅

Support LIST and related mailbox discovery operations.

**Acceptance criteria:**
- Mailboxes are served from local metadata.
- Mailbox hierarchy and attributes are preserved.
- Account-scoped mailbox names are preserved.

**Implementation evidence (2026-12-15, Milestone 7):**
- `LIST`/`LSUB` are served from `Database::list_mailboxes` through
  `LocalBackend::list_mailboxes`.
- Names are account-scoped (`work/INBOX`); attributes and the `/` delimiter are
  emitted. `*` and `%` wildcard matching is implemented.
- Test: `client_can_list_select_search_and_fetch_cached_messages`.
- Commit: 7c81e5b.


### G51 — Implement SELECT and EXAMINE ✅

Support selecting mailboxes.

**Acceptance criteria:**
- Correct mailbox state is returned.
- UIDVALIDITY and UIDNEXT are correct.
- Read-only and read-write states are distinguished.

**Implementation evidence (2026-12-15, Milestone 7):**
- `SELECT` and `EXAMINE` return FLAGS, EXISTS, RECENT, UIDVALIDITY, UIDNEXT,
  and PERMANENTFLAGS from local metadata.
- Read-only state is reported as `[READ-ONLY]` for EXAMINE and `[READ-WRITE]`
  for SELECT.
- Test: `authentication_failure_and_read_only_select_are_reported`.
- Commit: 7c81e5b.


### G52 — Implement STATUS ✅

Provide mailbox status from local metadata.

**Acceptance criteria:**
- Message counts and relevant mailbox state are accurate.
- Upstream connectivity is not required for cached state.

**Implementation evidence (2026-12-15, Milestone 7):**
- `STATUS` computes MESSAGES, RECENT, UNSEEN, UIDNEXT, and UIDVALIDITY from the
  local database; no upstream connection is used.
- Unsupported status items return `BAD [UNSUPPORTED]`.
- Test: `client_can_list_select_search_and_fetch_cached_messages`.
- Commit: 7c81e5b.


### G53 — Implement SEARCH ✅

Support IMAP searches using local metadata and available content.

**Acceptance criteria:**
- Search results reflect available indexed information.
- Search completeness is not overstated.
- Unsupported search conditions are handled correctly.

**Implementation evidence (2026-12-15, Milestone 7):**
- `SEARCH` and `UID SEARCH` support ALL, SEEN, UNSEEN, FLAGGED, DELETED, DRAFT,
  ANSWERED, RECENT, FROM, TO, CC, SUBJECT, BODY, HEADER, SINCE, BEFORE, ON,
  LARGER, SMALLER, KEYWORD, UNKEYWORD, and UID ranges.
- Body search only examines cached content and therefore does not claim
  completeness for uncached messages. Unsupported keys return BAD.
- Tests: `client_can_list_select_search_and_fetch_cached_messages` and the
  search-parser unit tests.
- Commit: 7c81e5b.


### G54 — Implement FETCH ✅

Support retrieval of:

- FLAGS.
- INTERNALDATE.
- RFC822.SIZE.
- ENVELOPE.
- BODYSTRUCTURE.
- BODY sections.
- Header sections.
- Full message content.
- Partial message content.

**Acceptance criteria:**
- Cached content is served locally.
- Missing content is retrieved when possible.
- Offline cache misses return appropriate responses.

**Implementation evidence (2026-12-15, Milestone 7):**
- FETCH/UID FETCH support FLAGS, INTERNALDATE, RFC822.SIZE, ENVELOPE,
  BODYSTRUCTURE, BODY, RFC822, RFC822.HEADER, RFC822.TEXT, BODY/HEADER/TEXT
  sections, MIME sections, and partial `<start.length>` retrieval.
- Cached content is served as IMAP literals without UTF-8 conversion; missing
  body content returns NIL rather than being reported as nonexistent.
- Header sections are served from cached metadata even when the message body
  file is absent. When raw headers were not cached, headers are synthesized
  from the stored ENVELOPE, preventing clients such as Claws Mail from failing
  the entire FETCH with a memory error.
- Body and MIME-section cache misses trigger an authenticated upstream fetch,
  persist the complete message, and serve it from the now-populated cache.
  Concurrent requests for the same message are serialized.
- Tests: `client_can_list_select_search_and_fetch_cached_messages`,
  `fetch_serves_cached_headers_without_stored_content`,
  `fetch_synthesizes_headers_from_envelope_when_headers_are_missing`,
  `fetch_downloads_missing_body_on_demand_and_reuses_cache`,
  `offline_cache_miss_is_distinct_from_missing_message`, and
  `streamed_mime_part_ignores_buffering_limit`.
- Remaining: none.
- Commit: 7c81e5b; header fallback, lazy body retrieval, and MIME-part
  streaming added later.


### G55 — Implement UID operations ✅

Support required UID-based commands.

**Acceptance criteria:**
- UID identity remains stable within a UIDVALIDITY epoch.
- Message sequence number changes do not corrupt UID mappings.
- UID FETCH and UID SEARCH return correct results.

**Implementation evidence (2026-12-15, Milestone 7):**
- UID FETCH and UID SEARCH use stable UIDs; sequence numbers are recomputed from
  sorted UIDs and are never persisted.
- UIDVALIDITY is returned by SELECT/EXAMINE/STATUS and scopes message identity.
- Tests: `client_can_list_select_search_and_fetch_cached_messages`.
- Commit: 7c81e5b.


### G56 — Implement IDLE and unsolicited responses ✅

Notify connected clients about local mailbox changes.

**Acceptance criteria:**
- Background synchronization updates client-visible mailbox state.
- Connected clients receive appropriate notifications.
- Client sessions remain independent.

**Implementation evidence (2026-12-15, Milestone 7):**
- `IDLE` returns `+ idling`, polls the selected mailbox once per second, and
  emits `* n EXISTS` / `* n RECENT` when the local message count changes.
- `DONE` terminates IDLE with a tagged OK. Sessions remain independent.
- Test: `idle_reports_new_local_messages`; independent-session test:
  `multiple_clients_have_independent_sessions`.
- Limitation: notifications are poll-based rather than pushed directly from the
  synchronization engine.
- Commit: 7c81e5b.


### G57 — Implement IMAP capability management ✅

Advertise only supported local IMAP capabilities.

**Acceptance criteria:**
- Unsupported upstream extensions are not blindly exposed.
- Local server behaviour matches advertised capabilities.

**Implementation evidence (2026-12-15, Milestone 7):**
- The greeting and CAPABILITY response advertise only `IMAP4rev1 IDLE`.
- Unsupported FETCH/STATUS/SEARCH items and unknown commands return
  `BAD [UNSUPPORTED]`; upstream extensions are not exposed.
- `CREATE` creates a local-only mailbox visible to clients. It is persisted in
  the mailbox attributes and excluded from upstream synchronization. Unprefixed
  names are accepted when the session can access exactly one account, allowing
  clients such as Claws Mail to create `Queue`, `Sent`, `Drafts`, and `Trash`.
- `DELETE`, `RENAME`, and `APPEND` return `NO [CANNOT]` rather than `BAD`,
  because clients such as Claws Mail treat `BAD` as a protocol failure and close
  the connection. `SUBSCRIBE` and `UNSUBSCRIBE` are accepted as no-ops.
- Tests: `client_can_list_select_search_and_fetch_cached_messages`,
  `client_can_create_local_mailbox`,
  `unsupported_mailbox_mutations_return_no_not_bad`, and
  `local_only_mailboxes_are_not_synchronized`.
- Commit: 7c81e5b; local-only CREATE added later.


---

# 9. Offline operation

### G58 — Implement offline mailbox browsing ✅

Allow clients to list and select locally synchronized mailboxes without upstream connectivity.

**Acceptance criteria:**
- Local listener remains available.
- Mailbox metadata remains accessible.
- Previously synchronized messages remain discoverable.

**Implementation evidence (2026-12-15, Milestone 8):**
- The local listener serves LIST, SELECT, EXAMINE, and STATUS exclusively from
  the metadata database; it never opens an upstream connection for these
  operations.
- `server::tests::client_can_list_select_search_and_fetch_cached_messages` and
  `offline_cache_miss_is_distinct_from_missing_message` exercise browsing with
  a configured but unreachable upstream host.
- Commit: 25d85e5.

### G59 — Implement offline header retrieval ✅

Serve locally stored message headers.

**Acceptance criteria:**
- Cached headers are accessible without upstream.
- Message metadata remains consistent.

**Implementation evidence (2026-12-15, Milestone 8):**
- `BODY[HEADER]`, `RFC822.HEADER`, and `BODY.PEEK[HEADER]` read stored header
  blocks through `MessageStore::read_section`.
- `BODY[HEADER.FIELDS (...)]` and `BODY[HEADER.FIELDS.NOT (...)]` filter stored
  headers case-insensitively, preserve folded continuation lines, and terminate
  the result with a blank line.
- Metadata-only messages still return their stored headers; the test fetches
  `BODY[HEADER]` for a cached message and verifies the exact subject.
- Test: `server::tests::offline_large_and_mime_sections_are_served` also fetches
  positive and negative header-field selections.
- Commit: 25d85e5.

### G60 — Implement offline full-message retrieval ✅

Serve complete cached messages without upstream connectivity.

**Acceptance criteria:**
- Previously downloaded messages can be read.
- Large messages are handled safely.
- MIME sections are served correctly.

**Implementation evidence (2026-12-15, Milestone 8):**
- `BODY[]`, `RFC822`, `BODY[TEXT]`, and `RFC822.TEXT` stream stored bytes as
  IMAP literals without text conversion.
- `offline_large_and_mime_sections_are_served` serves a 100 KB message and a
  multipart `BODY[1]` section.
- Commit: 25d85e5.

### G61 — Implement offline cache-miss handling ✅

Handle requests for content that is not locally available.

**Acceptance criteria:**
- Uncached content is distinguished from nonexistent messages.
- Appropriate IMAP errors are returned.
- No fabricated message data is returned.

**Implementation evidence (2026-12-15, Milestone 8):**
- `offline_cache_miss_is_distinct_from_missing_message` selects a mailbox that
  contains a metadata-only message, fetches its UID and flags, and receives
  `BODY[] NIL` and `RFC822 NIL`.
- A UID that does not exist returns no FETCH record; the command still ends
  with OK. The server never fabricates content for an uncached message.
- Commit: 25d85e5.

### G62 — Implement degraded connectivity behaviour ✅

Ensure local operations do not unnecessarily wait for slow upstream responses.

**Acceptance criteria:**
- Cache hits do not require upstream round trips.
- Upstream operations have configurable timeouts.
- Failed synchronization does not terminate the local service.

**Implementation evidence (2026-12-15, Milestone 8):**
- Cache hits are served entirely from local storage; no upstream round trip is
  performed by LIST, SELECT, STATUS, SEARCH, or cached FETCH.
- Upstream connection timeout and retry policy are implemented in
  `src/upstream/retry.rs` and `src/upstream/connection.rs`.
- The local listener is independent of synchronization tasks, so a failed
  upstream connection cannot terminate it. Failure isolation is covered by
  `account_failures_are_isolated`.
- Commit: 25d85e5.

### G63 — Implement automatic online recovery ✅

Resume synchronization after connectivity returns.

**Acceptance criteria:**
- Pending synchronization work resumes.
- Existing cache contents remain valid.
- Failed operations are retried safely.

**Implementation evidence (2026-12-15, Milestone 8):**
- `src/sync/runtime.rs::run_scheduler` runs the long-lived job loop: it queues
  due periodic jobs, executes queued work, completes each job even when it
  fails, and retries on the next polling interval. The loop owns no client
  connection and does not stop the local listener.
- `src/main.rs::start_sync_scheduler` registers every account whose credential
  environment variable is present, builds the TLS trust store, and runs
  `sync_configured_accounts` for the account selected by each job. With no
  credentials the binary logs cache-only mode and keeps serving cached mail.
- Existing retry/backoff and checkpoint persistence remain in
  `src/upstream/retry.rs` and `Database::load_mailbox_checkpoint`; the
  scheduler re-runs the checkpointed synchronization instead of discarding
  cache state.
- Test: `sync::runtime::tests::failed_account_is_retried_on_the_next_poll`
  fails the first attempt, waits for the next poll, and observes a successful
  retry.
- Smoke run: `target/debug/imapcacheproxy` with no upstream credential logged
  `synchronization disabled ...` followed by
  `no upstream credentials configured; running in cache-only mode`, then
  served the local listener.
- Commit: 25d85e5.

### G64 — Verify offline read workflow with real clients ✅

Test offline access through Gnus, Mutt, and at least one additional IMAP client.

**Acceptance criteria:**
- Clients can reconnect to the local server.
- Mailbox browsing works.
- Cached messages can be read.
- Cache misses behave predictably.

**Implementation evidence (2026-12-15, Milestone 8):**
- `tests/real_clients.rs` starts the server on a loopback socket with seeded
  metadata and stored content, then runs three independent external clients
  against `work/INBOX`:
  - Mutt 2.2.13 opens `imap://127.0.0.1:<port>/work/INBOX`, issues LOGIN,
    CAPABILITY, LIST, SELECT, `FETCH BODY.PEEK[HEADER.FIELDS ...]`, and
    `UID FETCH BODY.PEEK[]`; the rendered output contains the test subject.
  - Alpine 2.26 opens the same account-scoped mailbox from `inbox-path`, issues
    SEARCH and FETCH, and renders the test subject.
  - GNU Emacs 30.1 Gnus (`nnimap`) opens the server, requests the group, fetches
    headers and the full article, and prints the stored message.
- The test is ignored by default because it needs those external binaries:
  `cargo test --test real_clients -- --ignored --nocapture` completed with
  `1 passed` in 15.30s.
- Cache-miss behaviour remains covered by
  `server::tests::offline_cache_miss_is_distinct_from_missing_message`.
- The test harness overrides `nsm-query` only inside its temporary Gnus process
  so Gnus accepts the loopback plaintext test server; production TLS
  verification is unchanged.
- Commit: 25d85e5.

---

# 10. Search and indexing

### G65 — Select local search implementation ✅

Selected SQLite FTS5 with the `trigram` tokenizer. FTS5 is already available in
the bundled SQLite used by SeaORM, persists in the metadata database, supports
incremental `UPDATE`/`DELETE`, and the trigram tokenizer preserves IMAP's
substring-search semantics while allowing indexed `LIKE '%text%'` lookups.

**Implementation evidence (2026-12-15, Milestone 9):**
- Migration `src/database/migrations/m20261215_000004_create_search_index.rs`
  creates `message_search` as an FTS5 virtual table.
- `src/database/search.rs` owns index updates, search, completeness, and
  rebuild logic.
- No new crate dependency was added.
- Commit: 8e14712.

### G66 — Implement metadata indexing ✅

**Implementation evidence:**
- `Database::index_message_metadata` indexes Subject, From, To, Cc,
  Message-ID, and raw headers into `message_search` rows keyed by the
  authoritative `messages.id`.
- Mailbox identity, UID, internal date, flags, and size remain on the joined
  `messages` row and are applied by `Database::search_messages`, so flag or
  date changes never require rebuilding the text index.
- `upsert_message_metadata` refreshes the index row without discarding an
  already-indexed body.
- Commit: 8e14712.

### G67 — Implement body text indexing ✅

**Implementation evidence:**
- `ContentStateWriter::mark_content_available` now receives the published
  content and calls `Database::index_message_body`, which indexes the body
  after the header/body separator.
- `mark_content_evicted` and storage-recovery downgrades call
  `clear_message_body`, so evicted or missing content cannot produce stale
  body matches.
- `delete_message_by_uid` removes the FTS row.
- `Database::rebuild_search_index` reconstructs body text from stored content.
- Tests: `database::search_tests::metadata_and_body_searches_use_the_index`,
  `missing_body_and_headers_are_reported_as_incomplete`, and
  `deleted_messages_leave_the_index_and_rebuild_recovers_it`.
- Commit: 8e14712.

### G68 — Implement IMAP search integration ✅

**Implementation evidence:**
- `LocalBackend::search_messages` delegates to the database index.
- The IMAP session maps returned UIDs to sequence numbers from the selected
  snapshot and emits `* OK [INCOMPLETE]` when missing headers or body text
  could change the result.
- `SearchResult` now carries a `complete` flag.
- Tests: `server::tests::client_can_list_select_search_and_fetch_cached_messages`
  covers `SEARCH BODY` and `SEARCH HEADER`; the database search tests cover
  metadata, body, eviction, deletion, and completeness.
- Commit: 8e14712.

### G69 — Implement index recovery ✅

**Implementation evidence:**
- `Database::rebuild_search_index` drops and recreates the FTS table, then
  rebuilds metadata for every message and body text for complete stored
  content.
- `Database::ensure_search_index` compares row counts at startup and rebuilds
  when the index is missing or out of sync; `main.rs` calls it after storage
  recovery.
- `database::search_tests::deleted_messages_leave_the_index_and_rebuild_recovers_it`
  drops the table and verifies recovery.
- `database::search_tests::search_index_does_not_change_message_metadata`
  verifies that rebuilding does not alter authoritative message rows.
- Commit: 8e14712.

---

# 11. Offline modifications

These goals follow the initial offline-read milestone. The architecture must accommodate them from the beginning, but they are not required before reliable offline reading.

### G70 — Implement persistent operation queue ✅

**Implementation evidence (2026-12-15, Milestone 11):**
- The existing `pending_operations` table now stores `set_flags`, `expunge`,
  `copy`, and `move` operations alongside `download_body`.
- `Database::enqueue_mailbox_operation` assigns the database row ID as the
  unique operation identity and stores type, target mailbox/message, JSON
  parameters, status, retry count, and last error.
- `Database::pending_mailbox_operations` returns pending, retry, and
  in-progress modifications; `set_mailbox_operation_status` implements
  completed, retry, conflict, and failed states.
- Tests: `database::operations_tests::queued_operation_survives_database_reopen`
  and `conflict_and_retry_states_are_persistent`.

### G71 — Implement offline flag modifications ✅

**Implementation evidence:**
- IMAP `STORE`, `UID STORE`, and silent variants update local flags immediately
  through `LocalBackend::update_flags`.
- Each change queues a `set_flags` operation containing the UID, mode, new
  flags, and the base flags observed before the edit.
- `sync_account` replays queued operations before pulling upstream state and
  skips upstream flag updates for UIDs with pending local changes.
- Test: `server::tests::client_can_modify_flags_copy_move_and_expunge` verifies
  STORE and subsequent UID FETCH.

### G72 — Implement offline delete and move operations ✅

**Implementation evidence:**
- `EXPUNGE`, `UID EXPUNGE`, `COPY`, `UID COPY`, `MOVE`, and `UID MOVE` are
  implemented by the front-facing server.
- Deletion removes local metadata and stored content and queues an `expunge`
  operation. Copy and move create destination metadata (and copy stored content
  when available) using provisional local UIDs, then queue `copy` or `move`.
- Move removes the source row and content after the destination copy succeeds.
- Test: `server::tests::client_can_modify_flags_copy_move_and_expunge` covers
  flagging, copy to `work/Archive`, expunge, and move.
- Limitation: provisional destination UIDs can be replaced by server-assigned
  UIDs during the next upstream synchronization.

### G73 — Implement operation replay and retry ✅

**Implementation evidence:**
- `src/sync/operations.rs` replays operations in creation order before each
  account synchronization.
- Flag, copy, expunge, and move operations are applied through
  `OperationApplier`; the concrete adapter uses `ImapUpstream` `UID STORE`,
  `UID COPY`, and `UID EXPUNGE`.
- Successful operations become `completed`. Network and protocol failures
  become `retry` with an incremented retry count. Configuration, validation,
  and unsupported-operation failures become `failed`.
- Tests: `sync::operations::tests::flag_operation_is_replayed_and_completed`,
  `move_replays_copy_store_and_expunge`, and
  `transient_failure_is_retried_and_remains_queued`.

### G74 — Implement conflict detection and resolution ✅

**Implementation evidence (2026-12-15, Milestone 10):**
- Before replaying a flag change, the engine fetches the current upstream flags
  and compares them with the stored base flags, ignoring the transient
  `\Recent` flag.
- A flag mismatch, a missing upstream message, or an upstream command rejection
  marks the operation `conflict` with a persistent error message and does not
  retry it indefinitely.
- `ImapOperationApplier` maps upstream protocol rejections to
  `Error::Conflict`; transient network, TLS, authentication, storage, and
  database failures remain `retry`.
- Copy, move, expunge, and flag operations therefore distinguish a permanent
  conflict from a transient outage.
- Resolution rule: a conflict is reported and left for operator inspection; the
  next successful synchronization treats upstream state as authoritative. No
  automatic overwrite occurs.
- Tests:
  `sync::operations::tests::changed_upstream_flags_become_a_persistent_conflict`,
  `sync::operations::tests::upstream_rejection_becomes_a_persistent_conflict`,
  `sync::operations::tests::missing_upstream_message_becomes_a_conflict`,
  `sync::operations::tests::protocol_rejections_are_mapped_to_conflicts`, and
  `sync::operations::tests::transient_failure_is_retried_and_remains_queued`.
- APPEND is outside this goal and remains future work.
- Commit: `56545e8`; merged in `138ec60`.

---

# 12. Reliability and recovery

### G75 — Implement graceful shutdown ✅

**Implementation evidence (2026-12-15, Milestone 12):**
- `ServerHandle` now owns a shutdown watch channel. `shutdown` stops accepting
  clients, aborts active session tasks, and waits for the listener task.
  `wait_for_shutdown` also handles Ctrl-C.
- `main` requests scheduler shutdown, closes the database, and logs completion
  after the listener stops.
- SQLite WAL and normal connection closure keep committed state consistent.
  Queued operations and body downloads remain persisted; startup resumes them.
- Test: `server::tests::shutdown_stops_listener_and_releases_address`.

### G76 — Implement startup recovery ✅

**Implementation evidence:**
- Startup opens and migrates the database, runs `health_check`, reconciles
  stored content with metadata through `recover_storage`, rebuilds the search
  index when needed, and applies retention eviction.
- Synchronization checkpoints persist in `sync_state`; the scheduler registers
  accounts at startup and resumes from the stored cursor.
- The local listener starts without waiting for a complete upstream sync.
- Tests: storage recovery tests, `database::tests::migrated_database_survives_reopen`,
  and `upstream::sync::tests::checkpoint_survives_restart_and_resumes_sync`.

### G77 — Implement concurrent client handling ✅

**Implementation evidence:**
- The listener spawns one task per connection and tracks them in a `JoinSet`.
- Each session owns its selected mailbox snapshot; shared database access uses
  the SQLite connection pool with WAL and foreign keys enabled.
- Local mailbox mutations update metadata in the database, and background
  synchronization uses the same database boundary.
- Test: `server::tests::multiple_clients_have_independent_sessions`.

### G78 — Implement memory and large-message management ✅

Keep FETCH memory bounded while supporting large messages.

**Requirements:**
- Stream full-message, header, and body sections from storage in chunks.
- Apply partial FETCH offsets and lengths while streaming.
- Bound sections that must be buffered, including MIME-part extraction and
  filtered headers, with an explicit size limit.
- Limit concurrent FETCH commands with an explicit concurrency limit.
- Return a tagged `NO [LIMIT]` response instead of risking unbounded memory.

**Implementation:**
- `src/storage/mod.rs` defines `SectionStream` and `MessageStore::open_section`.
  `FilesystemMessageStore` streams full, header, and body sections and reports
  their exact lengths.
- `src/service.rs` exposes `MailboxService::open_section` without leaking the
  storage handle to the server.
- `src/server/session.rs` writes each FETCH item directly to the client. Full,
  header, and body sections stream in 64 KiB chunks. Partial FETCH skips and
  limits the stream without collecting the message.
- `max_fetch_bytes` bounds buffered MIME-part and filtered-header sections.
  Oversized buffered sections close the FETCH response and return
  `NO [LIMIT]`.
- `max_concurrent_fetches` is enforced by a Tokio semaphore shared across
  client sessions.
- `src/config/settings.rs` defines defaults of 64 MiB and 8 concurrent FETCH
  commands. `src/main.rs` exposes `--max-fetch-bytes` and
  `--max-concurrent-fetches`.
- MIME parts are still parsed with `mailparse`, which requires complete bytes.
  That path is bounded by `max_fetch_bytes` rather than streamed.

**Validation:**
- `cargo fmt --check` passed.
- `cargo check` passed.
- `cargo clippy --all-targets --all-features -- -D warnings` passed.
- `cargo test` passed: 195 library tests, 4 IMAP codec smoke tests, and 1
  ignored real-client test.
- New tests: `storage::filesystem::tests::open_section_streams_full_headers_and_body`,
  `config::settings::tests::fetch_limits_have_explicit_defaults`,
  `config::settings::tests::zero_fetch_limits_are_rejected`, and
  `server::tests::oversized_buffered_mime_part_returns_limit`.

**Commit:** `9088a88`.

**Status:** Achieved.

### G79 — Implement health and synchronization status reporting ✅

**Implementation evidence:**
- `Database::health_report` reports per-account status, last successful and
  attempted synchronization, last error, mailbox, known-message, cached-message,
  pending-download, and pending-operation counts, plus aggregate totals.
- `imapcacheproxy --health --database-path <db> --storage-path <messages>`
  prints the report as JSON together with storage usage and missing/orphaned
  file counts.
- Tests: `database::health::tests::report_counts_accounts_messages_downloads_and_operations`
  and `max_option_handles_missing_values`; the CLI was smoke-tested against a
  new database.

### G80 — Implement backup and recovery strategy ✅

**Implementation evidence:**
- `README.md` documents stopping the service, backing up the database, message
  storage, and account configuration, restoring them, and running startup
  recovery.
- The documented `--health` check verifies missing and orphaned file counts
  after restore.
- Startup storage recovery clears inconsistent references and reports orphaned
  files.

---

# 13. Security

### G81 — Implement secure upstream TLS ✅

**Decision links:** D011, D012, D053.

**Implementation evidence (2026-12-15, Milestone 13):**
- `TlsConnectorFactory` builds rustls client configuration with safe protocol
  versions and root certificates from the operating-system store plus optional
  explicit CA roots.
- Certificate and hostname verification use rustls defaults; no dangerous
  verifier or certificate-acceptance switch exists.
- `SecurityMode` requires explicit `tls`, `starttls`, or `plaintext` selection;
  plaintext requires `allow_plaintext`.
- Tests: `upstream::tls::tests::rejects_missing_ca_file`,
  `rejects_empty_server_name`, and `accepts_dns_and_ip_names`.

### G82 — Protect credentials ✅

**Implementation evidence:**
- Configuration stores only an `auth_reference`; passwords are read from
  environment variables by `EnvironmentCredentialProvider` and wrapped in
  `SecretString`.
- Account logs contain names, hosts, ports, TLS mode, and status only. No log
  statement prints a password, token, or credential reference value.
- Upstream authentication uses the configured username and secret without
  writing either to the database.

### G83 — Protect local message storage ✅

**Implementation evidence:**
- On Unix, message storage root and temporary directories are restricted to
  `0700`; message files and temporary files are restricted to `0600`.
- SQLite database files are restricted to `0600` and their parent directory to
  `0700`.
- Temporary downloads are written inside the protected `tmp` directory,
  flushed, synced, and atomically renamed into place.
- Tests: `storage::filesystem::tests::storage_directories_and_files_are_private`
  and `database::tests::sqlite_database_file_is_private`.

### G84 — Restrict local listener exposure ✅

**Implementation evidence:**
- Default listener binds to `127.0.0.1:1143`. `Config::validate` and
  `ServerConfig::validate` reject non-loopback addresses unless
  `allow_external_listener` is set.
- The listener enforces local authentication with
  `EnvPasswordAuthenticator`; only accounts allowed for the configured local
  user are visible.
- Tests: `external_listener_is_rejected_by_default`,
  `external_listener_is_allowed_when_explicit`, `defaults_bind_loopback_on_imap_port`,
  `authentication_failure_and_read_only_select_are_reported`, and
  `non_loopback_listener_is_rejected_by_default`.

### G85 — Implement safe diagnostic logging ✅

**Implementation evidence:**
- Logging covers lifecycle, synchronization outcomes, listener errors, TLS
  trust warnings, and storage/search recovery.
- No code path logs passwords, authentication tokens, message bodies, or raw
  message content. Server disconnect logging records only the peer address and
  protocol error.
- Errors retain component and operation context for diagnosis.

---

# 14. Testing and validation

### G86 — Establish automated test infrastructure ✅

Create unit, integration, and system test infrastructure.

**Implementation:**
- Unit tests remain embedded in their modules and run under `cargo test`.
- `tests/support/mod.rs` provides a reusable temporary database, account,
  mailbox, cached message, local server, and protocol client fixture.
- `tests/imap_integration.rs` verifies the fixture through a real local TCP
  connection with LOGIN, LIST, SELECT, and FETCH.
- `src/upstream/test_server.rs` is available to crate tests as a fake upstream
  server for synchronization, degraded-connectivity, and acceptance tests.
- `tests/real_clients.rs` remains the opt-in real-client compatibility test.
- `tests/imap_codec_smoke.rs` covers protocol codec round-trips.

**Validation:**
- `cargo fmt --check`, `cargo check`, and
  `cargo clippy --all-targets --all-features -- -D warnings` passed.
- `cargo test` passed: 195 library tests, 1 integration test, 4 codec tests,
  and 1 ignored real-client test.

**Status:** Achieved.

### G87 — Implement mailbox and identity unit tests ✅

Test:
- Mailbox identity.
- UID mapping.
- UIDVALIDITY changes.
- Message state transitions.
- Sequence number calculation.

**Implementation:**
- Existing model tests cover message identity scoping, validation, content
  availability predicates, flag defaults/keywords, and sync-state defaults.
- `server::session::tests::sequence_numbers_map_to_uid_order` verifies that
  sequence numbers resolve against UID-sorted messages.
- `server::session::tests::uid_mode_uses_uid_values_not_positions` verifies UID
  sets are interpreted as UID values, including ranges and `*`.
- `server::session::tests::sequence_sets_reject_zero_and_unknown_values`
  verifies invalid sequence numbers and nonexistent UIDs.
- `database::tests::uidvalidity_change_removes_previous_generation` verifies
  that a UIDVALIDITY change deletes messages and cursors from the previous
  generation.
- UID FETCH now filters parsed UID sets to existing messages instead of
  carrying nonexistent UID values through the request.

**Validation:**
- `cargo fmt --check`, `cargo check`, and
  `cargo clippy --all-targets --all-features -- -D warnings` passed.
- `cargo test` passed: 199 library tests, 1 integration test, 4 codec tests,
  and 1 ignored real-client test.

**Status:** Achieved.

### G88 — Implement storage and database tests ✅

Test:
- Persistence.
- Transactions.
- Migrations.
- Interrupted writes.
- Recovery.
- Large messages.

**Implementation:**
- Persistence: `database::tests::migrated_database_survives_reopen`,
  `database::schema_tests::core_records_survive_reopen`,
  `database::operations_tests::queued_operation_survives_database_reopen`, and
  `storage::filesystem::tests::stored_message_survives_store_reopen`.
- Transactions: `database::tests::rolled_back_transaction_leaves_no_rows`
  verifies an uncommitted insert is discarded.
- Migrations: `database::tests::migrations_are_idempotent`,
  `database::schema_tests::legacy_app_metadata_timestamps_are_migrated`, and
  `database::tests::sqlite_database_opens_and_migrates`.
- Interrupted writes:
  `storage::filesystem::tests::failed_store_removes_temporary_file_and_leaves_no_partial_message`
  verifies a failed rename leaves no published message and removes the
  temporary file. `storage::recovery::tests::recover_clears_missing_files_and_reports_orphans`
  verifies stale temporary files are removed at startup.
- Recovery: the `storage::recovery` tests cover missing files, orphaned files,
  complete content without a reference, and a reference whose file exists.
- Large messages:
  `storage::publish::tests::large_published_message_survives_database_and_store_reopen`
  publishes a 5 MiB message and reopens both the database and store.
  `storage::filesystem::tests::open_streams_large_message_in_chunks` streams a
  1 MiB message in chunks.

**Validation:**
- `cargo fmt --check`, `cargo check`, and
  `cargo clippy --all-targets --all-features -- -D warnings` passed.
- `cargo test` passed: 202 library tests, 1 integration test, 4 codec tests,
  and 1 ignored real-client test.

**Status:** Achieved.

### G89 — Implement upstream synchronization tests ✅

Test:
- Initial synchronization.
- Incremental synchronization.
- QRESYNC capability detection. Full QRESYNC/VANISHED synchronization is
  tracked separately by G102.
- Fallback synchronization.
- Reconnection.
- Remote deletions.
- Duplicate prevention.

**Implementation:**
- Initial synchronization:
  `upstream::sync::tests::synchronizes_accounts_independently_and_schedules_bodies`
  and `connects_and_synchronizes_configured_accounts_concurrently`.
- Incremental synchronization:
  `incremental_sync_adds_only_new_messages` and
  `incremental_sync_updates_flags_and_removes_deleted_messages`.
- QRESYNC capability detection:
  `upstream::client::tests::maps_advertised_capabilities` and
  `unsupported_capabilities_default_to_false`. Full QRESYNC/VANISHED was later
  implemented by G102.
- Fallback synchronization:
  `fallback_sync_without_condstore_reconciles_flags`.
- Reconnection: `checkpoint_survives_restart_and_resumes_sync`,
  `deletion_after_restart_is_reconciled`,
  `transient_fetch_failure_recovers_on_reconnect`, and
  `idle_connection_failure_is_reported`.
- Remote deletions: `incremental_sync_updates_flags_and_removes_deleted_messages`
  and `deletion_after_restart_is_reconciled`.
- Duplicate prevention:
  `repeated_sync_does_not_duplicate_messages` synchronizes the same server twice
  and verifies the UID set remains `[101, 102]` with two messages.
- Real-server compatibility: untagged `FETCH` updates without `UID` are ignored
  instead of aborting synchronization. Dovecot may interleave these with
  `UID FETCH` responses. Covered by
  `upstream::client::tests::ignores_unsolicited_fetch_without_uid`.

**Validation:**
- `cargo fmt --check`, `cargo check`, and
  `cargo clippy --all-targets --all-features -- -D warnings` passed.
- `cargo test` passed: 209 library tests, 3 integration tests, 4 codec tests,
  and 1 ignored real-client test.

**Status:** Achieved. QRESYNC/VANISHED is implemented by G102.

### G90 — Implement IMAP integration tests ✅

Test the integrated server using real clients and protocol test cases.

**Implementation:**
- `tests/support/mod.rs` now supports multiple mailboxes and messages with
  configurable flags, so integration tests exercise real persisted state.
- `tests/imap_integration.rs::local_server_serves_cached_mail_over_imap`
  covers greeting, LOGIN, LIST, SELECT, and a header FETCH over TCP.
- `tests/imap_integration.rs::protocol_flow_covers_status_search_fetch_and_flags`
  covers STATUS, multi-message SEARCH and UID SEARCH, FETCH metadata,
  `BODY.PEEK[HEADER.FIELDS]`, partial `BODY[]<0.10>`, UID STORE, and the
  resulting UNSEEN change.
- `tests/imap_integration.rs::authentication_failure_and_missing_mailbox_are_reported`
  covers authentication failure, recovery after a failed LOGIN, EXAMINE
  read-only mode, and a nonexistent mailbox.
- `tests/real_clients.rs` remains the opt-in Mutt, Alpine, and GNU Emacs Gnus
  compatibility test.

**Validation:**
- `cargo fmt --check`, `cargo check`, and
  `cargo clippy --all-targets --all-features -- -D warnings` passed.
- `cargo test` passed: 202 library tests, 3 integration tests, 4 codec tests,
  and 1 ignored real-client test.

**Status:** Achieved. Real-client execution remains opt-in because the external
clients are not installed in the default test environment.

### G91 — Implement offline and degraded connectivity tests ✅

Test:
- Upstream unavailable.
- Slow upstream.
- Intermittent connectivity.
- Cached message access.
- Missing content.
- Automatic recovery.

**Implementation:**
- Upstream unavailable:
  `upstream::connection::tests::unavailable_upstream_is_reported` connects to a
  closed local port and asserts a network error.
- Slow upstream:
  `upstream::connection::tests::connection_timeout_is_reported` accepts TCP but
  never completes TLS, and asserts the configured timeout is reported.
- Intermittent connectivity:
  `upstream::fetch::tests::offline_cache_miss_returns_unavailable` closes the
  upstream during a body FETCH. `upstream::sync::tests::idle_connection_failure_is_reported`
  covers an IDLE connection closing.
- Cached message access:
  `upstream::fetch::tests::cached_content_is_served_without_upstream_access`
  drops the upstream after caching and verifies the content is served from
  cache with no additional body fetch.
- Missing content: `offline_cache_miss_returns_unavailable` verifies an
  uncached message is reported as unavailable rather than nonexistent.
- Automatic recovery:
  `upstream::fetch::tests::transient_fetch_failure_recovers_on_reconnect`
  fails a body fetch, reconnects to a healthy upstream, and completes the
  download.

**Validation:**
- `cargo fmt --check`, `cargo check`, and
  `cargo clippy --all-targets --all-features -- -D warnings` passed.
- `cargo test` passed: 205 library tests, 3 integration tests, 4 codec tests,
  and 1 ignored real-client test.

**Status:** Achieved.

### G92 — Establish end-to-end acceptance tests ✅

Verify the complete workflow:

1. Configure two upstream accounts.
2. Start the application.
3. Synchronize mailboxes for both accounts.
4. Download headers.
5. Download recent messages.
6. Connect an IMAP client locally.
7. Browse mail.
8. Read cached messages.
9. Disconnect upstream.
10. Continue reading cached messages.
11. Restore upstream connectivity.
12. Verify synchronization resumes.
13. Verify both accounts remain independent and one account's failure does not stop the other.

**Acceptance criteria:**
- The complete workflow is reproducible.
- Results are documented.
- Critical operations have automated coverage.
- Two accounts remain independent throughout the workflow.

**Implementation:**
- `upstream::sync::tests::acceptance_two_accounts_sync_and_serve_through_local_imap`
  runs the workflow against two fake upstream servers and a real local IMAP
  listener:
  1. Persists two accounts through `Database::sync_accounts`.
  2. Connects and synchronizes both accounts.
  3. Downloads queued recent bodies with `process_pending_body_downloads`.
  4. Stops both upstream connections and servers.
  5. Starts the local server and authenticates one local user for both accounts.
  6. Lists `work/INBOX` and `personal/INBOX` from one session.
  7. Selects each mailbox from two concurrent clients.
  8. Fetches headers concurrently from both accounts.
  9. Fetches full cached bodies from both accounts after upstream shutdown.
- `upstream::sync::tests::one_account_failure_does_not_stop_other_accounts`
  synchronizes one reachable and one unreachable account through
  `sync_configured_accounts` and verifies the reachable account still completes.
- `upstream::sync::tests::checkpoint_survives_restart_and_resumes_sync` and
  `incremental_sync_adds_only_new_messages` cover upstream restoration and
  resumed incremental synchronization.

**Results:** The acceptance test passes with two independent account prefixes
served simultaneously from one local IMAP server.

**Validation:**
- `cargo fmt --check`, `cargo check`, and
  `cargo clippy --all-targets --all-features -- -D warnings` passed.
- `cargo test` passed: 207 library tests, 3 integration tests, 4 codec tests,
  and 1 ignored real-client test.

**Status:** Achieved.

---

# 15. Future extensions and client compatibility

### G93 — Implement SMTP submission and persistent Outbox ✅

**Decision links:** D020, D034, D063.

**Status:** Achieved (2026-12-16, Milestone 11). The operator promoted the
previously deferred milestone.

**Requirements:**
- Local message submission.
- Persistent Outbox.
- Offline message composition.
- Background SMTP submission.
- Retry handling.
- Submission status.

**Implementation details:**
- `src/config/settings.rs` and `src/config/accounts_file.rs` — optional
  `[accounts.smtp]` settings: host, port, security (`tls`, `starttls`, or
  explicit `plaintext`), username, optional credential reference, envelope
  sender, TLS server name, maximum attempts, and retry backoff. Plaintext
  requires `allow_plaintext = true`.
- `src/database/migrations/m20261216_000007_create_outbox.rs` and
  `src/database/outbox.rs` — persistent `outbox` table and operations:
  enqueue once per message, select due work, claim, mark submitted, retry with
  backoff, mark permanently failed, list status, and requeue entries left in
  `submitting` by an interrupted process.
- `src/service.rs` — `APPEND` to a local-only mailbox named `Outbox` extracts
  `From`, `To`, `Cc`, and `Bcc`, rejects messages without recipients, stores the
  message and content, then queues one Outbox row. Offline composition uses the
  existing local `APPEND` path.
- `src/smtp/client.rs` — minimal SMTP submission client with implicit TLS,
  STARTTLS, certificate and hostname verification through the shared TLS
  factory, `AUTH PLAIN`/`AUTH LOGIN`, envelope validation, CRLF normalization,
  and dot-stuffing.
- `src/smtp/worker.rs` — one-pass and periodic submission, account-scoped
  workers, exponential backoff capped at one hour, permanent failure after the
  configured attempt limit, and graceful shutdown.
- `src/main.rs` — creates `account/Outbox` for every account with SMTP settings,
  starts the worker when at least one account is configured, logs submission
  counts, and includes Outbox status counts in `--health`.

**Semantics and limitations:**
- The Outbox is account-scoped and local-only; synchronization skips it.
- A submitted message remains in the Outbox mailbox with status `submitted`; it
  is not moved to a Sent mailbox automatically.
- SMTP authentication supports PLAIN and LOGIN. Servers requiring other
  mechanisms are reported as unsupported.
- Delivery status reports (DSN) and a policy editing UI are not implemented.

**Tests:**
- `config::accounts_file::tests::loads_smtp_submission_settings`
- `service::tests::appending_to_outbox_queues_a_submission`
- `service::tests::outbox_rejects_messages_without_recipients`
- `smtp::client::tests::submits_plaintext_message_with_auth`
- `smtp::worker::tests::submits_due_outbox_message`
- `smtp::worker::tests::startup_requeues_interrupted_submissions`
- `smtp::worker::tests::retries_transient_smtp_failure`
- `smtp::worker::tests::backoff_grows_and_caps`

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
pass.

### G94 — Implement advanced mailbox policies ✅

**Status:** Achieved (2026-12-16).

**Requirements:**
- Per-mailbox download policies.
- Per-mailbox retention.
- Policy inheritance and overrides.
- Policy validation and reporting.

Multiple upstream accounts are required by G97. This goal covers additional
per-mailbox policy controls beyond the initial account-level settings.

**Acceptance criteria:**
- A mailbox policy override can be configured per account and mailbox.
- Policy is validated at startup.
- Unspecified fields inherit from account and global defaults.
- Effective policy controls proactive download, on-demand download, and
  age-based retention.
- Effective policy is reported through startup logs and `--health`.
- The full validation suite passes.

**Implementation details:**
- `src/config/policy.rs` — `PolicyRegistry` and `EffectiveMailboxPolicy`.
  Resolves global, account, and mailbox layers. Normalizes `INBOX`
  case-insensitively and matches all other mailbox names exactly.
- `src/config/settings.rs` — `AccountRetentionConfig`,
  `MailboxPolicyConfig`, and validation for empty or duplicate mailbox policy
  names.
- `src/config/accounts_file.rs` — TOML `[accounts.retention]` and
  `[[accounts.mailboxes]]` parsing; `download_on_demand` is optional at the
  account layer and defaults to `true`.
- `src/service.rs` — `MailboxService` owns the registry; on-demand retrieval is
  skipped when the effective policy disables it.
- `src/upstream/sync.rs` — proactive body download uses the effective mailbox
  policy instead of a single account-wide window.
- `src/storage/eviction.rs` and `src/database/eviction.rs` — eviction candidates
  carry account and mailbox identity; `evict_content_with_policies` applies
  effective age retention per mailbox. The global storage limit remains global.
- `src/main.rs` — builds the registry after account persistence, logs effective
  policy, uses policy-aware eviction, and includes effective account and
  mailbox policy in `--health` when `--accounts-file` is provided.

**Semantics:**
- `download_recent_days = 0` means all messages.
- `content_retention_days = 0` disables age-based retention for that scope.
- A mailbox field set to `null` or omitted inherits the account policy.
- Global storage limits may still evict content from a mailbox whose
  age-based retention is disabled.

**Tests added:**
- `config::policy::tests::mailbox_overrides_inherit_and_disable_retention`
- `config::policy::tests::zero_download_window_means_all_messages`
- `config::policy::tests::duplicate_mailbox_overrides_are_rejected`
- `config::accounts_file::tests::loads_mailbox_policies_and_retention`
- `config::settings::tests::duplicate_mailbox_policies_are_rejected`
- `config::settings::tests::zero_download_window_means_all_bodies`
- `service::tests::on_demand_disabled_does_not_fetch_uncached_content`
- `upstream::sync::tests::mailbox_policy_controls_proactive_body_downloads`
- `storage::eviction::tests::per_mailbox_retention_can_disable_eviction`

**Validation:**
- `cargo fmt --check` — passed.
- `cargo check` — passed.
- `cargo clippy --all-targets --all-features -- -D warnings` — passed.
- `cargo test` — 222 library tests passed; 4 codec tests passed; 16 integration
  tests passed; 1 real-client test ignored by design; 0 failures.
- Manual `--health` check with a persisted account reported account policy
  `30 days / on demand / 90-day retention` and mailbox `INBOX` override
  `7 days / no on-demand / retention disabled`.

**Commit:** `1791bf6` on `feature/G94-mailbox-policies`; merged as `9ad2e3a`.

### G99 — Add a custom IMAP synchronization-extension adapter ✅

**Status:** Achieved (2026-12-16).

Implement an adapter that exposes the M1-service contract through a dedicated
internal IMAP listener and a custom capability such as `X-IMAPCACHE-SYNC`.

This adapter is implemented on top of the G98 transport-neutral M1-service
contract. It requires an external synchronizer process that owns upstream
connections and scheduling and connects to the internal listener. The
external synchronizer is not part of M1-service.

**Requirements:**
- Capability negotiation and versioning.
- Separate authentication and authorization from client accounts.
- Remote-state and client-mutation operations remain distinct.
- Batch and streaming forms.
- Idempotency keys for mutations.
- Not enabled on the public client listener by default.
- Conformance tests against the M1-service contract.

**Acceptance criteria:**
- The internal listener is disabled by default and binds only to loopback.
- `CAPABILITY` advertises `X-IMAPCACHE-SYNC=1`.
- Authentication uses a dedicated sync token, not a client password.
- Requests use owned, versioned DTOs rather than database or storage handles.
- Remote-state operations never enqueue outbound client operations.
- Batch requests and streaming content are supported.
- Mutations accept an idempotency key and retries do not repeat side effects.
- Errors use the shared taxonomy.
- The full validation suite passes.

**Implementation details:**
- `src/internal/protocol.rs` — `SyncRequest`, `SyncRequestEnvelope`,
  `SyncResponse`, `SyncOutcome`, `SyncErrorKind`, and owned DTOs for accounts,
  mailboxes, messages, cursors, body downloads, and queued operations.
- `src/internal/imap_sync.rs` — dedicated listener, tagged command handling,
  literal framing, batch execution, token authentication, idempotency cache,
  and error mapping.
- `src/config/settings.rs` — `SyncToken` with redacted `Debug`, loopback and
  token validation, `sync_listen`, `sync_token`, and
  `sync_max_literal_bytes`.
- `src/main.rs` — starts the internal listener only when `--sync-listen` is
  configured and stops it with the client listener.
- `src/server/mod.rs` — exposes the project-owned command parser to the
  adapter without exposing database or storage handles.

**Protocol summary:**
- `CAPABILITY` returns `IMAP4rev1 X-IMAPCACHE-SYNC=1`.
- `AUTHENTICATE XSYNC <token>` authenticates the control plane.
- `XSYNC VERSION` returns protocol version 1.
- `XSYNC REQUEST <json>` executes one `SyncRequestEnvelope`.
- `XSYNC BATCH <json-array>` executes multiple envelopes and returns an outcome
  array.
- `XSYNC CONTENT-PUT <message-id> [request-id] {n}` streams content into the
  M1-service.
- `XSYNC CONTENT-GET <message-id>` streams cached content as an IMAP literal.
- The adapter never opens upstream connections and never accesses mailbox
  tables or message files directly.

**Security properties:**
- Disabled unless `--sync-listen` is set.
- Rejects non-loopback addresses.
- Requires a token distinct from client credentials.
- Uses constant-time token comparison.
- Never logs the token; `Debug` output is redacted.
- Sanitizes error text before writing tagged responses.

**Tests added:**
- `tests/sync_adapter.rs::adapter_requires_its_own_token_and_exposes_the_contract`
- `tests/sync_adapter.rs::adapter_drives_body_and_operation_queues`
- `config::settings::tests::sync_listener_requires_loopback_and_token`
- `config::settings::tests::sync_token_debug_is_redacted`

**Validation:**
- `cargo fmt --check` — passed.
- `cargo check` — passed.
- `cargo clippy --all-targets --all-features -- -D warnings` — passed.
- `cargo test` — 224 library tests, 4 codec tests, 16 integration tests, and 2
  sync-adapter tests passed; 1 real-client test ignored by design; 0 failures.
- Manual start with `--sync-listen 127.0.0.1:1144` verified `CAPABILITY`,
  token authentication, and an `accounts` request against the real binary.

**Commit:** `bb050c6` on `feature/G99-sync-extension`; merged as `290a5e0`.

### G100 — Add a dedicated internal RPC or Unix-socket adapter ✅

**Status:** Achieved (2026-12-16).

Implement a transport-neutral internal RPC or Unix-socket adapter for process or
language separation.

This adapter is implemented on top of the G98 transport-neutral M1-service
contract. It requires an external synchronizer process that owns upstream
connections and scheduling and connects to the RPC endpoint. The external
synchronizer is not part of M1-service.

**Requirements:**
- Owned request and response types.
- Version negotiation.
- Streaming content.
- Authentication and authorization context.
- Shared error taxonomy.
- Backpressure, timeouts, and cancellation.
- Conformance tests against the M1-service contract.

**Acceptance criteria:**
- The adapter uses a dedicated Unix-domain socket, not the client IMAP port.
- The socket is created with mode `0600`.
- A control-plane token is required and compared in constant time.
- The handshake negotiates protocol version 1.
- Requests and responses use the shared owned DTOs.
- Batch calls and streaming content frames are supported.
- Frame size limits and per-request timeouts are enforced.
- Shutdown aborts active connections and removes the socket file.
- The full validation suite passes.

**Implementation details:**
- `src/internal/rpc.rs` — Unix-domain listener, frame codec, handshake,
  request execution, content frames, timeouts, and socket lifecycle.
- `src/internal/contract.rs` — shared contract execution and idempotency cache
  used by both G99 and G100.
- `src/config/settings.rs` — `rpc_socket`, `rpc_token`, and
  `rpc_max_frame_bytes` with validation.
- `src/main.rs` — starts the RPC listener only when `--rpc-socket` is
  configured and stops it with the client listener.
- `tests/rpc_adapter.rs` — conformance tests for handshake, contract calls,
  batch, content, queues, errors, and socket permissions.

**Protocol summary:**
- First JSON frame: `{"version":1,"token":"..."}`.
- Response: `{"version":1,"capability":"X-IMAPCACHE-SYNC"}`.
- Calls: `request`, `batch`, `content-put`, `content-get`, and `ping`.
- Frame header: one-byte kind and four-byte big-endian length.
- Kind `0` is JSON; kind `1` is binary content.
- Responses use `SyncOutcome`, `SyncResponse`, and `SyncErrorKind`.
- Per-request timeout is 120 seconds; oversized frames are rejected.

**Security properties:**
- Unix-domain socket only; no TCP listener.
- Socket mode `0600`.
- Separate `IMAPCACHEPROXY_RPC_TOKEN`; never a client password.
- Constant-time token comparison.
- Token is redacted from debug output.
- Stale socket files are removed only when the path is a socket.
- A path that exists and is not a socket is rejected.

**Tests added:**
- `tests/rpc_adapter.rs::rpc_adapter_negotiates_and_exposes_the_contract`
- `tests/rpc_adapter.rs::rpc_adapter_drives_body_and_operation_queues`
- `config::settings::tests::rpc_socket_requires_token_and_frame_limit`

**Validation:**
- `cargo fmt --check` — passed.
- `cargo check` — passed.
- `cargo clippy --all-targets --all-features -- -D warnings` — passed.
- `cargo test` — 225 library tests, 4 codec tests, 16 integration tests, 2
  sync-adapter tests, and 2 RPC-adapter tests passed; 1 real-client test ignored
  by design; 0 failures.
- Manual start with `--rpc-socket` verified the handshake, `accounts` request,
  and `ping` against the real binary.

**Commit:** `e06d3d5` on `feature/G100-G101-internal-adapters`; merged as `af54b01`.

### G101 — Add a durable event-log or outbox adapter ✅

**Status:** Achieved (2026-12-16).

Implement a durable event-log or outbox adapter for decoupled synchronization.

This adapter is implemented on top of the G98 transport-neutral M1-service
contract. It requires an external synchronizer worker that consumes and
produces events and owns upstream connections and scheduling. The external
synchronizer is not part of M1-service.

**Requirements:**
- Per-mailbox ordering.
- At-least-once delivery.
- Duplicate suppression.
- Replay and checkpoint semantics.
- Remote-state events must not become client mutations.
- Conformance tests against the M1-service contract.

**Acceptance criteria:**
- Events are persisted in the metadata database with a stable id and a
  mailbox-local sequence.
- The sequence is assigned transactionally, so concurrent appends for one
  mailbox remain totally ordered.
- Reads do not advance a consumer checkpoint.
- Acknowledgement advances the checkpoint only in order.
- Duplicate acknowledgements are no-ops; out-of-order acknowledgements return
  `conflict`.
- A consumer can reset its checkpoint and replay the mailbox log.
- Remote-state events do not enqueue client operations.
- The full validation suite passes.

**Implementation details:**
- `src/database/migrations/m20261215_000005_create_sync_events.rs` — creates
  `sync_events` and `sync_event_checkpoints`.
- `src/database/entities/sync_event.rs` and
  `src/database/entities/sync_event_checkpoint.rs` — SeaORM models.
- `src/database/events.rs` — transactional append, checkpointed reads,
  in-order acknowledgement, duplicate suppression, and reset.
- `src/service.rs` — M1-service methods for append, read, ack, and reset.
- `src/internal/protocol.rs` — `SyncEvent`, `events-read`, `event-ack`,
  `event-checkpoint-reset`, and `event-append`.
- `src/internal/contract.rs` — shared handlers used by G99 and G100.
- `tests/sync_adapter.rs` and `tests/rpc_adapter.rs` — adapter conformance
  tests, including concurrent ordering and replay.

**Semantics:**
- `sequence` is per mailbox and starts at 1.
- `event-append` returns the stored event and sequence.
- `events-read` returns events after the checkpoint or an explicit
  `after_sequence`, plus the current checkpoint.
- `event-ack` returns the new checkpoint.
- `event-checkpoint-reset` deletes the checkpoint and returns `ok`.
- Event payloads are JSON metadata. Message content remains in the message
  store.

**Tests added:**
- `tests/sync_adapter.rs::adapter_exposes_durable_ordered_event_log`
- `tests/rpc_adapter.rs::rpc_adapter_exposes_the_durable_event_log`
- `database::schema_tests::core_schema_tables_exist` now checks both event
  tables.

**Validation:**
- `cargo fmt --check` — passed.
- `cargo check` — passed.
- `cargo clippy --all-targets --all-features -- -D warnings` — passed.
- `cargo test` — 225 library tests, 4 codec tests, 16 integration tests, 3
  sync-adapter tests, and 3 RPC-adapter tests passed; 1 real-client test ignored
  by design; 0 failures.

**Commit:** `e06d3d5` on `feature/G100-G101-internal-adapters`; merged as `af54b01`.

### G102 — Implement full QRESYNC/VANISHED synchronization ✅

**Status:** Achieved (2026-12-16, Milestone 20).

**Requirements:**
- Parse and apply QRESYNC `VANISHED (EARLIER)` responses.
- Reconcile expunged UIDs without a full UID scan.
- Persist and validate the QRESYNC modseq checkpoint.
- Fall back to UID/CONDSTORE when the upstream does not advertise QRESYNC.
- Test initial, incremental, reconnection, and remote-deletion paths.

**Implementation evidence:**
- `async-imap` 0.12 still does not expose a QRESYNC `Session` API. The project
  therefore uses the public `Client` raw-response surface: it writes a tagged
  `LOGIN` and `SELECT ... (QRESYNC (...))` to the underlying stream and reads
  parsed responses with `Client::read_response`. No dependency fork or private
  API is used.
- `src/upstream/qresync.rs` — `QresyncRequest`, `QresyncSelection`, command
  quoting, authentication error mapping, and expansion of `VANISHED` UID
  ranges.
- `src/upstream/sync.rs` — uses QRESYNC only when advertised and a persisted
  UIDVALIDITY/MODSEQ pair exists. Vanished UIDs are deleted directly; the full
  UID set scan is skipped. Cursor updates preserve the last checked UID and
  highest MODSEQ.
- Fallback: missing QRESYNC capability, missing checkpoint, or a direct
  `sync_account` call uses the UID/CONDSTORE path.
- Tests cover the QRESYNC selection, vanished-UID application, CONDSTORE flag
  updates, and the non-CONDSTORE fallback.
- Known limitation: the QRESYNC `SELECT` uses a separate short-lived connection
  because `async-imap` does not expose the parameters on an authenticated
  `Session`. This costs one extra connection per mailbox and does not change
  the persisted checkpoint.

---

# 15.1 IMAP client compatibility

### G103 — Implement APPEND into local-only mailboxes ✅

Support client message submission into a mailbox that exists only in the local
cache.

**Acceptance criteria:**
- `APPEND` accepts a literal message for a local-only mailbox.
- The message receives a local UID and is persisted with complete content.
- Flags and an optional internal date are applied.
- The appended message is immediately visible to `SELECT`, `STATUS`, `SEARCH`,
  and `FETCH`.
- `APPEND` to an upstream mailbox returns `NO` without queueing an operation.
- Oversized literals are rejected without desynchronizing the session.

**Implementation:**
- `server::session` parses synchronizing and literal-plus APPEND literals,
  sends the continuation response, and consumes the trailing line ending.
- `MailboxService::append_local_message` allocates a local UID, parses
  envelope, headers, and MIME structure from the submitted message, persists
  complete content, and rejects upstream mailboxes.
- Successful APPEND returns `APPENDUID` and emits `EXISTS` when the destination
  is the selected mailbox.
- Oversized literals return `NO [LIMIT]` without leaving the session out of
  sync.

**Tests:**
- `tests/imap_integration.rs::append_stores_message_in_local_only_mailbox`
- `tests/imap_integration.rs::append_to_upstream_mailbox_returns_no_and_keeps_session_usable`
- `tests/imap_integration.rs::oversized_append_is_rejected_without_desynchronizing`
- `src/message_parse.rs` unit tests for envelope, headers, and MIME parsing.

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed: 212 library tests, 11 integration tests, 4 codec tests, and 1 ignored
real-client test.

**Commit:** `d5f91ef`.

### G104 — Implement DELETE and RENAME for local-only mailboxes ✅

Support removing and renaming mailboxes that exist only in the local cache.

**Acceptance criteria:**
- `DELETE` removes a local-only mailbox, its messages, and stored content.
- `RENAME` changes a local-only mailbox name and preserves its messages.
- Deleting or renaming an upstream mailbox returns `NO [CANNOT]`.
- Invalid names and name collisions are rejected without partial changes.
- Changes survive a restart.

**Implementation:**
- `MailboxService::delete_local_mailbox` removes stored content, message rows,
  sync state, pending operations, and the mailbox row.
- `MailboxService::rename_local_mailbox` validates names, rejects collisions,
  and preserves message rows and content.
- `server::session` handles `DELETE` and `RENAME`, clears a selected mailbox
  after deletion, refreshes selection after rename, and returns
  `NO [CANNOT]` for upstream mailboxes.
- Shared mailbox-name validation was factored into the database layer.

**Tests:**
- `tests/imap_integration.rs::delete_and_rename_local_only_mailboxes_preserve_messages`
- `tests/imap_integration.rs::renamed_local_mailbox_survives_restart`
- `tests/imap_integration.rs::rename_rejects_existing_local_mailbox_name`
- `tests/imap_integration.rs::unsupported_mailbox_mutations_return_no_not_bad`
  was updated to use upstream mailboxes.

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed: 212 library tests, 14 integration tests, 4 codec tests, and 1 ignored
real-client test.

**Commit:** `3f0037f`.

### G105 — Implement local COPY and MOVE to local-only mailboxes ✅

Keep message copies inside the local cache when the destination is local-only.

**Acceptance criteria:**
- `COPY` and `MOVE` to a local-only mailbox copy metadata and content locally.
- No upstream operation is queued for a local-only destination.
- `MOVE` removes the source message and emits the expected `EXPUNGE` response.
- Copying or moving from a local-only mailbox to an upstream mailbox returns
  `NO` because no upstream UID exists.

**Implementation:**
- `MailboxService::transfer` copies metadata and content locally and queues an
  upstream operation only when the destination is not local-only.
- A local-only source with an upstream destination is rejected before any
  local mutation.
- `server::session` maps that rejection to `NO [CANNOT]` and keeps the session
  usable.

**Tests:**
- `tests/imap_integration.rs::copy_and_move_to_local_only_mailbox_stay_local`
  verifies local copy, local move, `EXPUNGE`, content preservation, and that no
  pending upstream operation is queued.

**Known limitation:** moving a message from an upstream mailbox to a
local-only mailbox does not modify the upstream source, because the accepted
Milestone 19 decision forbids queueing an upstream operation for a local-only
destination. The source message can reappear after the next upstream
synchronization. Upstream queued APPEND is tracked by G107 and the
local-destination move policy by G113 in Milestone 21.

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed: 212 library tests, 15 integration tests, 4 codec tests, and 1 ignored
real-client test.

**Commit:** `59ba90c`.

### G106 — Advertise SPECIAL-USE mailbox attributes ✅

Expose standard special-use attributes for recognized mailbox names.

**Acceptance criteria:**
- The server advertises `SPECIAL-USE`.
- `LIST` marks recognized Sent, Drafts, Trash, and Junk mailboxes with
  `\Sent`, `\Drafts`, `\Trash`, and `\Junk`.
- Recognition is case-insensitive and supports common localized names.
- Unrecognized mailboxes receive no special-use attribute.
- Clients can use the attributes to avoid creating duplicate local folders.

**Implementation:**
- `server::session::CAPABILITIES` advertises `SPECIAL-USE`.
- `special_use_attribute` recognizes Sent, Drafts, Trash, and Junk names,
  case-insensitively, including common localized variants.
- `format_mailbox_attributes` prepends the recognized attribute to LIST
  responses; unrecognized names are unchanged.

**Tests:**
- `tests/imap_integration.rs::list_marks_recognized_special_use_mailboxes`
- `src/server/session.rs` unit test
  `special_use_names_are_case_insensitive_and_localized`

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed: 213 library tests, 16 integration tests, 4 codec tests, and 1 ignored
real-client test.

**Commit:** `b24be16`.

**Update (G126):** Upstream RFC 6154 special-use attributes are now stored on
the mailbox and take precedence over name recognition. The name fallback also
recognizes Exchange localized Sent folders such as `Gesendete Elemente` and
`Éléments envoyés`.

Milestone 21 completion commits: G107 `b24be16`, G108 merged before G109,
G109 merged before G110, G110 `5216f1e`, G111 `d3b7ed8`, G112 `88f3808`,
G113 `6292203`, G114 already complete.

---

# 15.2 Remaining backlog goals (Milestone 21)

These goals were created from the remaining backlog and assigned to Milestone
21 before implementation. All Milestone 21 goals are now achieved. Validation
after G113: 279 library tests, 4 codec tests, 18 integration tests, 3 RPC
adapter tests, and 3 server TLS tests passed; 1 real-client test remains
ignored by design.

### G107 — Implement queued upstream APPEND ✅

Accept `APPEND` for upstream-backed mailboxes and replay it through the
persistent operation queue.

**Acceptance criteria:**
- `APPEND` to a synchronized upstream mailbox stores the message and queues an
  upstream append operation.
- The operation is replayed when connectivity returns, with flags and optional
  internal date.
- `APPENDUID` is used when the server advertises UIDPLUS; servers without it
  reconcile the appended message by synchronization without creating a
  duplicate.
- Permanent rejections and transient failures follow the existing operation
  retry and conflict rules.
- Tests cover online append, offline queueing, reconnect replay, duplicate
  prevention, and a server without UIDPLUS.

**Implementation evidence (2026-12-15, Milestone 21):**
- `src/service.rs` accepts APPEND for upstream mailboxes, stores the message,
  marks it `pending_append`, and queues an `append` operation with flags and
  internal date.
- `src/sync/operations.rs` replays `append` operations, loads cached content,
  and adopts a remote UID when the client resolves one.
- `src/upstream/client.rs` adds `append_message`, which appends through
  `async-imap` and resolves the new UID by `Message-ID`.
- `src/upstream/sync.rs` reconciles pending appends by `Message-ID` and size
  when UIDPLUS is unavailable.
- `src/database/messages.rs` adds pending-append marking, UID reassignment, and
  pending-append reconciliation.
- Migration `m20261217_000008_add_pending_append` adds the additive
  `pending_append` column.
- `src/upstream/test_server.rs` supports APPEND for client tests.
- `tests/imap_integration.rs` verifies APPEND queues an operation and remains
  visible locally.

**Tests:**
- `sync::operations::tests::append_operation_replays_content_and_adopts_uid`
- `sync::operations::tests::append_without_uid_is_reconciled_by_sync_metadata`
- `upstream::client::tests::appends_message_and_resolves_uid`
- `tests/imap_integration.rs::append_to_upstream_mailbox_queues_an_operation`

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed: 255 library tests, 4 codec tests, 18 integration tests, 3 RPC adapter
tests, 3 sync adapter tests, and 1 ignored real-client test.

**Known limitation:** The client resolves the new UID with `UID SEARCH` by
`Message-ID`, not by parsing `APPENDUID`. If a server omits `Message-ID`,
reconciliation falls back to synchronization and the provisional local UID
remains until a matching metadata record arrives.

### G108 — Implement upstream DELETE and RENAME ✅

Support mailbox deletion and renaming for upstream-backed mailboxes.

**Acceptance criteria:**
- `DELETE` queues an upstream delete and removes the local mailbox only after
  the upstream operation succeeds.
- `RENAME` queues an upstream rename and updates the local name and namespace
  consistently.
- Local-only mailbox behavior remains unchanged.
- Missing, non-empty, or rejected upstream operations are recorded as
  conflicts without corrupting local state.
- Tests cover online and offline delete/rename, restart replay, and conflict
  handling.

**Implementation evidence (2026-12-15, Milestone 21):**
- `src/service.rs` queues `delete_mailbox` and `rename_mailbox` operations for
  synchronized mailboxes and keeps local-only behavior unchanged.
- `src/database/mailboxes.rs` hides mailboxes marked `pending_delete`, supports
  renaming synchronized mailboxes, and exposes status updates.
- `src/upstream/discovery.rs` skips the old name of a queued rename so
  discovery does not recreate a duplicate mailbox.
- `src/sync/operations.rs` replays both operation types, finalizes a delete only
  after upstream success, and restores the old local name when a rename is
  rejected.
- `src/upstream/client.rs` adds upstream `delete_mailbox` and `rename_mailbox`.
- `src/upstream/test_server.rs` handles DELETE and RENAME.

**Tests:**
- `sync::operations::tests::delete_mailbox_operation_replays_and_removes_local_mailbox`
- `sync::operations::tests::rename_mailbox_operation_replays_upstream`
- `sync::operations::tests::failed_upstream_rename_restores_the_local_name`
- `upstream::client::tests::deletes_and_renames_mailboxes`
- `tests/imap_integration.rs::delete_and_rename_local_only_mailboxes_preserve_messages`
  (extended with upstream delete/rename queueing)

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed.

**Known limitation:** A failed delete becomes visible again and records a
conflict. A rejected rename restores the old local name. Transient failures keep
the queued operation for the next synchronization.

### G109 — Implement local client TLS ✅

**Decision links:** D012, D033, D048.

Add optional TLS for the local IMAP listener.

**Acceptance criteria:**
- Certificate and key paths are configurable and validated at startup.
- TLS 1.2 and 1.3 are supported through the existing rustls stack.
- TLS is established before the IMAP greeting; plaintext clients are rejected
  when TLS is enabled.
- Invalid, mismatched, or unreadable certificate/key material fails startup
  with a clear error.
- Loopback remains the default bind address.
- Tests cover a successful TLS session, invalid certificate material, and no
  silent downgrade.

**Implementation evidence (2026-12-15, Milestone 21):**
- `src/config/settings.rs` and `src/config/file.rs` add `local_tls_cert` and
  `local_tls_key` and require them together.
- `src/server/mod.rs` loads the PEM chain and key with `rustls-pemfile`, builds
  a rustls server configuration, and wraps accepted connections in
  `tokio_rustls::TlsAcceptor`.
- `src/server/session.rs` adds `ClientStream` for plain or TLS connections and
  completes TLS before the IMAP greeting.
- `DESIGN.md` §10.2 records the security review; `REQUIREMENTS.md` §11 and
  `README.md` document the configuration.

**Tests:**
- `server::tests::local_tls_accepts_a_tls_client` verifies a successful TLS
  login and that a plaintext client receives no greeting.
- `server::tests::invalid_local_tls_material_fails_startup` verifies startup
  failure.
- `config::file::tests::local_tls_requires_both_certificate_and_key` verifies
  paired configuration.
- `config::file::tests::loads_global_settings_and_accounts_from_one_file`
  verifies TLS path loading.

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed.

**Known limitation:** Certificate rotation requires a restart. The listener
does not request client certificates, and local authentication still uses the
configured password.

### G110 — Implement policy hot reload ✅

Reload account and mailbox policy changes without restarting the service.

**Acceptance criteria:**
- A signal or documented file-change trigger reloads the accounts file.
- Invalid reloads keep the previous configuration and log a clear error.
- New downloads and eviction use the new policy; in-flight work completes with
  a consistent snapshot.
- Reload does not interrupt active client sessions or synchronization.
- Tests cover valid reload, invalid reload, and concurrent access.

**Implementation evidence (2026-12-15, Milestone 21):**
- `src/service.rs` stores policies behind `Arc<RwLock<PolicyRegistry>>` and
  exposes `replace_policies`, `policy_for`, and `policies_snapshot`.
- `src/main.rs` checks the configured file modification time every
  `reload_interval_seconds`, rebuilds the registry, and keeps the old registry
  on parse or validation failure.
- `src/config/settings.rs`, `src/config/file.rs`, and `src/cli.rs` record the
  reload source and interval.
- `DESIGN.md` §11.1.1 and `README.md` document the trigger and limits.

**Tests:**
- `service::tests::policy_reload_replaces_the_effective_policy`
- `service::tests::invalid_policy_reload_keeps_the_previous_policy`
- `service::tests::concurrent_policy_reads_see_a_consistent_snapshot`

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed.

**Known limitation:** Reload is file-change polling, not a signal. Only policy
settings reload; listener, storage, database, and credential changes require a
restart.

### G111 — Implement a policy editing interface ✅

Provide an operator interface for inspecting and editing policy overrides
through the structured `policy` subcommands.

**Acceptance criteria:**
- `policy show` lists effective global, account, and mailbox policy.
- `policy set` sets a mailbox override.
- `policy unset` removes a mailbox override.
- `policy validate` validates the current configuration without writing.
- Writes are validated and atomic; invalid input changes nothing.
- Credentials and message content are never exposed.
- The interface is local-only, CLI-based, and documented.
- Tests cover set, unset, validation failure, and concurrent reads.

**Implementation evidence (2026-12-15, Milestone 21):**
- `src/config/policy_edit.rs` edits TOML with `toml_edit`, validates a temporary
  file, and atomically renames it. A lock file serializes writers.
- `src/cli.rs` adds `policy set`, `policy unset`, and `policy validate`.
- `src/main.rs` implements the handlers and requires `--yes` for writes.
  `policy show` now includes the global policy.
- `DESIGN.md` §11.1.2 and `README.md` document the commands.

**Tests:**
- `config::policy_edit::tests::sets_and_creates_a_mailbox_override`
- `config::policy_edit::tests::unsets_a_mailbox_override`
- `config::policy_edit::tests::invalid_edit_leaves_the_file_unchanged`
- `config::policy_edit::tests::concurrent_readers_see_a_complete_file`
- `cli::tests::parses_policy_set_and_unset`

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed.

**Known limitation:** The editor changes the configuration file, not the
running process. The file-change reload from G110 applies the new policy within
one reload interval. Editing the single-account CLI configuration is not
supported because it has no backing file.

### G112 — Implement per-mailbox storage limits ✅

**Decision links:** D064.

Add storage limits scoped to one mailbox.

**Acceptance criteria:**
- A mailbox can configure a byte limit independently of the global limit.
- Eviction enforces the mailbox limit and the global limit.
- A zero or omitted limit disables the per-mailbox limit.
- Configuration validation rejects invalid limits.
- `--health` reports the effective limit and current usage.
- Tests cover under-limit, over-limit, zero-limit, and global-limit interaction.

**Implementation evidence (2026-12-15, Milestone 21):**
- `src/config/settings.rs`, `src/config/accounts_file.rs`, and
  `src/config/policy.rs` add `storage_limit_bytes` to mailbox policy and the
  effective policy. Zero is normalized to disabled.
- `src/storage/eviction.rs` applies mailbox limits before the global limit and
  avoids double-counting selected content.
- `src/database/health.rs` reports complete-content usage per mailbox.
- `src/main.rs` includes the limit and usage in `--health` and policy output.
- `src/config/policy_edit.rs` and `src/cli.rs` support setting the limit.
- `DESIGN.md` §11.1.2 and `README.md` document the behavior.

**Tests:**
- `storage::eviction::tests::mailbox_storage_limit_evicts_only_that_mailbox`
- `storage::eviction::tests::zero_mailbox_storage_limit_disables_eviction`
- Existing global-limit and retention tests continue to pass.

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed.

**Known limitation:** The limit applies to complete cached content only.
Metadata is never evicted. Usage is reported at startup and through `--health`,
not continuously updated in a running server.

### G113 — Implement local-destination move policy ✅

Allow an operator to choose how moving from an upstream mailbox to a local-only
mailbox affects the upstream source.

**Acceptance criteria:**
- Policies are `reject` (default), `copy_only`, and `move_after_copy`.
- `reject` preserves current behavior.
- `copy_only` copies locally and leaves the upstream source unchanged.
- `move_after_copy` copies locally and queues an upstream delete; failure is
  recorded as a conflict without losing the local copy.
- The policy is validated at startup and reported in `--health`.
- Tests cover each policy and upstream failure.

**Implementation evidence (2026-12-15, Milestone 21):**
- `src/config/settings.rs` adds `LocalDestinationMovePolicy` with `reject`,
  `copy_only`, and `move_after_copy`; parsing rejects unknown values.
- `src/config/accounts_file.rs` reads `local_move_policy` and defaults to
  `reject`.
- `src/service.rs` applies the policy in `transfer`, returns whether the local
  source was removed, and queues a `delete` operation for `move_after_copy`.
- `src/sync/operations.rs` replays `delete` by setting `\Deleted` and
  expunging.
- `src/server/session.rs` reports the service error text and only sends
  `EXPUNGE` when the local source was actually removed.
- `DESIGN.md` §11.1.3 and `README.md` document the policy.

**Tests:**
- `service::tests::local_destination_move_rejects_by_default`
- `service::tests::copy_only_keeps_the_local_source_and_upstream_untouched`
- `service::tests::move_after_copy_queues_an_upstream_delete`
- `sync::operations::tests::failed_upstream_delete_becomes_a_persistent_conflict`
- `sync::operations::tests::upstream_delete_marks_and_expunges_messages`
- `config::accounts_file::tests::parses_local_destination_move_policy`
- `config::accounts_file::tests::rejects_invalid_local_destination_move_policy`

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed.

**Known limitation:** The policy is account-wide. `copy_only` makes MOVE behave
as COPY for this destination, so clients that expect the source to disappear
must use `move_after_copy`.

**Commit:** `6292203`.

### G114 — Implement structured CLI subcommands ✅

Replace the flat operator interface with a noun-based command tree and nested
subcommands, so server, policy, configuration, Outbox, cache, and internal
operations have stable entry points.

**Acceptance criteria:**
- The command groups in `REQUIREMENTS.md` §11.1 exist:
  `server`, `config`, `account`, `policy`, `sync`, `outbox`, `cache`, and
  `internal`.
- `server run`, `server health`, and `server check-config` work.
- `config show` and `config validate` work.
- `account list`, `policy show`, `sync status`, `outbox list`, `outbox show`,
  and `cache stats` work.
- `internal sync` and `internal rpc` start the existing internal listeners.
- A bare invocation and the existing server flags behave as `server run`;
  `--health` behaves as `server health`.
- Every command and subcommand supports `--help`; invalid commands exit
  nonzero.
- Read-only commands support `--json` where a stable schema is practical.
- No command prints credentials, tokens, or message content.
- Command parsing, compatibility aliases, help, JSON output, and invalid input
  are covered by tests.
- `README.md` documents the command tree only after the commands exist.

**Implementation evidence (2026-12-15, Milestone 21):**
- `src/cli.rs` defines the command tree, shared configuration arguments,
  compatibility aliases, and parsing tests.
- `src/main.rs` dispatches each command to the existing database, storage,
  policy, and service APIs. Read-only commands do not run migrations.
- `server run`, `server health`, `server check-config`, `config show`,
  `config validate`, `account list`, `policy show`, `sync status`,
  `outbox list`, `outbox show`, `cache stats`, `internal sync`, and
  `internal rpc` are implemented.
- Bare invocation and `--health` remain compatibility aliases.
- `README.md` documents the command tree and examples.

**Tests:**
- `cli::tests::parses_server_health`
- `cli::tests::parses_nested_policy_show_with_json`
- `cli::tests::legacy_health_alias_parses`
- `cli::tests::parses_outbox_list_for_one_account`
- `cli::tests::rejects_unknown_subcommand`
- `cli::tests::server_run_keeps_legacy_flags`

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed: 252 library tests, 4 codec tests, 18 integration tests, 3 RPC adapter
tests, 3 sync adapter tests, and 1 ignored real-client test.

**Dependencies:** G111 extends the `policy` group; G110 extends `config`; G109
may extend `server`.

---

# 15.3 Account management and runtime authentication

These goals define the database-authoritative account model, cached-only access,
the runtime control plane, and runtime upstream authentication. G118 and G120
historically implemented an encrypted multi-user vault; G124 removed it in favor
of single-user prompt authentication. Historical evidence is retained below.

### G115 — Make the account database authoritative and add account management CLI ✅

**Decision links:** D007, D009, D010, D024, D025, D061.

Replace runtime account configuration with database-owned account records and
add lifecycle management through the `account` command group.

**Acceptance criteria:**
- The metadata database is authoritative for account identity, lifecycle, local
  access, and non-secret authentication metadata.
- Account identity uses an immutable UUID; the local name is a mutable alias.
- Existing account rows receive UUIDs. Matching prefers the local name and then
  falls back to `(upstream_host, upstream_port, username)`.
- Re-adding an account reattaches existing cached data instead of duplicating
  it.
- `account add`, `list`, `show`, `disable`, `enable`, `remove`, `purge`,
  `import`, and `export` are implemented.
- `account add` supports `--auth now` and `--auth later`.
- `account remove` retains the cache as `cached_only`; `account purge` deletes
  data only with explicit confirmation.
- Account import/export uses versioned TOML metadata only and is idempotent for
  Docker, Kubernetes, and recovery workflows.
- Account export never includes secrets, wrapped keys, or ciphertext.
- Account and mailbox policy overrides are stored with the account record, not
  only in a configuration file. Existing TOML overrides are imported once.
- Top-level and `server` upstream account flags are removed, along with
  `--accounts-file`. `account import` is the bulk input.
- Tests cover lifecycle transitions, UUID migration and reattachment,
  idempotent TOML import, metadata-only export, policy migration, and CLI
  parsing.

**Implementation evidence (2026-12-15, Milestone 22):**
- `src/database/migrations/m20261218_000009_add_account_lifecycle.rs` adds
  `uuid`, `lifecycle`, `local_users`, `cached_only_serving`, and
  `settings_json`, and backfills UUIDs for existing rows.
- `src/database/accounts.rs` treats the database as authoritative, preserves
  UUIDs, matches by UUID, local name, then remote tuple for import, and exposes
  `account_configs()` for export and policy reconstruction.
- `src/config/settings.rs` defines `AccountLifecycle` and persists lifecycle,
  local access, cached-only opt-in, and policy overrides in the account record.
- `src/cli.rs` removes the legacy top-level account flags and `--accounts-file`,
  and adds `account add`, `list`, `show`, `disable`, `enable`, `remove`,
  `purge`, `import`, and `export`.
- `src/main.rs` implements the account commands, versioned metadata-only TOML
  export/import, explicit purge confirmation, and policy persistence through
  the account record.
- `src/config/accounts_file.rs` validates the TOML version and preserves UUID
  and lifecycle on import.
- `README.md` and `DESIGN.md` document the account command group and migration
  behavior.

**Tests:**
- `database::accounts::tests::sync_accounts_inserts_and_updates_without_duplicates`
- `database::accounts::tests::import_reattaches_by_remote_tuple_and_preserves_uuid`
- `database::accounts::tests::lifecycle_and_purge_are_persisted`
- `database::migrations::tests::account_lifecycle_migration_backfills_uuid_for_existing_rows`
- `config::accounts_file::tests::rejects_unsupported_file_versions_and_keeps_uuid`
- `cli::tests::parses_account_add_and_lifecycle_commands`
- `cli::tests::parses_account_import_export_and_purge`
- `tests/control_plane.rs::server_starts_with_zero_accounts_and_accepts_runtime_changes`
  covers add, disable, remove, enable, purge, versioned export, metadata-only
  export, policy persistence, import, and UUID preservation.

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed.

**Known limitation:** Existing TOML account definitions remain accepted at
startup and imported once for backward compatibility. They are not the
authoritative runtime source.

**Commit:** `07a629a`.

### G116 — Add a runtime account control plane and zero-account startup ✅

**Decision links:** D008, D021, D022, D062.

Allow account lifecycle changes against a running server without restart, and
allow the server to start with no accounts.

**Acceptance criteria:**
- A local Unix-domain control socket accepts account lifecycle commands.
- The socket defaults to `$XDG_RUNTIME_DIR/imapcacheproxy/control.sock`, falling
  back to the database directory, with mode `0600`, same-user peer checks, and a
  configurable override.
- `server status` queries the socket for daemon liveness and account state.
  `server health` remains a one-shot report that works while stopped.
- The server starts with zero accounts, exposes the control socket, and reports
  that no account is authenticated.
- Adding, disabling, enabling, removing, and purging an account updates local
  authorization and synchronization jobs without restart.
- Control-socket failures are reported without leaving partial account state.
- Tests cover zero-account startup, runtime add/remove, authorization reload,
  scheduler reload, unauthorized access, and concurrent requests.

**Implementation evidence (2026-12-15, Milestone 22):**
- `src/control.rs` implements the Unix-domain control server, JSON request
  protocol, peer-UID check, `0600` socket mode, status response, and runtime
  account mutations.
- `src/main.rs` starts the control socket in full server mode, implements
  `server status`, and routes account lifecycle commands through the socket
  when the server is running.
- `src/server/auth.rs` allows the local authenticator account set to be
  replaced without restart.
- `src/upstream/scheduler.rs` supports account registration, listing, and
  unregistration so synchronization jobs follow lifecycle changes.
- `src/control.rs` reloads policies, authorization, and scheduler jobs after
  every mutation and removes orphaned content after purge.
- `DESIGN.md` §10.3 records the control-socket security problem, handling, and
  residual risk.

**Tests:**
- `control::tests::control_socket_adds_disables_and_purges_accounts` verifies
  runtime add, disable, purge, authorization reload, and scheduler reload.
- `control::tests::control_socket_handles_concurrent_requests_and_rejects_malformed_input`
  verifies concurrent requests, malformed input, and `0600` permissions.
- `control::tests::peer_uid_check_rejects_other_users` verifies the same-user
  peer check.
- `control::tests::zero_account_status_is_reported` verifies zero-account state.
- `tests/control_plane.rs::server_starts_with_zero_accounts_and_accepts_runtime_changes`
  starts the real binary with zero accounts and exercises `server status` and
  runtime account commands.

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed.

**Known limitation:** The socket is protected by filesystem permissions and
peer UID checks, not a separate token. The service account and root remain
trusted.

**Commit:** `07a629a`.

### G117 — Implement cached-only account lifecycle and access ✅

**Decision links:** D029, D036, D037, D038, D043, D044, D060.

Retain removed accounts and optionally serve their cached data under a strict
read-only policy.

**Acceptance criteria:**
- Omission or removal transitions an account to `cached_only` without deleting
  data.
- Cached-only serving is disabled by default.
- Enabling it requires a global permission and a per-account opt-in.
- The account's local-user access list is persisted and survives removal.
- Cached-only accounts allow LIST, LSUB, STATUS, SELECT, EXAMINE, SEARCH, and
  FETCH only.
- STORE, APPEND, COPY, MOVE, EXPUNGE, CREATE, DELETE, and RENAME are rejected.
- Cached-only accounts never contact upstream.
- Cache misses return not-cached or unavailable, never nonexistent.
- Retention and storage limits remain explicit and visible.
- Account, health, policy, and cache reports mark cached-only accounts and their
  usage.
- Tests cover default denial, opt-in serving, read-only enforcement, ACL
  persistence, cache misses, retention, and purge.

**Implementation evidence (2026-12-15, Milestone 23):**
- `Config::cached_only_serving` and the `--cached-only-serving` server flag are
  the global permission. Both default to false.
- `AccountConfig::cached_only_serving` and `account cached-only` are the
  per-account opt-in. `Database::set_cached_only_serving` persists it.
- `MailboxService::accessible_accounts` exposes active accounts and only those
  cached-only accounts for which both permissions are enabled. The IMAP login
  path applies this filter, so default denial is enforced before any mailbox is
  visible.
- `MailboxService::ensure_writable` rejects mutations for cached-only accounts
  in the service layer. `src/server/session.rs` also enforces the read-only
  command allowlist at the session boundary, including `UID STORE`, `UID COPY`,
  `UID MOVE`, and `UID EXPUNGE`.
- `MailboxService::ensure_message_content` returns the cached message unchanged
  for cached-only accounts, so a cache miss cannot trigger an upstream fetch.
  The existing `NO [UNAVAILABLE]` response remains the cache-miss result.
- Account list/show, server status, health, sync status, policy show, and cache
  stats report lifecycle, cached-only opt-in, and per-account usage.
- Tests:
  - `service::tests::cached_only_access_requires_global_and_per_account_permission`
  - `service::tests::cached_only_accounts_reject_writes_and_do_not_contact_upstream`
  - `tests/imap_integration.rs::cached_only_accounts_are_hidden_by_default_and_read_only_when_enabled`
  - Existing lifecycle, retention, cache-miss, ACL, and purge tests continue to
    pass.

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed. The full suite has 320 library tests, 5 vault CLI integration tests, 19
IMAP integration tests, and the existing control, codec, RPC, and
synchronization adapter tests passing. The real-client test remains ignored by
design.

**Known limitation:** Cached-only serving is an operator privacy decision
(D044). The global permission and per-account opt-in must both be enabled; the
default remains denial.

**Commit:** `01ad864`.

### G118 — Implement encrypted credential vault ✅ (superseded by G124)

**Status note:** Historical evidence only. G124 removed the vault implementation,
CLI commands, and tests. Current behavior is defined by G124.

**Decision links:** D030, D031, D041, D047, D052, D057.

Encrypt upstream credentials at rest using envelope encryption and a separate
vault passphrase.

**Acceptance criteria:**
- A random per-account data-encryption key is wrapped by a key-encryption key
  derived from the vault passphrase with Argon2id.
- Secrets are encrypted with an established AEAD and bound to account UUID,
  secret type, and key version.
- The vault passphrase is separate from the local IMAP login password.
- The vault supports local users; multi-user key wrapping is implemented in
  G120.
- The server supports locked and unlocked states; a locked server starts, serves
  cached data, and does not synchronize or authenticate upstream.
- Unlock accepts a terminal prompt, file descriptor, or protected secret file.
- Docker and Kubernetes can supply the passphrase through mounted secret files.
- Secrets never appear in argv, logs, diagnostics, or plaintext database
  columns.
- Passphrase changes re-wrap account keys without re-encrypting secrets.
- Password, OAuth refresh token, and client-certificate private-key storage are
  supported.
- Tests cover round trip, wrong passphrase, tampered ciphertext, locked startup,
  passphrase rotation, secret-file unlock, and secret non-disclosure.

**Implementation evidence (2026-12-15, Milestone 24):**
- `src/vault.rs` implements envelope encryption with Argon2id
  (19 MiB, 2 iterations, 1 lane), a random 32-byte XChaCha20-Poly1305 key per
  account, and AAD binding the account UUID, secret type, and key version.
  Unwrapped keys use `Zeroizing`, secrets use `SecretString`, and the vault
  exposes only status and credential resolution methods.
- `src/database/migrations/m20261219_000010_create_vault.rs` creates
  `vault_users`, `vault_account_keys`, `vault_credentials`, and `account_auth`.
  `src/database/accounts.rs` persists authentication method/state and lists
  authentication metadata without secrets.
- `src/secrets.rs` reads passphrases and secrets from a protected file, an
  inherited file descriptor, or a terminal prompt. Secret files must not be
  group/world writable, which accepts read-only Docker and Kubernetes mounts.
  No secret is accepted in argv.
- `src/upstream/credentials.rs` adds `VaultCredentialProvider`. When a vault is
  configured it never falls back to environment credentials; while locked every
  lookup returns an authentication error. `src/main.rs` unlocks at startup and
  passes the provider to synchronization, lazy content retrieval, the outbox,
  and the control runtime.
- Locked startup is verified through the real binary: the server starts, serves
  cached data, reports `vault_unlocked:false`, and registers no upstream
  synchronization accounts.
- `auth init`, `auth status`, `auth verify`, `auth unlock`, and `auth lock`
  expose vault lifecycle. Passphrase changes re-wrap account keys without
  re-encrypting secrets.
- Tests:
  - `vault::tests::plaintext_secrets_are_not_written_to_database_files`
  - `vault::tests::round_trip_wrong_passphrase_and_lock`
  - `vault::tests::tampered_ciphertext_is_rejected`
  - `vault::tests::passphrase_rotation_rewraps_keys_without_reencrypting_secrets`
  - `upstream::credentials::tests::vault_provider_is_unavailable_while_locked`
  - `secrets::tests::accepts_read_only_mounted_secret_files`
  - `tests/auth_vault.rs::locked_server_starts_and_reports_locked_vault`
  - `tests/auth_vault.rs::auth_cli_initializes_stores_lists_and_revokes_without_disclosure`

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed. The suite has 320 library tests, 5 vault CLI integration tests, 19 IMAP
integration tests, and the existing control, codec, RPC, and synchronization
adapter tests passing. The real-client test remains ignored by design.

**Known limitation:** Cached message content is not encrypted. Failed-unlock
rate limiting is not implemented. Runtime unlock sends the passphrase over the
owner-only Unix control socket; it is never logged, but it does cross process
memory. Multi-user key wrapping is implemented in G120.

**Commit:** `f41a080`.

### G119 — Add dynamic authentication CLI and secret providers ✅

**Decision links:** D032, D039, D040, D045, D046, D054, D055, D056.

Provide operator and container-friendly authentication without restarting the
server.

**Acceptance criteria:**
- `auth list`, `start`, `unlock`, `lock`, `revoke`, and `import` are
  implemented.
- `auth list` supports all, pending, and completed filters and never prints
  secrets.
- `auth start` supports password, OAuth, and client certificate methods.
- OAuth uses a device-code or browser flow and stores only the encrypted refresh
  token.
- Client-certificate private keys are stored encrypted or through an OS key
  store; certificates may be stored as public metadata.
- Kerberos uses the system credential cache and never copies tickets into the
  vault.
- `account add --auth now` starts authentication immediately; `--auth later`
  leaves the account pending.
- Secret-file providers support Docker and Kubernetes mounted secrets.
- Authentication states include pending, authenticated, expired, failed, and
  locked.
- Authentication changes notify the running server through the control socket.
- Secret values are never accepted in command-line arguments.
- Tests cover each method, state transitions, secret-file import, runtime
  notification, and secret non-disclosure.

**Implementation evidence (2026-12-15, Milestone 24):**
- `auth list` supports `all`, `pending`, and `completed` filters and prints only
  account name, lifecycle, method, state, and whether a secret exists.
- `auth start` supports password, OAuth refresh token, client certificate, and
  Kerberos methods. Password and OAuth secrets come from a protected file, file
  descriptor, or prompt. Client certificates require a protected key file and a
  certificate file. Kerberos records the method without copying tickets.
- `auth import` reads a protected JSON array of `account`, `secret_type`, and
  `secret` entries. `auth revoke` deletes one secret and returns the account to
  pending. `auth unlock` and `auth lock` update a running server through the
  control socket.
- `src/oauth.rs` implements a provider-neutral OAuth 2.0 device flow. It prints
  only the verification URI and user code, polls the token endpoint, and stores
  the refresh token plus the non-secret token endpoint, client ID, and scope.
  `refresh_access_token` exchanges the stored refresh token for a short-lived
  access token; a rotated refresh token is persisted. `VaultCredentialProvider`
  caches access tokens per account reference, validates endpoint schemes,
  disables redirects and environment proxies, clamps token lifetimes and poll
  intervals, and invalidates the cache when the vault locks, unlocks, or
  refreshes.
- `src/upstream/client.rs` selects `LOGIN` for passwords, `AUTHENTICATE
  XOAUTH2` with a refreshed access token for OAuth, and mutual TLS plus
  `AUTHENTICATE EXTERNAL` for client certificates. QRESYNC uses the same
  methods.
- `account add --auth now` accepts `--auth-method` and the same secret-file,
  descriptor, prompt, certificate, and OAuth device-flow options, then starts
  authentication immediately. `--auth later` leaves the account pending.
- Authentication state changes notify the running server through
  `ControlRequest::RefreshVault`; the control runtime reloads account metadata
  and secrets and re-registers eligible synchronization accounts.
- Tests:
  - `oauth::tests::device_flow_stores_only_the_refresh_token`
  - `oauth::tests::refresh_exchanges_the_stored_token`
  - `oauth::tests::clamps_excessive_access_token_lifetime`
  - `upstream::client::tests::xoauth2_response_contains_user_and_bearer_token`
  - `upstream::credentials::tests::vault_provider_refreshes_and_caches_oauth_access_tokens`
  - `upstream::tls::tests::configures_client_certificate_and_rejects_invalid_material`
  - `upstream::credentials::tests::vault_provider_maps_oauth_and_client_certificate_credentials`
  - `control::tests::control_unlocks_and_locks_the_vault`
  - `tests/auth_vault.rs::auth_cli_supports_client_certificate_and_kerberos_methods`
  - `tests/auth_vault.rs::auth_cli_initializes_stores_lists_and_revokes_without_disclosure`

**Validation:** The same full validation gate passed, including 320 library
tests and 5 vault CLI integration tests.

**Known limitation:** CAPABILITY-based `--auth-method auto` selection (D039) is
not implemented; the stored credential type selects the mechanism. SMTP
submission still supports only `AUTH PLAIN`/`AUTH LOGIN`. OAuth provider
defaults and OS key-store integration remain operator decisions (D045, D046).

**Commit:** `f41a080`.

### G120 — Add multi-user vault key wrapping ✅ (superseded by G124)

**Status note:** Historical evidence only. G124 removed multi-user vault support
and per-account local-user lists. Current behavior is defined by G124.

**Decision links:** D042.

Support multiple local vault users with per-user wrapped account keys. This was
the final goal and was implemented last.

**Acceptance criteria:**
- Multiple local vault users can be added, listed, removed, and have their
  passphrases changed.
- Each account's data-encryption key is wrapped separately for each authorized
  vault user.
- Vault access is separate from mailbox access.
- Removing a user removes only that user's key wraps.
- Changing a user's passphrase re-wraps that user's keys.
- Losing all wraps for an account makes its secrets unrecoverable and requires
  re-authentication.
- Account secrets are not exposed to a user who is not authorized for that
  account.
- Tests cover multi-user unlock, cross-user isolation, user removal, passphrase
  rotation, and recovery failure.

**Implementation evidence (2026-12-15, Milestone 25):**
- `src/vault.rs` supports named users with one Argon2id-derived key-encryption
  key each. `initialize_user`, `unlock_as`, `users`, `add_user`,
  `remove_user`, `change_user_passphrase`, `grant_account`, and
  `revoke_account` implement the user lifecycle. The first user remains the
  default when no username is supplied.
- Each account keeps one random data-encryption key. `vault_account_keys`
  stores a separate wrapped copy for each authorized user, bound by AAD to the
  user ID, account UUID, and key version. Adding a user wraps every account key
  the current user can access; `auth user grant` and `auth user revoke` change
  authorization for one user and one account.
- `store_secret`, `delete_secret`, and `delete_account` call
  `ensure_account_authorized`. A user without a wrapped key for an account
  receives `Error::Authentication` and cannot create a replacement key,
  overwrite the secret, or delete the account. This prevents one user from
  breaking another user's access.
- Removing a user deletes only that user's `vault_account_keys` rows and the
  `vault_users` row. Other users' wraps and the account secrets are unchanged.
  The currently unlocked user cannot remove itself or revoke its own access.
- `change_user_passphrase` derives the target user's old key, verifies the
  verifier, re-wraps only that user's account keys under a new salt and key, and
  updates the verifier. `rotate_passphrase` now rotates the currently unlocked
  user rather than the first user.
- `auth user add|list|remove|passwd|grant|revoke` and `--vault-user` expose the
  lifecycle. `Config::vault_username` and the `vault_username` TOML key select
  the user for server startup and runtime unlock. `auth init --username` names
  the first user.
- Tests:
  - `vault::tests::multi_user_unlock_isolation_removal_and_rotation`
  - `vault::tests::account_secrets_are_unrecoverable_without_any_key_wrap`
  - `tests/auth_vault.rs::auth_cli_manages_multiple_vault_users`

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed. The suite has 320 library tests, 5 vault CLI integration tests, 19 IMAP
integration tests, and the existing control, codec, RPC, and synchronization
adapter tests passing. The real-client test remains ignored by design.

**Known limitation:** `auth user add` grants the new user every account key the
current user can access; use `auth user grant` and `auth user revoke` for
per-account changes. Changing the currently running server user's passphrase
requires a subsequent unlock with the new passphrase. Failed-unlock rate
limiting was formerly tracked as G121, retired after the vault was removed;
cached-content encryption remains out of scope.

**Commit:** `f41a080`.

## G124 — Remove local multi-user support and encrypted credential storage ✅

**Decision links:** D023, D032, D041, D045, D046, D056, D066, D067.

**Acceptance criteria:**
- Local multi-user support is removed from configuration, TOML import/export,
  database models, control requests, CLI arguments, and both GUIs.
- Account records contain no per-account local-user access list.
- Upstream passwords, tokens, and private keys are never encrypted or
  persisted by the project. There is no vault passphrase or secret database
  column.
- `server run` does not prompt for upstream credentials. It prints the
  applicable `auth start` command for active or pending accounts without a
  runtime credential or environment fallback. A running server accepts
  `auth start` and `auth revoke`.
- Secrets remain in process memory only and are cleared when the process exits.
- CLI and GUI help do not advertise removed vault or local-user commands.
- Existing databases migrate without losing accounts, mailboxes, or messages.

**Implementation evidence (2026-12-15, Milestone 27):**
- `src/auth.rs` adds `AuthMethod`, `AuthState`, `CredentialKind`,
  `OAuthMetadata`, `StoredCredential`, and the in-memory `CredentialStore`.
- `src/upstream/credentials.rs` replaces `VaultCredentialProvider` with
  `PromptCredentialProvider`, which resolves from `CredentialStore` and then the
  environment fallback. `EnvironmentCredentialProvider` remains.
- `src/main.rs` activates accounts with environment credentials, prints
  `auth start` commands for accounts still missing credentials, handles
  `auth status|list|start|revoke`, and no longer unlocks a vault.
- `src/control.rs` exposes `SetCredential` and `ClearCredential`; `status`
  reports `credential_available`; previously authenticated rows reset to pending
  at server startup.
- `src/config/settings.rs`, `src/config/accounts_file.rs`,
  `src/database/entities/account.rs`, and `src/database/accounts.rs` no longer
  read or write `local_users`.
- `src/gui/operator.rs`, `src/gui/web.rs`, `src/gui/native.rs`, and
  `src/gui/assets/*` expose account lifecycle plus runtime authentication only.
- `src/vault.rs` and `tests/auth_vault.rs` were deleted; `argon2` and
  `chacha20poly1305` dependencies were removed. The new
  `m20261220_000011_drop_vault_tables` migration drops vault tables.
- Follow-up compatibility work adds local IMAP `AUTHENTICATE PLAIN`
  (`src/server/session.rs`), accepts `IMAPCACHEPROXY_LOCAL_USERNAME` as an alias
  for `IMAPCACHEPROXY_LOCAL_USER` (`src/main.rs`), and prevents non-active
  accounts from being registered for synchronization
  (`AccountLifecycle::synchronizes`, `src/main.rs`).

**Verification:**
- `cargo test`: 326 library tests passed, plus 2 control-plane, 1 GUI, 4
  IMAP codec, 21 IMAP integration, 3 RPC adapter, and 3 sync adapter tests.
  One real-client test was ignored because it requires external clients.
- `cargo check` passed before the test run.
- The GUI integration test verifies account creation, lifecycle, cached-only
  toggling, purge, and that authentication start/revoke correctly report that a
  running server is required.
- IMAP integration tests cover SASL PLAIN continuation, initial response,
  invalid credentials, and malformed responses. A control-plane test verifies
  that startup prints the `auth start` command without prompting.

**Commit:** `b5af0fc` — `feat(G124): replace credential vault with runtime
prompt auth`. Follow-up fixes: `64a6b6e` — `fix(G124): accept local SASL PLAIN
and skip inactive sync`; `28462f1` — `fix(G124): report startup auth commands
instead of prompting`.

**Known limitations:**
- The legacy `accounts.local_users` column remains in the schema for
  compatibility but is unused.
- Runtime credentials must be re-entered after a server restart.
- OAuth device-code enrollment remains CLI-only.

# 15.4 Post-release hardening goals (Milestone 26)

These goals cover post-release hardening and operator tooling. They are not
required for the Milestone 25 exit condition and are not part of the original
G117–G120 request. They are recorded so the remaining security and
compatibility work is explicit.

**Retired identifier G121:** Vault unlock throttling and vault authentication
logging were cancelled by the operator on 2026-12-28 because G124 removed the
vault. G121 was not implemented and its identifier must not be reused. This
does not change the security requirements for current authentication. See the
milestone decision log in `IMPLEMENTATION_PLAN.md` §16.2.

## G122 — Select upstream authentication from server capabilities ✅

**Decision links:** D039.

**Acceptance criteria:**
- `--auth-method auto` selects XOAUTH2 when the server advertises XOAUTH2 or
  OAUTHBEARER and an OAuth refresh token is stored.
- `auto` selects EXTERNAL when a client certificate is configured.
- `auto` selects LOGIN only when the stored credential is a password and
  `LOGINDISABLED` is absent.
- Explicit methods override `auto`; TLS is never downgraded and credentials are
  never sent before TLS.
- Tests cover capability selection, `LOGINDISABLED`, explicit override, and
  missing credentials.

**Implementation evidence (2026-12-15, Milestone 26):**
- `AuthMethod::Auto` and `AuthMethodArg::Auto` persist `auto` in
  `account_auth.auth_method`. `auth start --method auto` infers the concrete
  credential type from the supplied inputs: `--certificate-file` stores a client
  certificate, OAuth endpoint/client flags store an OAuth refresh token, and a
  plain secret stores a password.
- `Vault::auth_method_for_reference` and `Vault::credential_candidates` expose
  the stored method and every credential candidate for an auto account.
  `VaultCredentialProvider` resolves candidates without exposing secrets in
  status output. A failed OAuth refresh falls back to a stored password or
  certificate; a missing candidate returns an authentication error.
- After TLS, `src/upstream/client.rs` issues `CAPABILITY` on the
  unauthenticated connection. `UpstreamCredential::select_auto` uses this
  preference order: client certificate -> `EXTERNAL`; OAuth -> `XOAUTH2` when
  `AUTH=XOAUTH2` or `AUTH=OAUTHBEARER` is advertised; password -> `LOGIN` when
  `LOGINDISABLED` is absent. If OAuth is stored but not advertised, a stored
  password is used as a fallback. No candidate produces an authentication
  error.
- The QRESYNC connection path uses the same discovery and selection logic.
  Explicit methods bypass auto selection and remain operator-controlled.
  Transport security is unchanged; credentials are never sent before TLS.
- `auth revoke` and `auth import` preserve the `auto` method instead of
  replacing it with the concrete secret type.
- Tests:
  - `upstream::client::tests::auto_authentication_uses_password_when_login_is_available`
  - `upstream::client::tests::auto_authentication_uses_oauth_when_advertised`
  - `upstream::client::tests::auto_authentication_refuses_login_when_disabled`
  - `upstream::client::tests::explicit_password_overrides_auto_login_disabled_guard`
  - `upstream::credentials::tests::auto_selection_prefers_client_certificate`
  - `upstream::credentials::tests::auto_selection_accepts_oauthbearer_capability`
  - `upstream::credentials::tests::auto_selection_falls_back_to_password_without_oauth_capability`
  - `upstream::credentials::tests::auto_selection_requires_a_credential`
  - `upstream::credentials::tests::vault_provider_resolves_auto_password_candidates`
  - `upstream::qresync::tests::selects_qresync_with_auto_authentication`
  - `tests/auth_vault.rs::auth_cli_supports_auto_method`

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed. The suite has 330 library tests, 6 vault CLI integration tests, 19 IMAP
integration tests, and the existing control, codec, RPC, and synchronization
adapter tests passing. The real-client test remains ignored by design.

**Known limitation:** Auto password selection uses the IMAP `LOGIN` command.
Password SASL mechanisms such as SCRAM, CRAM-MD5, and PLAIN are not implemented.
OAuth auto selection uses `XOAUTH2`; a server that advertises only
`OAUTHBEARER` is treated as OAuth-capable and is still sent `XOAUTH2`.

**Commit:** `fca72e3` (implementation), `0a52310` (QRESYNC test).

## G123 — Operator web and native GUI for account and auth management ✅

**Decision links:** D065.

**Acceptance criteria:**
- `account gui` and `auth gui` start a loopback-only web GUI; `--native`
  starts a native desktop GUI.
- The web GUI uses a random launch token, `HttpOnly` `SameSite=Strict` cookie,
  required request header, strict CSP, and no external assets.
- The GUI exposes account lifecycle operations and authentication/vault
  operations without duplicating the account or vault model.
- Secrets are never placed in URLs, HTML, JavaScript, browser storage,
  arguments, logs, or persistent GUI state. Unix secret transport uses
  inherited file descriptors.
- OAuth device-code enrollment remains CLI-only; refresh-token and
  client-certificate authentication are available in the GUI.
- Purge requires explicit confirmation. Errors do not disclose secrets.
- Tests cover CLI parsing, web token/header rejection, account and auth API
  operations, and native backend behavior.
- Documentation covers both GUI modes and their security limitations.

**Implementation evidence (2026-12-15, Milestone 26):**
- `account gui` and `auth gui` dispatch through `src/gui/mod.rs::run` to the
  loopback web server in `src/gui/web.rs` or the eframe/egui desktop application
  in `src/gui/native.rs`.
- `src/gui/operator.rs` is the shared backend. It invokes the existing account
  and auth CLI subcommands, parses their JSON output, and returns typed account,
  authentication, vault, and user views. It does not open the database or vault
  directly.
- Secrets and passphrases reach operator subprocesses through inherited Unix
  file descriptors (`--secret-fd`, `--vault-passphrase-fd`, and related flags).
  The backend writes each secret to a pipe and the child reads it; secrets are
  not placed in argv, HTML, JavaScript, browser storage, or logs. Non-Unix
  secret-bearing actions return an explicit error.
- The web GUI binds loopback only, rejects non-loopback addresses, generates a
  256-bit random launch token, sets an `HttpOnly` `SameSite=Strict` cookie,
  requires `X-GUI-Request: 1`, and applies CSP, `Cache-Control: no-store`,
  `Referrer-Policy: no-referrer`, frame denial, and same-origin policies. Assets
  are embedded with `include_str!`; there are no external requests.
- The web UI covers account list/show/add/enable/disable/remove/cached-only and
  confirmed purge; vault status/init/unlock/lock/verify; authentication
  list/start/revoke; and vault-user add/list/remove/grant/revoke/passphrase
  change. The native UI exposes the same operations with the same backend.
- The launch URL is printed for the operator to open; the browser is not
  auto-opened, so the session token is not placed in another process's argv.
  Reloads authenticate with the session cookie.
- Tests:
  - `cli::tests::parses_account_and_auth_gui_commands`
  - `gui::tests::rejects_non_loopback_web_listener`
  - `gui::web::tests::token_comparison_rejects_prefix_and_different_lengths`
  - `gui::web::tests::generated_tokens_are_hex_and_unique`
  - `tests/gui.rs::web_gui_requires_token_and_cookie_and_manages_accounts_and_auth`
- The integration test starts the real binary with a temporary database, checks
  missing-token, missing-cookie, and missing-header rejection, performs account
  add/lifecycle/cached-only/purge, initializes the vault, stores and revokes an
  upstream password, and verifies the resulting snapshot.

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed. The suite has 334 library tests, 6 vault CLI integration tests, 1
control-plane test, 1 GUI integration test, 4 codec smoke tests, 19 IMAP
integration tests, 3 RPC adapter tests, and 3 synchronization adapter tests
passing (371 passed total); the real-client test remains ignored by design.

**Manual verification:** The web GUI was opened in a browser against a temporary
database. The accounts and authentication views rendered, the launch token was
removed from the address bar after load, a reload authenticated with the cookie,
adding an account closed the dialog and refreshed the table, the account
detail view returned account JSON without secret material, and the selected
authentication view survived a reload at `/#auth`.

**Known limitation:** The native window was compiled and its shared backend was
exercised through the web integration test, but the native event loop was not
run in this headless environment; it requires a graphical session. OAuth
device-code enrollment remains CLI-only. Secret-bearing GUI actions require
Unix file-descriptor transport.

**Commit:** `e3ed89a`.

---

## G125 — Dynamic authentication attention and desktop notifications ✅

**Decision links:** D068.

**Acceptance criteria:**
- General notifications are an independent subsystem and never carry secrets.
- Desktop notifications use freedesktop D-Bus where available and fall back to
  logging.
- Each account has an `ask`, `notify`, or `silent` authentication prompt policy
  persisted with non-secret account metadata.
- Startup does not open a prompt; it continues to print `auth start` directions.
- An upstream authentication rejection triggers at most one prompt or
  notification per account during a cooldown and pauses that account's
  synchronization schedule.
- `auth prompt <account>` opens the native authentication view with the account
  preselected and submits through the existing control plane.
- Prompt subprocess arguments and inherited environment contain no upstream
  secret; network and TLS failures do not trigger authentication prompts.
- Tests cover policy persistence, CLI configuration, notification dispatch, and
  hint generation.

**Implementation evidence (2026-12-15, Milestone 28):**
- `src/notifications.rs` defines `Notice`, `NoticeSink`,
  `DesktopNoticeSink`, and `NotificationService`. The desktop sink uses
  `notify-rust`; delivery failures are logged with the notice body. Notices with
  the same deduplication key are suppressed during the service cooldown.
- `src/auth_attention.rs` defines `AuthAttention`,
  `authentication_failed`, `auth_start_hint`, display detection, a ten-minute
  per-account attention cooldown, and non-blocking prompt spawning.
- `AuthAttention` asks the native prompt only when the account policy is `ask`
  and `DISPLAY` or `WAYLAND_DISPLAY` is present. Otherwise it sends a generic
  notification. `silent` logs only.
- The prompt child removes inherited `IMAPCACHEPROXY_PASSWORD_*` variables and
  receives only database, storage, and control-socket paths.
- `src/main.rs` reads the account policy after an upstream
  `Error::Authentication`, marks the account failed, unregisters its scheduler
  entry, and invokes `AuthAttention`. A later control-plane reload re-registers
  the account when a credential is available.
- `AuthPromptMode` is stored in the account settings JSON. `AccountConfig`,
  TOML import/export, `AccountSpec`, and account show expose the policy.
- CLI additions: `account add --auth-prompt`,
  `account auth-prompt <name> --mode`, and `auth prompt <name>`.
- `auth prompt` opens `src/gui/native.rs::run_prompt`, which preselects the
  account in the existing native authentication form and uses `Operator` and
  the control socket.

**Tests added:**
- `notifications::tests::deduplicates_notices_during_cooldown`
- `notifications::tests::backend_failure_is_reported_to_log_and_not_panicked`
- `auth_attention::tests::hints_are_method_specific`
- `auth_attention::tests::display_detection_accepts_either_display_variable`
- `auth_attention::tests::notify_policy_sends_a_generic_notice`
- `tests/control_plane.rs::account_auth_prompt_policy_is_configurable`
- `database::accounts::tests::account_configs_round_trip_policy` now covers
  policy persistence and update.

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed. The suite has 331 library tests, 3 control-plane tests, 1 GUI test, 4
codec smoke tests, 21 IMAP integration tests, 3 RPC adapter tests, and 3
synchronization adapter tests passing (366 passed total). The real-client test
remains ignored by design.

**Known limitations:** The native prompt event loop was not run in the
headless testing environment; the command path and GUI backend compile, and the
shared operator backend is covered by existing GUI tests. Desktop notification
delivery depends on a freedesktop notification daemon in the operator session.

**Commit:** `ea57399`.

---

## G126 — Fix account namespace roots, hierarchy delimiters, and Exchange special-use ✅

**Decision links:** D007, D024, D069.

**Acceptance criteria:**
- `LIST "" "%"` returns one non-selectable `<account>` root per account with
  `\Noselect` and `\HasChildren`.
- `LIST "" "*"` returns the account root and account-scoped mailbox children.
- Upstream delimiters such as `.` are translated to local `/`; literal `/` and
  `%` in remote names round-trip through `%2F` and `%25`.
- Missing intermediate hierarchy nodes are synthesized with `\Noselect` and
  `\HasChildren`; real parents advertise `\HasChildren`.
- Upstream discovery skips a mailbox whose canonical local path is already
  claimed, reports it in `DiscoveryReport.conflicts`, and preserves the existing
  mailbox and cached content.
- Upstream RFC 6154 special-use attributes are persisted with mailbox state and
  emitted by local `LIST`.
- Localized Sent names, including Exchange's `Gesendete Elemente` and
  `Éléments envoyés`, receive `\Sent` when upstream omits the attribute.
- Existing mailbox attribute JSON remains readable without a migration.
- Regression tests cover `%` roots, nested hierarchy discovery, delimiter
  translation, escaped names, localized Sent fallback, and upstream special-use
  parsing.

**Implementation evidence (2026-12-15):**
- `src/mailbox/namespace.rs` translates upstream delimiters to `/` and
  percent-encodes literal `/` and `%`; `remote_mailbox_name` reverses the
  mapping for rename and upstream operations.
- `src/server/session.rs::list` synthesizes missing account and intermediate
  ancestor nodes and marks real parents with `\HasChildren`.
- `MailboxService::ensure_local_name_available` rejects local `CREATE` and
  `RENAME` requests whose canonical local name collides with another mailbox,
  including an upstream hierarchy translated from a different delimiter.
- `src/upstream/discovery.rs` checks each discovered mailbox against existing
  canonical names, skips conflicts, logs a warning, and records
  `DiscoveryConflict` entries in `DiscoveryReport.conflicts`.
- `MailboxAttributes` in `src/mailbox/model.rs` stores
  `special_use: Option<SpecialUse>`.
- `src/upstream/client.rs::list_mailboxes` maps `NameAttribute::{All, Archive,
  Drafts, Flagged, Junk, Sent, Trash}` into `SpecialUse`.
- `format_mailbox_attributes` prefers the stored upstream special-use value and
  falls back to a normalized localized-name match.
- Mailbox attributes are serialized as JSON with `#[serde(default)]`; old rows
  deserialize with `special_use = None`.

**Tests added/modified:**
- `server::session::tests::list_patterns_support_star_and_percent`
- `server::session::tests::special_use_names_are_case_insensitive_and_localized`
- `upstream::client::tests::list_mailboxes_preserves_special_use_attributes`
- `tests/imap_integration.rs::list_exposes_account_root_and_exchange_special_use`
- `tests/imap_integration.rs::upstream_hierarchy_delimiters_translate_to_local_slashes`
- `tests/imap_integration.rs::create_rejects_collision_with_translated_upstream_name`
- `upstream::discovery::tests::skips_and_reports_upstream_mailbox_with_conflicting_local_path`
- `mailbox::namespace` unit tests for translation, escaping, and round-trips

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed. The suite has 337 library tests, 3 control-plane tests, 1 GUI test, 4
codec smoke tests, 24 IMAP integration tests, 3 RPC adapter tests, and 3
synchronization adapter tests passing (375 passed total). The real-client test
remains ignored by design.

**Known limitation:** A client that displays only full mailbox names rather
than a hierarchy tree will still show `<account>/<mailbox>` as a flat name. The
server supplies the standard account and synthetic ancestor nodes for
hierarchy-aware clients. Mailbox names containing `%2F` or `%25` are escaped
local representations, not raw upstream names. Local `CREATE` and `RENAME`
reject canonical-name collisions. Upstream discovery skips and reports a
newly colliding name while preserving the existing mailbox; an operator must
rename or remove the conflicting mailbox before the upstream mailbox can be
exposed.

**Commit:** `6180109`; delimiter follow-up commit recorded below.

**Follow-up commit:** `8bab927`; collision guard `beed8a7`; discovery conflict reporting `f090ca6`.

---


## G127 — Fix proactive authentication startup, notifications, sync recovery, and client namespace discovery ✅

**Decision links:** D007, D024, D068, D070.

**Acceptance criteria:**
- After the control socket and local listener are ready, every active or pending
  account without a runtime credential applies its `auth_prompt` policy instead
  of only printing a hint.
- `ask` opens the native prompt when a graphical display is available; without a
  display it falls back to a notification. `notify` sends a notification and
  `silent` logs the `auth start` command.
- A successful server start emits one best-effort general D-Bus notification
  containing the local listener address, independent of launch method.
- The local IMAP server advertises and implements RFC 2342 `NAMESPACE`, returning
  one `<account>/` personal namespace per accessible account.
- `LIST "" "%"`, `LIST "" "*"`, and `LIST "<account>/" "%"` expose the account
  root and account-scoped mailboxes consistently for hierarchical clients.
- A transient upstream network failure such as `Broken pipe` is retried once
  with a fresh connection; authentication and TLS failures are not retried.
- Tests cover startup policy dispatch, general notification dispatch, NAMESPACE
  output, LIST hierarchy traversal, and transient retry classification.

**Implementation evidence (2026-12-15):**
- `src/auth_attention.rs` adds a shared attention path for missing credentials
  and rejected authentication, plus a general notification entry point for
  server startup.
- `src/main.rs` applies missing-credential attention after the control socket
  and listener are ready and emits the startup notice.
- `src/server/session.rs` implements `NAMESPACE`, advertises it, and emits
  `* LSUB` responses for `LSUB` while sharing account hierarchy synthesis.
- `src/upstream/sync.rs` retries transient network failures once with a fresh
  upstream connection and adds operation context to network errors.
- `src/upstream/test_server.rs` can close a connection once after login to test
  retry behavior.
- Tests: `auth_attention::tests::missing_credential_uses_the_account_policy`,
  `auth_attention::tests::startup_notice_is_generic_and_independent_of_account_policy`,
  `upstream::sync::tests::transient_network_failures_are_retryable_but_auth_failures_are_not`,
  `upstream::sync::tests::transient_connection_close_is_retried_with_a_fresh_connection`,
  `tests/imap_integration.rs::namespace_and_hierarchical_list_expose_account_tree`,
  and `tests/control_plane.rs::startup_reports_auth_command_without_prompting`.
- Validation: `cargo fmt --check`, `cargo check`,
  `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
  passed with 341 library tests, 3 control-plane tests, 1 GUI test, 4 codec
  tests, 25 IMAP integration tests, 3 RPC adapter tests, and 3 sync adapter
  tests; the real-client test remains ignored by design.

**Commit:** `3313d62`; merge commit `e372eb1`.

## G128 — Fix large-UID mailbox listing and authentication prompt presentation ✅ Achieved

**Reopened (2026-12-15):** The large-UID parser and prompt changes are
implemented, but the operator reported that Sent Items still showed no message
list. Follow-up G129 found that a mailbox-specific synchronization failure
aborted the rest of the account pass.

**Operator confirmation (2026-12-28):** Sent Items now shows the proper
messages. The operator confirmed G128 is complete.

**Decision links:** D071.

**Acceptance criteria:**
- `UID FETCH 1:*` and sequence sets with large UID values are accepted without
  expanding every value or applying a 100,000-element limit.
- Mailboxes with messages but no unread messages, including Sent Items, expose
  their messages to local clients.
- `SELECT` and `STATUS` report `UIDNEXT` greater than the highest locally stored
  UID for the mailbox generation.
- The native authentication prompt is borderless, centered on the active
  monitor, fixed at a medium size, and dismissible with Close or Escape.
- Tests cover large-UID Sent Items selection and open-range UID FETCH.
- Validation passes formatting, check, clippy, and the full test suite.

**Implementation evidence (2026-12-15):**
- `src/server/command.rs` replaces the expanding sequence-set parser with
  `SequenceSet`, which stores normalized ranges and tests large `1:*` ranges.
- `src/server/session.rs` uses `SequenceSet` for FETCH, STORE, COPY/MOVE,
  EXPUNGE, and SEARCH UID ranges.
- `src/service.rs` derives `UIDNEXT` as at least `max_uid + 1`.
- `src/gui/native.rs` makes the authentication prompt borderless, fixed at
  640×520, centered with `ViewportCommand::center_on_screen`, and dismissible
  with Close or Escape.
- Test: `tests/imap_integration.rs::uid_fetch_open_range_lists_messages_with_large_uids`.
- Validation: `cargo fmt --check`, `cargo check --all-targets`,
  `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
  passed with 342 library tests, 26 IMAP integration tests, and all other
  configured test targets passing.

**Commit:** `3e841e4`; merge commit `b849e5b`.

## G129 — Isolate mailbox synchronization failures ✅

**Reopened (2026-12-15):** The operator still reported empty message lists for
Sent Items, Junk E-Mails, and every mailbox except INBOX and Drafts. G130 added
per-mailbox diagnostics. The next `sync status --json` identified `INBOX/data`
failing with `Broken pipe` while every later mailbox remained `NeverSynced`;
G131 then added reconnect-and-continue for that network failure.

**Decision links:** D072.

**Acceptance criteria:**
- A mailbox that cannot be examined during discovery does not discard the
  account's other discovered mailboxes.
- A mailbox that fails during synchronization is marked failed, and later
  mailboxes still synchronize.
- Mailbox failures are logged and included in the account-level result.
- Authentication and TLS failures still stop the account pass; mailbox-level
  network failures are handled by G131.
- Tests cover discovery after an `EXAMINE` failure and synchronization of later
  mailboxes after an earlier mailbox fails.

**Implementation evidence (2026-12-15):**
- `src/upstream/client.rs` keeps a mailbox whose `EXAMINE` fails with a
  non-account-wide error and continues listing the remaining mailboxes.
- `src/upstream/sync.rs` persists the failed mailbox state, logs the error,
  continues with later mailboxes, and returns an aggregated protocol error after
  the pass.
- `src/database/mailboxes.rs` preserves an existing mailbox's UIDVALIDITY,
  UIDNEXT, and HIGHESTMODSEQ when discovery has no replacement value because
  `EXAMINE` failed, so a temporary failure cannot erase the cached generation.
- `src/upstream/test_server.rs` supports injecting `EXAMINE` failures for a
  named mailbox and parses quoted mailbox names containing spaces.
- Tests:
  `upstream::client::tests::list_mailboxes_continues_after_one_examine_failure`,
  `upstream::sync::tests::one_mailbox_failure_does_not_stop_later_mailboxes`,
  and
  `database::tests::missing_examine_state_preserves_existing_mailbox_generation`.
- Validation: `cargo fmt --check`, `cargo check --all-targets`,
  `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
  passed with 345 library tests, 26 IMAP integration tests, and all other
  configured test targets passing.

**Commit:** `1350377`; merge commit `adcaeed`.

## G130 — Desktop notification and per-mailbox synchronization diagnostics ✅

**Decision links:** D068, D072.

**Acceptance criteria:**
- `server notify-test` sends one desktop notification and reports the exact
  backend error when delivery fails, including a missing session-bus address.
- A failed notification does not start the deduplication cooldown, and startup
  notification delivery retries briefly.
- `sync status` reports every mailbox's synchronization status, UIDVALIDITY,
  UIDNEXT, known message count, cached message count, and last error.
- An exact Claws Mail envelope FETCH request returns the requested headers for a
  non-INBOX mailbox.
- Validation passes formatting, check, clippy, and the full test suite.

**Implementation evidence (2026-12-15):**
- `src/cli.rs` and `src/main.rs` add `server notify-test`, which sends through
  `DesktopNoticeSink` and prints the backend error.
- `src/notifications.rs` starts the deduplication cooldown only after successful
  delivery; `src/auth_attention.rs` retries a failed startup notification three
  times at two-second intervals.
- `src/database/health.rs` adds `MailboxHealth` with UID state, message counts,
  synchronization status, and the persisted last error.
- `src/main.rs` includes per-mailbox details in `sync status` text and JSON.
- Test:
  `tests/imap_integration.rs::claws_envelope_fetch_lists_a_non_inbox_mailbox`
  issues Claws Mail's exact `UID FETCH 1:* (UID FLAGS RFC822.SIZE
  BODY.PEEK[HEADER.FIELDS (...)])` request.
- Validation: `cargo fmt --check`, `cargo check --all-targets`,
  `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
  passed with 346 library tests, 27 IMAP integration tests, and all other
  configured test targets passing.

**Commit:** `98c5a51`.

## G131 — Reconnect and continue after a per-mailbox network failure ✅

**Decision links:** D072.

**Acceptance criteria:**
- A mailbox that loses the upstream connection is retried once on a fresh
  connection.
- If the retry also fails, that mailbox is marked failed and later mailboxes
  synchronize on a fresh connection.
- Authentication and TLS failures still stop the account pass.
- A regression test forces a disconnect in an early mailbox and verifies that
  later mailboxes receive metadata.

**Implementation evidence (2026-12-15):**
- `src/upstream/sync.rs` reconnects after a mailbox-level `Error::Network`,
  retries that mailbox once, then reconnects again and continues if the retry
  fails.
- `src/upstream/test_server.rs` adds `close_on_fetch_mailboxes` so a test can
  drop the connection only while a named mailbox is selected.
- Tests:
  `src/upstream/sync.rs::transient_mailbox_disconnect_is_retried_on_a_fresh_connection`
  verifies one disconnect is retried successfully, and
  `src/upstream/sync.rs::network_failure_in_one_mailbox_reconnects_and_syncs_later_mailboxes`
  forces `Broken` to lose the connection repeatedly and verifies `INBOX` and
  `Later` synchronize and contain metadata.
- Validation: `cargo fmt --check`, `cargo check --all-targets`,
  `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
  passed with 348 library tests, 27 IMAP integration tests, and all other
  configured test targets passing.

**Commit:** `4f917f4`.

## G132 — Manual synchronization and scheduler visibility ✅

**Decision links:** D073.

**Acceptance criteria:**
- `server status` reports scheduler liveness, registered accounts, queued jobs,
  and active jobs.
- `sync status` reports the per-account credential state and scheduler state
  when the server is running.
- `sync run [--account NAME]` queues an immediate synchronization pass and
  reports whether it was queued or already running.
- A missing scheduler or missing credential produces an actionable error.
- Startup prints a warning when synchronization is idle because no credential is
  available, or when TLS initialization disables synchronization.

**Implementation evidence (2026-12-15):**
- `src/control.rs` adds `SyncNow`, scheduler counters in `ControlStatus`, and
  `SyncRequestStatus`.
- `src/upstream/scheduler.rs` exposes `active_jobs`.
- `src/cli.rs` adds `sync run` with an optional `--account` filter.
- `src/main.rs` implements the command, enriches `sync status`, expands
  `server status`, and prints startup warnings for idle or disabled
  synchronization.
- Tests:
  `control::tests::manual_sync_queues_a_job_and_reports_scheduler_state`,
  `control::tests::manual_sync_reports_missing_scheduler_or_credential`, and
  `cli::tests::parses_sync_run_with_account_filter`.
- Validation: `cargo fmt --check`, `cargo check --all-targets`,
  `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
  passed with 351 library tests, 27 IMAP integration tests, and all other
  configured test targets passing.

**Commit:** `3cf821e`.

## G133 — Bounded synchronization jobs ✅

**Decision links:** D074.

**Acceptance criteria:**
- A scheduler job has a hard execution limit.
- A timed-out job is recorded as failed, cleared from the active set, and does
  not block queued jobs.
- A hung first attempt does not prevent a later attempt from running.

**Implementation evidence (2026-12-15):**
- `SchedulerConfig.job_timeout` defaults to ten minutes.
- `src/sync/runtime.rs::run_scheduler` wraps each job in `tokio::time::timeout`,
  records a failure on expiry, invokes an `on_timeout` observer, and continues
  the queue.
- `src/main.rs` reports the timeout through `AuthAttention` as a
  synchronization failure.
- Test: `sync::runtime::tests::hung_job_is_abandoned_and_later_attempts_run`
  verifies the timeout observer and that later attempts run.
- This explains the operator's `active_jobs: 1` with unchanged mailbox state:
  the active job never returned, so later jobs could not run.

**Commit:** `852973a`.

## G134 — Client-login authentication prompt and prompt UX ✅

**Decision links:** D075.

**Acceptance criteria:**
- A local IMAP client login checks accessible accounts for a runtime credential.
- A missing credential applies the account `auth_prompt` policy.
- The native prompt requests focus, focuses the secret field, submits on Enter,
  keeps errors visible, and closes after successful authentication.
- Prompt cooldown starts only after the prompt process starts successfully.

**Implementation evidence (2026-12-15):**
- `src/server/mod.rs::bind_with_attention` passes `AuthAttention` to sessions
  without changing the existing `bind` API used by tests.
- `src/server/session.rs::finish_authentication` triggers
  `authentication_required_if_missing` after successful local login.
- `src/auth_attention.rs` checks the credential provider before prompting and
  only marks the cooldown after a successful spawn.
- `src/gui/native.rs` adds viewport focus, secret-field focus, Enter submission,
  and automatic close on success.
- Test:
  `auth_attention::tests::client_login_only_prompts_when_the_credential_is_missing`.

**Commit:** `852973a`.

## G135 — Lifetime synchronization notifications ✅

**Decision links:** D076.

**Acceptance criteria:**
- Newly discovered messages produce a notification.
- Non-authentication synchronization failures produce a notification.
- Repeated failure notices are deduplicated per account.
- `silent` accounts emit no synchronization notifications.

**Implementation evidence (2026-12-15):**
- `src/auth_attention.rs` adds `synchronization_discovered`,
  `synchronization_failed`, and separate deduplicated/unkeyed dispatch.
- `src/main.rs` reports both outcomes from the scheduler closure.
- Tests:
  `auth_attention::tests::synchronization_events_are_notified_during_the_server_lifetime`
  and `auth_attention::tests::silent_policy_suppresses_synchronization_notifications`.
- Validation: 355 library tests, 27 IMAP integration tests, `cargo fmt`,
  `cargo check`, and `cargo clippy -D warnings` passed.

**Commit:** `852973a`.

## G136 — Credential status feedback and reliable prompt focus ✅

**Decision links:** D077.

**Acceptance criteria:**
- Supplying a credential logs and notifies that it was stored, without claiming
  upstream acceptance.
- The first successful synchronization after storage logs and notifies upstream
  acceptance.
- An upstream rejection logs and notifies the failure, respecting `silent`.
- `auth start` prints stored/pending status rather than claiming authentication
  succeeded.
- The native prompt keeps requesting window and secret-field focus until the
  field has focus or a two-second attempt budget expires.
- The auth page opened by `gui --page auth` also focuses the secret field.

**Implementation evidence (2026-12-15):**
- `src/auth_attention.rs` adds `credential_stored`,
  `credential_store_failed`, `synchronization_succeeded`, and pending
  authentication state.
- `src/control.rs` reports credential storage success/failure through
  `AuthAttention`; `ControlRuntimeConfig` accepts the optional attention
  context.
- `src/main.rs` reports synchronization success to `AuthAttention` and updates
  `auth start` text/JSON to `stored` with `upstream_verification: pending`.
- `src/gui/native.rs` retries viewport and password focus for up to 120 frames
  and focuses the auth page.
- Tests:
  `auth_attention::tests::credential_and_upstream_status_are_notified`.
- Validation: 356 library tests, 27 IMAP integration tests, `cargo fmt`,
  `cargo check`, and `cargo clippy -D warnings` passed.

**Commit:** `881e5b8`.

## G137 — Fair mailbox synchronization and single-account prompt ✅

**Decision links:** D078, D079.

**Acceptance criteria:**
- Mailboxes are attempted by least-recent attempt; INBOX is last within the
  same attempt bucket.
- Each mailbox has a 60-second time slice; a timeout records that mailbox as
  failed and reconnects before the next mailbox.
- Partial mailbox failures return an account report with `failed_mailboxes`
  instead of discarding successful mailbox work.
- The first successful synchronization logs each mailbox and its message count.
- The one-shot prompt preserves the requested account, shows the configured
  method read-only, renders only method-relevant fields, and does not show
  account or method selectors.
- The prompt window is compact and still focuses the secret field.

**Implementation evidence (2026-12-15):**
- `src/upstream/sync.rs`: `DEFAULT_MAILBOX_TIMEOUT`,
  `AccountSyncContext::with_mailbox_timeout`, `sync_mailbox_bounded`,
  `order_mailboxes_for_sync`, `AccountSyncReport.failed_mailboxes`, and
  mailbox success logging.
- `src/main.rs` reports partial mailbox failures while retaining upstream
  authentication success.
- `src/gui/native.rs`: `render_prompt_auth`, `focus_secret_field`,
  `auth_method_label`, prompt account preservation in `ensure_selections`, and
  compact 440x300 prompt window.
- Tests:
  `upstream::sync::tests::mailbox_order_rotates_away_from_the_last_attempted_mailbox`,
  `one_mailbox_failure_does_not_stop_later_mailboxes`, and
  `network_failure_in_one_mailbox_reconnects_and_syncs_later_mailboxes`.
- Validation: 357 library tests, 27 IMAP integration tests, `cargo fmt`,
  `cargo check`, and `cargo clippy -D warnings` passed.

**Branch:** `feature/G137-mailbox-fairness-prompt`.
**Commit:** b6934dd.

## G138 — Client-demand mailbox synchronization ✅ Achieved

**Decision links:** D080.

**Acceptance criteria:**
- A client `SELECT`/`EXAMINE`/`STATUS` of a mailbox registers demand for that
  mailbox without blocking the client command.
- Demanded mailboxes run before rotation-only mailboxes, newest demand first;
  rotation and the 60-second slice still apply to non-demanded mailboxes.
- With a free upstream connection slot (within the account connection limit),
  the demanded mailbox syncs in parallel on its own connection.
- With no free slot, the running pass preempts the current mailbox at the next
  safe boundary (partial metadata retained, not recorded as failed) and runs
  the demanded mailbox next.
- Repeated demand for one mailbox coalesces; a claimed demand is never lost
  or run twice.

**Implementation detail:**

- Demand registry in `src/upstream/scheduler.rs`: coalesced
  `(account, mailbox) -> sequence` entries (newest stamp wins), a `watch`
  sequence channel to wake workers, `claim_demand`/`clear_demand` exactly-once
  semantics (a newer request during a claim re-queues), newest-first peek
  ordering, and per-account clearing on unregister.
- In-pass behavior in `src/upstream/sync.rs`: demanded mailboxes sort ahead
  of fair rotation and are re-checked before each mailbox; while a mailbox
  runs, newer demand for the same account cancels it at the next safe
  boundary (`MailboxBounded::Preempted`) — the session is reconnected, the
  mailbox is reported in `AccountSyncReport::preempted_mailboxes` (not
  failed), its partial metadata stays, and it is re-queued at the back. The
  bounded future keeps polling the same work across unrelated demand wakes
  for other accounts instead of restarting it.
- Parallel path: `sync_demanded_mailbox` syncs one demanded mailbox on its
  own connection when `ConnectionLimiter::try_acquire` finds a free slot
  within the account connection limit, and declines otherwise (the running
  pass then preempts). `run_demand_worker` in `src/sync/runtime.rs` claims
  demand until shutdown; a failed demand is dropped so a broken mailbox
  cannot spin the worker.
- Wiring in `src/main.rs`: account passes run through
  `sync_configured_accounts_with_scheduler` with the same scheduler the
  demand worker and the IMAP listener share. `SELECT`/`EXAMINE`/`STATUS`
  in `src/server/session.rs` register demand as a non-blocking hint; local-only
  mailboxes are skipped.
- Tests: `demanded_mailbox_runs_before_rotation_mailboxes`,
  `newer_demand_preempts_a_running_mailbox` (test server delays the FETCH of
  the running mailbox; the demanded mailbox still syncs and the preempted one
  is retried to completion), `parallel_demand_uses_a_free_connection_slot`,
  `select_and_status_register_sync_demand`, `demand_worker_claims_each_demand_once`,
  `demand_is_newest_first_coalesced_and_claimed_once`, and
  `try_acquire_fails_fast_at_the_limit`.

**Validation:** `cargo fmt --check`, `cargo check`, `cargo clippy
--all-targets --all-features -- -D warnings`, and `cargo test` passed
(see the G138 commit for the exact counts).

**Branch:** `feature/G138-client-demand-sync`.

## G139 — Demand survives a full connection limit ✅ Achieved

**Decision links:** D081.

**Acceptance criteria:**
- A demanded mailbox that cannot obtain a parallel connection slot stays
  pending instead of being discarded.
- The running pass observes that pending demand, preempts the current mailbox,
  and claims the demanded mailbox when it starts.
- A claimed demand is cleared exactly once when the mailbox completes, fails,
  or is preempted.
- A newer request arriving during a claim is not overwritten by a requeue.

**Implementation evidence (2026-12-15):**
- `src/upstream/scheduler.rs`: `claim_mailbox_demand` and `requeue_demand`.
  Requeue preserves a newer pending sequence and wakes the demand watch.
- `src/sync/runtime.rs`: the demand worker requeues on `Ok(false)` and waits
  100 ms so the running pass can preempt; it clears only on success or failure.
- `src/upstream/sync.rs`: the account pass claims a demanded mailbox before it
  starts, clears the claim on every exit path, and therefore stops the parallel
  worker from running the same demand twice.
- Tests: `requeued_demand_stays_visible_and_keeps_newer_requests` and
  `demand_worker_requeues_when_no_connection_slot_is_free`.
- Validation: `cargo fmt --check`, `cargo check`, `cargo clippy
  --all-targets --all-features -- -D warnings`, and `cargo test` passed.

**Branch:** `feature/G139-demand-requeue`.
**Commit:** ea47fa9.

## G140 — SELECT distinguishes an unsynchronized mailbox from an empty one ✅ Achieved

**Decision links:** D082.

**Acceptance criteria:**
- Discovery-only UIDVALIDITY must not make a never-synchronized mailbox look
  like a completed empty mailbox.
- `SELECT`/`EXAMINE` waits a bounded interval for a never-synchronized, locally
  empty mailbox.
- If synchronization still has not completed, the command returns an explicit
  `NO [UNAVAILABLE]` response with the last error.
- A mailbox that completed an empty synchronization still returns `0 EXISTS`.
- `STATUS` remains non-blocking.

**Implementation evidence (2026-12-15):**
- `src/server/session.rs`: `await_sync_demand` waits up to ten seconds;
  `select` checks `last_successful`, local message count, and the stored last
  error before returning an unavailable response.
- `src/upstream/scheduler.rs`: `has_pending_mailbox_demand` observes both
  pending and claimed demand.
- Test: `select_reports_an_unsynchronized_mailbox_instead_of_an_empty_one`.
- Validation: `cargo fmt --check`, `cargo check`, `cargo clippy
  --all-targets --all-features -- -D warnings`, and `cargo test` passed.

**Branch:** `feature/G140-select-unsynchronized`.
**Commit:** 280a4e9.

## G141 — Demand shows recent messages and does not collide with pass writes ✅ Achieved

**Decision links:** D083.

**Acceptance criteria:**
- A demanded mailbox gets a longer slice than background rotation.
- A demanded mailbox fetches newest UIDs first, so recent messages appear even
  when the mailbox backlog outlives the slice.
- The account pass does not synchronize a mailbox already claimed by the demand
  worker.
- SQLite write contention does not abort the account pass after five seconds.
- Existing `database is locked` conditions are retried by SQLite's busy timeout.

**Implementation evidence (2026-12-15):**
- `src/upstream/sync.rs`: `DEMAND_MAILBOX_TIMEOUT` (600 seconds),
  `AccountSyncContext::with_newest_first`, newest-first metadata chunks, and
  pass-side skip for a claimed mailbox.
- `src/upstream/scheduler.rs`: `is_mailbox_claimed`.
- `src/database/mod.rs`: SQLite busy timeout raised from five to sixty seconds;
  WAL remains enabled.
- Validation: `cargo fmt --check`, `cargo check`, `cargo clippy
  --all-targets --all-features -- -D warnings`, and `cargo test` passed.

**Branch:** `feature/G141-demand-freshness-locks`.
**Commit:** b6afadf.

## G142 — Share per-user configuration across commands ✅ Achieved

**Decision links:** D084. **Milestone:** 37.

**Acceptance criteria:**
- Automatically load `~/.config/imapcacheproxy/config.toml` unless
  `--config-file` selects another file.
- Explicit CLI paths override TOML; absent paths use the legacy pair if the
  working directory contains the legacy database, otherwise the home cache pair.
- Server, account, health, sync, and GUI commands use consistent configuration.
- TOML sets the local IMAP `user`, not passwords. Environment login overrides
  remain supported.
- Tests cover precedence, both fallback locations, and shared command behavior.

**Follow-up:** `--data DIR` sets both paths unless individually overridden.

**Implementation:** `src/cli.rs` resolves the per-user or explicit TOML file,
CLI overrides, and legacy/home path pair. `src/config/file.rs` parses the local
username and path aliases. Account listing, health, and GUI subprocesses use the
shared settings; the server retains environment-based local passwords.

**Tests:** `tests/control_plane.rs` covers shared settings, CLI overrides,
local username at startup, both fallback locations, and invalid TOML handling
without printing file contents. `cargo fmt --check`, `cargo check --offline`,
strict `cargo clippy --offline --all-targets --all-features -- -D warnings`, and
`cargo test --offline` passed (412 passed; one opt-in real-client test ignored).

**Branch:** `feature/G142-user-config`.
**Implementation commit:** `762203e`.

## G143 — Use upstream passwords without a runtime cache ✅ Achieved

**Decision links:** D085, D086, D089, D090. **Milestone:** 38.

**Status:** ✅ Achieved (2026-12-28). The foundations below were merged
earlier; the one-use submission, Secret Service write and revoke paths, pooled
session invalidation, and post-login status reporting complete the goal.

**Acceptance criteria:** An upstream password is obtained from Secret Service
or supplied through the existing authentication prompt. It is never retained
for future connections. Secret Service writes require operator consent and
successful upstream authentication. Without a saved password, cached mail
remains available when a new connection requires authentication. Local IMAP
login, OAuth, and client-certificate handling are out of scope.

**Implementation:** `src/control.rs` verifies a password or auto-password with
one `ImapUpstream::connect_with_credential` login and adopts the authenticated
session instead of inserting it into `CredentialStore`. `src/upstream/session_pool.rs`
binds pools to the account endpoint, marks adopted sessions authenticated,
counts idle, leased, and auxiliary QRESYNC connections against the limit, and
invalidates sessions on endpoint, method, limit, revoke, removal, shutdown, and
uncertain state. `src/upstream/credentials.rs` removes password and auto-password
entries on first lookup; availability checks do not consume or prompt, and a
rejected credential is withheld until new credentials are supplied.
`src/upstream/sync.rs` runs scheduled, demanded, and QRESYNC work through the
pool, reusing an authenticated session after the password is gone. `auth start
--save-password` stores in Secret Service only after successful login, `auth
revoke` deletes the saved password and reports failure, and status exposes
`credential_available`, `saved_password`, and warnings without secrets.

**Tests:** `one_use_password_is_verified_and_never_stored` covers verification,
session adoption, absence from `CredentialStore`, scheduler registration, and
revocation. `pooled_sync_reuses_session_after_password_removal` and
`reused_session_synchronizes_again_without_password` cover reuse after
disposal. `one_use_password_is_consumed_by_the_first_lookup`,
`rejected_credential_is_not_offered_again_until_invalidated`, and
`adopted_session_marks_the_reference_authenticated_until_endpoint_changes`
cover the provider and pool invariants. `reserved_slots_count_against_the_connection_limit`
covers auxiliary connection accounting.

**Validation (2026-12-28):** `cargo fmt --check`, `cargo check --all-targets`,
strict `cargo clippy --all-targets --all-features -- -D warnings`, and
`cargo test` passed (433 passed; one opt-in real-client test ignored). A real
desktop Secret Service instance was not available; the loopback provider and
consent/failure tests remain supplementary evidence for that environment. The
consent-reporting follow-up was re-validated in a sandbox without X11
development packages, using the documented
`IMAPCACHEPROXY_GUI_SYSTEM_LIBS=1` build switch: `cargo fmt --check`,
`cargo check --all-targets`, strict Clippy, and `cargo test` passed (434
passing tests, including the new `auth_result_reports_saved_password_state`).

**Operator consent reporting (D089):** `auth start --json` includes
`password_saved` and `warnings`. `src/gui/native.rs` and
`src/gui/assets/app.js` report whether the password was saved and repeat a save
warning, so a checked save option that fails is visible instead of being
reported as plain success.

**Save question after verification (D090, 2026-12-29):** the save decision is
asked after the login instead of in advance. `ControlStatus.save_password_offer`
is set when a verified password is not stored yet, and
`AccountStatus.password_stored` reports the keyring state.
`ControlRequest::SavePassword` writes an already verified password, refusing
methods without a password and accounts without a verified login, and keeps the
adopted session. `auth start` asks
`Save this password in the system keyring for account <name>? [y/N]` on a
terminal, `--save-password` saves without asking, `--no-save-password`
suppresses the offer, and JSON output reports `save_password_offer` instead of
prompting. `auth save-password <account>` stores a verified password without
another login. The native GUI shows the question inline after verification and
the web GUI uses a confirmation dialog; both then call `auth save-password` and
report the outcome. Tests: `verified_password_can_be_saved_after_login`,
`save_password_requires_a_verified_login`,
`save_password_reports_keyring_failure`, `save_result_reports_keyring_outcome`,
and a `/api/auth/save-password` route check in `tests/gui.rs`.

**Interface wording (D090, revised by G152/D098):** the native prompt and
operator views no longer claim that a password is unconditionally held in
server memory. They state that the password is used for the login, is not
retained by default, may be retained only when `secret_memory_ttl_seconds` is
configured, and is saved only with explicit approval. `REQUIREMENTS.md` §11.2 rule 3 records the same exemption for the
G143 password path.

**Validation (2026-12-29):** `cargo fmt --check`, strict
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed (438 passed; one opt-in real-client test ignored). The sandbox still has
no live desktop Secret Service, so the keyring paths remain covered by the
in-memory vault used in `src/control.rs` tests.

**Security review:** the change introduces no new cryptographic construction or
on-disk credential format. Password material stays transient, Secret Service is
written only after explicit consent and upstream acceptance, and logs, status,
and errors omit secrets, consistent with `AGENTS.md` §8.

**Branch:** `feature/G143-no-cache-credentials`, `feature/G143-one-use-passwords`.
**Implementation commit:** `1b68a6d`; post-verification save offer added on
`agent/master` after `50405a3`.

## G144 — Guix-compatible native GUI library discovery ✅ Achieved

**Decision links:** D065, D087, D088. **Milestone:** 39. **Dependencies:** G123.
**Requirements/design:** `REQUIREMENTS.md` §4.6; `DESIGN.md` §10.5.

**Goal:** Provide build-time support for packaging the native operator GUI and
one-shot authentication prompt with declared Guix graphical library inputs,
without requiring users to set a runtime library search path manually.

**Acceptance criteria:**
- Inspect the actual eframe/winit/glutin dependency versions and features,
  including X11, Wayland, keyboard and graphics libraries loaded dynamically.
  Determine which libraries need direct linking, embedded lookup paths, or
  package integration; do not assume a winit feature disables every `dlopen`.
- Implement a documented, reproducible build configuration that exposes the
  necessary runtime libraries through Guix package inputs and preserves existing
  native GUI and prompt behavior. Keep other platforms and the web GUI working.
- Build a representative Guix package with its declared inputs; inspect its
  closure and runtime library resolution. Launch both the native operator GUI
  and authentication prompt on supported X11 and Wayland sessions without a
  manually configured library search path. Record unavailable environments and
  backend-specific limitations rather than claiming unverified support.
- Run applicable build and regression checks and document package inputs,
  build options, deployment behavior, and limitations. Preserve credential and
  authentication handling.

**Status:** `✅ Achieved`. The build configuration is implemented, verified on
Debian with a simulated package prefix, and confirmed by the operator against a
real Guix package build on 2026-12-28.

**Implementation:** `build.rs` pins the libraries on every Linux target by
default. `build/gui_libs.rs` supplies the twelve pkg-config modules covering
every library the eframe/winit/glutin stack opens with `dlopen`, `pkg_config`
resolves them, and the script emits `-Wl,--no-as-needed`, the build-time `-L`
directories, `-Wl,-rpath` for each of those directories, and one `-l` per
library. The libraries therefore become `DT_NEEDED` entries and are mapped
before `main`, so the later `dlopen` calls resolve to the build-time objects. A
missing module aborts the build with a message naming it and pointing at the
opt-out. `IMAPCACHEPROXY_GUI_SYSTEM_LIBS=1` restores runtime loading for builds
that cannot supply the development packages, such as cross-compilation; other
targets never pin. The web GUI and authentication handling are unchanged.
`Cargo.toml` adds `pkg-config` as a Linux build dependency.
`tests/gui_build_config.rs` shares the module table through
`#[path = "../build/gui_libs.rs"]`.

**Tests:** `tests/gui_build_config.rs` covers opt-out value parsing, module
uniqueness, and coverage of every dlopened library (3 tests).

**Verification (Debian 13, Rust 1.101.0):**
- `cargo fmt --check`, `cargo check`, strict offline Clippy with
  `--all-targets --all-features`, and `cargo test --offline` passed (427
  passed, 0 failed, one opt-in real-client test ignored).
- Default build with no environment variable: `readelf -d` reports `RUNPATH`
  with the system library directory and `DT_NEEDED` entries for all twelve
  libraries, and the operator window opened on X11.
- `IMAPCACHEPROXY_GUI_SYSTEM_LIBS=1` build with an empty `PKG_CONFIG_LIBDIR`, so
  no development package was consulted: no GUI `DT_NEEDED` entry and no
  `RUNPATH`, which is the previous runtime-loading behaviour, and the operator
  window still opened on X11.
- Simulated package prefix: the twelve `.pc` files were rewritten to
  `/tmp/gui-store/lib`, the matching shared objects were copied there, and the
  binary was built with `PKG_CONFIG_PATH` pointing at that prefix. `readelf -d`
  reported `RUNPATH /tmp/gui-store/lib` and `DT_NEEDED` entries for all twelve
  libraries, and `ldd` resolved each of them from the prefix.
- Native operator GUI and one-shot prompt ran on X11 (`Xvfb :99`) with
  `LD_LIBRARY_PATH` unset. `xwininfo` reported the `imapcacheproxy operator`
  window (1120x780) and the `Sign in to work` prompt (440x300), and
  `LD_DEBUG=libs` showed every pinned library initialized from the prefix.
- Native GUI and prompt ran on Wayland (`weston --backend=headless-backend.so`)
  with `DISPLAY` and `LD_LIBRARY_PATH` unset. `WAYLAND_DEBUG=1` showed
  `xdg_wm_base.get_xdg_surface`, `xdg_toplevel` creation, and 366 committed
  frames.
- A build with `PKG_CONFIG_LIBDIR` pointing at an empty directory failed with
  the module-name error instead of producing a binary.

**Operator verification:** The operator confirmed on 2026-12-28 that a real Guix
package build with the declared graphical inputs produces a working native
operator GUI and one-shot prompt without a runtime library search path. The
closure inspection and Guix `validate-runpath` results are recorded by the
operator's package definition rather than reproduced here. A Wayland desktop
session, the resulting closure size, and a Wayland-only or X11-only closure were
not independently verified.

## G145 — Extend the policy model for tiered sync and interactive fetch ✅ Achieved

**Decision links:** D091, D094. **Milestone:** 40. **Dependencies:** G94, G110, G111.
**Requirements/design:** `REQUIREMENTS.md` §3.3, §3.4, §4.1.1, §4.1.2;
`DESIGN.md` §3.1–§3.7.

**Goal:** Extend the effective mailbox policy with raw-header windows, the
30-day body default, and interactive content-fetch controls, resolved from
global defaults, account overrides, and mailbox overrides.

**Acceptance criteria:**
- Add `headers_recent_days` (default 365; `0` means all) and keep
  `download_recent_days` for bodies with a default of 30 days.
- Add `interactive_priority` (default true),
  `interactive_max_wait_seconds` (default 20), and
  `interactive_max_bytes` (default 0, unlimited) to the global, account, and
  mailbox policy model.
- Add account-level `interactive_reserve_connections` (default 1) without
  changing the meaning of `connection_limit`.
- Resolve effective policy as global defaults, then account overrides, then
  mailbox overrides. `None` inherits; `0` means all or unlimited only where
  documented.
- Validate all values before applying them. An invalid reload leaves the
  previous `PolicyRegistry` snapshot in place and reports the error.
- Preserve policy hot reload and atomic snapshot replacement for in-flight
  work.
- Extend `policy show`, health output, and account serialization to report the
  new fields and their source.
- Add unit tests for defaults, inheritance, zero semantics, precedence,
  validation failures, and reload atomicity.

**Status:** `✅ Achieved` (2026-12-30).

**Implementation:**
- `src/config/settings.rs` defines `GlobalSyncPolicyConfig`, the extended
  `SyncPolicyConfig`, and `MailboxPolicyConfig`. Defaults are
  `headers_recent_days = 365`, `download_recent_days = 30`,
  `interactive_priority = true`, `interactive_max_wait_seconds = 20`,
  `interactive_max_bytes = 0`, and `interactive_reserve_connections = 1`.
  `SyncPolicyConfig::validate` rejects a zero interactive wait and a reserve
  above `connection_limit`; `Config::validate` validates the global defaults.
- `src/config/file.rs` and `src/config/accounts_file.rs` parse the global,
  account, and mailbox fields. `src/cli.rs` exposes the new fields on
  `policy set`.
- `src/config/policy.rs` resolves global defaults, account overrides, and
  mailbox overrides into `EffectiveMailboxPolicy`, preserving `None` inherit
  and `0` all/unlimited semantics. `PolicyRegistry` stores the resolved global
  policy so a reload can rebuild account and mailbox entries consistently.
- `src/database/accounts.rs` persists and reloads the new account policy
  fields; `src/main.rs` reports them through `policy show`, JSON output, health
  output, and account serialization.
- Policy reload builds a new `PolicyRegistry` before replacing the live
  snapshot, so a validation failure keeps the previous policy.

**Tests:**
- Existing policy, config, database, and CLI tests were extended for the new
  optional fields and defaults.
- Commands: `cargo fmt`, `cargo clippy --all-targets --all-features -- -D
  warnings`, `cargo test --lib` (396 passed), and
  `cargo test --test imap_integration` (27 passed) on 2026-12-30.

**Limitations:** The tiered planner and production body-download worker remain
G146 and G147; this goal only provides the policy model and resolution.

---

## G146 — Add the sync planner boundary and policy-backed planner ⬜ Not achieved

**Decision links:** D095. **Milestone:** 40. **Dependencies:** G145.
**Requirements/design:** `REQUIREMENTS.md` §4.1.3; `DESIGN.md` §3.8.

**Goal:** Isolate background header and body decisions behind a small planner
interface so future content-based rules can be added without changing the IMAP
handler, database, or session pool.

**Acceptance criteria:**
- Add `src/sync/planner.rs` with `MessageContext`, `SyncPlan`,
  `SyncPlanner`, and `PolicySyncPlanner`.
- `PolicySyncPlanner` implements only the date-window policy and is the
  fallback.
- The planner receives persisted message-list metadata and, when available,
  cached raw headers. It must not access the database or upstream connection.
- Document composition for future `RuleBasedPlanner` implementations,
  including domain allow-lists and mailing-list or auto-submitted detection,
  but do not implement those rules in this goal.
- Add unit tests for in-window, out-of-window, missing-date, and
  missing-header decisions, plus a composite fallback test with a fake planner.
- Keep the module independent of `src/server` and `src/upstream::sync`.

**Status:** `⬜ Not achieved`.

**Implementation:** None yet.

**Tests:** Not yet added.

---

## G147 — Implement tiered background sync and execute durable body downloads ⬜ Not achieved

**Decision links:** D092, D095. **Milestone:** 40. **Dependencies:** G145, G146.
**Requirements/design:** `REQUIREMENTS.md` §3.2–§3.4, §4.1;
`DESIGN.md` §2.5, §2.6, §3.1–§3.3, §4.3.

**Goal:** Make background synchronization follow the policy: message-list
metadata for all messages, raw headers for the header window, complete bodies
for the body window, and actual execution of the durable body-download queue.

**Acceptance criteria:**
- Split metadata fetching so envelope, flags, internal date, size, and MIME
  structure are persisted for every discovered message, while
  `BODY.PEEK[HEADER]` is requested only for UIDs inside `headers_recent_days`.
- Preserve previously cached headers when a metadata-only refresh omits them;
  a `NULL` header result must not erase existing header content.
- Ask the planner for each message and enqueue a body download only when the
  plan requests one.
- Enqueue `SyncJobKind::BodyDownload` in the production runtime when pending
  body operations exist, and process the queue with a bounded background
  worker.
- Body downloads survive restart, record per-operation success or failure, and
  do not block metadata work.
- Add integration tests using the fake upstream server for header-window
  selection, metadata-only refresh preserving headers, 30-day body selection,
  queue execution, restart recovery, and per-operation failure.
- Update `process_pending_body_downloads` call sites and the scheduler tests.

**Status:** `⬜ Not achieved`.

**Implementation:** None yet. The existing code queues recent bodies but the
production runtime does not enqueue or process `BodyDownload`; this goal fixes
that gap.

**Tests:** Not yet added.

---

## G148 — Prioritize interactive content fetch and bound its wait 🟡 Partial

**Decision links:** D093, D094. **Milestone:** 40. **Dependencies:** G145, G147.
**Requirements/design:** `REQUIREMENTS.md` §3.4.1; `DESIGN.md` §3.5, §3.7,
§4.2.

**Goal:** Make an uncached interactive FETCH outrank background sync, reuse the
authenticated session, and fail with a clear temporary error instead of
hanging until the client times out.

**Acceptance criteria:**
- Add `LeaseClass::{Background, Interactive}` to the session pool.
- Honor `interactive_reserve_connections`: background work may use spare
  reserved capacity only while no interactive request waits.
- When no capacity is free, signal background leases to yield at a safe
  command or mailbox boundary. Background work checks in the authenticated
  session, records the mailbox as resumable, and returns to the scheduler.
- The interactive fetch reuses the checked-in session, so a one-use password
  is not lost.
- Bound the interactive wait by `interactive_max_wait_seconds`; on timeout,
  return `NO [UNAVAILABLE]` with a stable reason instead of `NIL` or a stalled
  connection.
- Enforce `interactive_max_bytes` before fetching content; zero means
  unlimited.
- Do not preempt mid-command. Do not hold a pool lock across an upstream
  network operation.
- Test `connection_limit = 1` preemption, `connection_limit >= 2` reservation,
  session reuse after one-use password disposal, timeout handling, oversized
  interactive content, and concurrent identical fetches.
- Verify that a cache hit still requires no upstream access.

**Status:** `🟡 Partial` (2026-12-30).

**Implementation:**
- `src/upstream/session_pool.rs` adds `checkout_background(account, limit,
  reserve)`, `interactive_waiter_counter`, `wait_for_interactive`, and
  `wait_for_no_interactive`. An `AtomicUsize` reserved counter prevents
  background work from consuming the capacity reserved for interactive work
  while a client waits.
- `src/upstream/sync.rs` runs background passes through
  `checkout_background`. It checks the interactive waiter counter at safe
  command boundaries: before selecting a mailbox, before each metadata batch,
  and before full UID reconciliation. A cooperative stop returns
  `MailboxBounded::Yielded`, so the authenticated session is checked in and
  reused instead of being dropped and reconnected. The account pass waits for
  the interactive request to finish, then resumes the preempted mailbox.
- `src/service.rs::ensure_message_content` applies the effective mailbox
  policy, honors cached-only accounts and local-only mailboxes, enforces
  `interactive_max_bytes` before fetching, bounds the fetch by
  `interactive_max_wait_seconds`, and reuses complete local content without
  contacting upstream. A transient network failure (including the rustls
  "peer closed connection without sending TLS close_notify" EOF) is retried
  once within the same wait budget.
- `src/main.rs::LazyContentSource` supplies the upstream fetch used by the
  service, so a cache miss no longer returns `NIL` while on-demand fetching is
  enabled.

**Tests:**
- `upstream::session_pool::tests::background_checkout_reuses_the_slot_above_the_reserve`
- `upstream::session_pool::tests::background_checkout_waits_when_only_the_reserve_is_free`
- `upstream::session_pool::tests::reserved_slots_count_against_the_connection_limit`
- `upstream::session_pool::tests::interactive_waiter_is_visible_to_background_work`
- `upstream::sync::tests::interactive_checkout_yields_a_background_sync_on_the_only_connection`
- `upstream::sync::tests::interactive_fetch_stops_sync_between_metadata_batches`
- `service::tests::on_demand_fetch_is_bounded_by_the_interactive_wait`
- `service::tests::on_demand_fetch_retries_a_transient_network_failure_once`
- `service::tests::on_demand_fetch_rejects_content_above_the_interactive_limit`
- `service::tests::on_demand_disabled_does_not_fetch_uncached_content`
- `tests/imap_integration.rs::fetch_downloads_missing_body_on_demand_and_reuses_cache`
- Commands: `cargo fmt`, `cargo clippy --all-targets --all-features -- -D
  warnings`, and `cargo test` (398 library tests plus all integration suites)
  on 2026-12-30.

**Limitations:**
- The explicit `LeaseClass::{Background, Interactive}` type was not added; the
  pool distinguishes the two paths through `checkout_background` versus
  `checkout` instead.
- Cooperative handoff happens between upstream commands. A single command that
  runs longer than `interactive_max_wait_seconds` delays the interactive fetch
  until its bounded wait expires; the background session is not dropped, so a
  one-use password does not need to be reacquired.
- Concurrent identical fetches are serialized by the existing content
  coordinator; a dedicated regression test for two simultaneous identical
  misses is not yet present.
- Full end-to-end validation of timeout, oversized content, and session reuse
  through a real client remains G151.

---

## G149 — Add CLI policy management for all scopes 🟡 Partial

**Decision links:** D091, D096. **Milestone:** 40. **Dependencies:** G145.
**Requirements/design:** `REQUIREMENTS.md` §4.1.2, §11.1;
`DESIGN.md` §3.9, §11.1.4, §11.1.5.

**Goal:** Let an operator inspect and change global, account, and mailbox
policy from the CLI without editing the database or TOML by hand.

**Acceptance criteria:**
- Extend `policy` with `get`, `set`, `unset`, `reset`, `validate`, and `gui`.
- `policy get` selects global, account, or mailbox scope and reports effective
  values, inherited values, and override values.
- `policy set` accepts the new header, body, and interactive fields for
  account and mailbox scopes; global changes use the configuration path.
- `policy unset` removes one override; `policy reset` removes all overrides for
  a scope.
- All mutations validate first, write atomically, and deliver changes through
  the control socket when a server is running.
- Read-only commands support stable `--json` output; mutation commands require
  confirmation or `--yes` where destructive.
- Tests cover parsing, scope selection, inheritance output, validation
  failures, atomic failure behavior, control-socket delivery, and JSON schemas.

**Status:** `🟡 Partial` (2026-12-30). Account and mailbox scopes are editable
against the account record. `get`, `reset`, `gui`, and the JSON mutation
contract remain.

**Implementation evidence:**
- `src/cli.rs::PolicySetArgs` makes `--mailbox` optional and adds
  `--connection-limit` and `--interactive-reserve-connections` for the account
  scope. The flag syntax was replaced by the positional grammar in G153.
- `src/cli.rs::PolicyUnsetArgs` makes `--mailbox` optional. Omitting it resets
  the account sync-policy overrides, the connection limit to its default, and
  the account retention override.
- `src/main.rs::policy_set` writes account fields to the account record in the
  metadata database, or mailbox overrides when `--mailbox` is present. It
  rejects account-only fields on a mailbox edit and mailbox-only
  `--storage-limit-bytes` on an account edit.
- `src/main.rs::policy_unset` resets account overrides or removes one mailbox
  override, then reloads the running server through the control socket.
- Account records remain the runtime source for account and mailbox policy;
  global defaults remain in the configuration file (D097).

**Tests:**
- `cli::tests::parses_account_scope_policy_set_and_unset`
- `cli::tests::parses_policy_set_and_unset`
- `tests/control_plane.rs::server_starts_with_zero_accounts_and_accepts_runtime_changes`
  now sets account connection, interactive-reserve, download, and wait policy
  and verifies the exported account record.
- `cargo test` passed on 2026-12-30: 399 library tests plus all integration
  suites; one real-client test remains ignored.

**Limitations:** `policy get`, `policy reset`, `policy gui`, JSON mutation
output, and the native/web dashboards remain in G149/G150. Global changes
still use the configuration file.

---

## G150 — Add native and web GUI policy dashboards ⬜ Not achieved

**Decision links:** D091, D096. **Milestone:** 40. **Dependencies:** G145, G149.
**Requirements/design:** `REQUIREMENTS.md` §4.1.2, §4.6;
`DESIGN.md` §3.9, §11.1.6.

**Goal:** Provide a policy dashboard in both operator GUIs using the same
control-plane policy service and validation as the CLI.

**Acceptance criteria:**
- Add a policy view to the native and web operator interfaces.
- List global, account, and mailbox scopes; show effective values and mark
  inherited versus overridden fields.
- Edit the supported fields, reset overrides, validate, and report field-level
  errors.
- Refresh after a successful change without restarting the server.
- Use the same control protocol and policy service as the CLI; do not write the
  database or TOML directly.
- Keep the web dashboard loopback-only, session-token protected,
  CSRF-header protected, and content-security-policy compliant.
- Do not expose credentials, message content, or secrets in the dashboard,
  URLs, browser storage, logs, or process arguments.
- Add tests for policy serialization, inheritance display, validation error
  rendering, reset behavior, and unauthorized access rejection.

**Status:** `⬜ Not achieved`.

**Implementation:** None yet. The current operator GUI covers accounts and
authentication only.

**Tests:** Not yet added.

---

## G151 — Validate policy-governed sync and interactive priority end to end ⬜ Not achieved

**Decision links:** D091–D096. **Milestone:** 40. **Dependencies:** G145–G150.
**Requirements/design:** `REQUIREMENTS.md` §3.3, §3.4, §4.1, §4.6;
`DESIGN.md` §3, §4.2, §4.3, §11.1.6.

**Goal:** Prove the complete policy, background-sync, interactive-fetch, CLI,
and GUI workflow against realistic upstream and client behavior, and update the
operator documentation.

**Acceptance criteria:**
- End-to-end test: configure a 365-day header window and 30-day body window,
  sync a mailbox with recent and old messages, verify recent headers and bodies
  are cached and old headers/bodies are not pre-fetched.
- End-to-end test: click an old message through a real local IMAP FETCH while a
  background sync holds the only account connection; verify the interactive
  fetch preempts at a safe boundary, returns the body, and the sync resumes.
- End-to-end test: same scenario with on-demand disabled; verify the documented
  `NIL`/unavailable behavior.
- End-to-end test: interactive wait exceeds `interactive_max_wait_seconds`;
  verify `NO [UNAVAILABLE]` instead of a client network timeout.
- CLI and GUI policy changes hot-reload and affect subsequent sync/fetch
  behavior without restarting the server.
- Run `cargo fmt --check`, `cargo check`, strict
  `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`;
  record actual counts and any skipped tests.
- Update `README.md` configuration examples, `CHANGELOG.md`, and `GOALS.md`
  evidence. Do not claim the milestone complete until all required goals are
  achieved and validated.

**Status:** `⬜ Not achieved`.

**Implementation:** None yet.

**Tests:** Not yet added.

---

## G152 — Retain submitted passwords in encrypted process memory for a bounded time ✅ Achieved

**Decision links:** D098. **Milestone:** 41. **Dependencies:** G143.
**Requirements/design:** `REQUIREMENTS.md` §11.2; `DESIGN.md` §10.4.2.

**Goal:** Let an operator avoid repeated Secret Service unlocks by keeping a
verified password available to the process for a fixed period, while keeping a
zero-retention mode that preserves the one-use behavior.

**Acceptance criteria:**
- Add a global `secret_memory_ttl_seconds` setting with default `0`.
- `0` keeps the D089 behavior: a verified password is removed after login.
- A positive value retains the submitted password for that many seconds,
  measured from submission, so a new upstream connection can use it without
  asking Secret Service.
- Stored credential material is encrypted with a random process-local key and
  plaintext buffers are zeroized.
- Expired entries are removed by a periodic reaper and are never returned by a
  lookup, even if the reaper has not run.
- Tests cover expiry, zero retention, encrypted round trips, wrong-key failure,
  and control-plane retention.
- Document the limitation that a full process-memory compromise exposes the
  process key as well as the ciphertext.

**Status:** `✅ Achieved` (2026-12-30).

**Implementation evidence:**
- `src/auth/secret_memory.rs` seals credential bytes with AES-256-GCM
  (`ring`) under a random process key held in `Zeroizing`.
- `src/auth.rs` stores `EncryptedCredential` entries, supports
  `set_with_ttl`, purges expired entries on access and through
  `purge_expired`, and keeps retained passwords available across lookups.
- `src/control.rs` stores a verified password with the configured TTL after a
  successful login; zero TTL keeps the one-use removal path.
- `src/main.rs` starts a bounded reaper for positive TTLs and aborts it during
  shutdown.
- `src/config/settings.rs` and `src/config/file.rs` parse
  `secret_memory_ttl_seconds`.
- `README.md` and `DESIGN.md` §10.4.2 document the AES-256-GCM construction,
  the process-local key, nonce generation, zeroization, persistence boundary,
  and the full-process-memory limitation.

**Tests:**
- `auth::secret_memory::tests::sealed_values_round_trip_without_exposing_plaintext`
- `auth::secret_memory::tests::a_different_process_key_cannot_open_the_value`
- `auth::tests::retained_password_is_available_until_expiry`
- `auth::tests::zero_retention_keeps_the_password_one_use`
- `control::tests::verified_password_is_retained_only_for_the_configured_ttl`
- `upstream::credentials::tests::retained_password_is_offered_to_multiple_connections`
- `config::file::tests::loads_global_settings_and_accounts_from_one_file`

**Validation (2026-12-30):** `cargo fmt --all --check`, `cargo check`, and
`cargo clippy --all-targets --all-features -- -D warnings` passed.
`cargo test` passed with 405 library tests and 48 integration tests (453
passed total); the opt-in real-client test remained ignored. An earlier full
run hit the pre-existing timing-sensitive
`startup_reports_auth_command_without_prompting` test before the server printed
its authentication report; the test passed alone and in the final full run.

**Limitations:** The setting applies to password and auto-password
submissions. OAuth refresh tokens and client-certificate private keys keep
their existing runtime storage. The TTL is fixed from submission, not sliding.
A full memory dump can recover both the key and the plaintext.

---

## G153 — Add positional policy CLI and global configuration editing ✅ Achieved

**Decision links:** D099. **Milestone:** 42. **Dependencies:** G149.
**Requirements/design:** `REQUIREMENTS.md` §4.1.2; `DESIGN.md` §3.9, §11.1.4,
§11.1.5.

**Goal:** Replace the old flag-heavy policy editor with one positional grammar
and let global policy defaults be changed through the same configuration file
that holds the other global settings.

**Acceptance criteria:**
- `policy set -g OPTION VALUE` writes a global default in the configuration
  file selected by `--config-file` or the per-user configuration file.
- `policy set ACCOUNT -a OPTION VALUE` writes the account scope.
- `policy set ACCOUNT MAILBOX OPTION VALUE` writes one mailbox override.
- `policy unset` accepts the same scope prefixes without a value and removes
  one option.
- Global edits preserve unrelated keys and comments, validate with the startup
  loader, and replace the file atomically.
- The running server reloads global defaults from the configuration source.
- Tests cover parsing, scope validation, global file editing, and control-plane
  reload.

**Status:** `✅ Achieved` (2026-12-30).

**Implementation evidence:**
- `src/config/policy_command.rs` defines typed option names, values, scope
  parsing, and account/mailbox application.
- `src/config/policy_edit.rs` adds atomic `set_global_policy` and
  `unset_global_policy` TOML edits.
- `src/cli.rs` replaces `PolicySetArgs` and `PolicyUnsetArgs` with positional
  arguments and `-g`/`-a` scope flags.
- `src/main.rs` dispatches global edits to the configuration file and account
  or mailbox edits to the account record.
- `src/control.rs` and `src/main.rs` reload global defaults from the
  configuration source instead of keeping the startup snapshot.

**Tests:**
- `config::policy_command::tests::parses_all_three_set_scopes`
- `config::policy_command::tests::rejects_scope_mismatches`
- `config::policy_edit::tests::sets_and_unsets_global_policy_in_the_same_config_file`
- `config::policy_edit::tests::rejects_an_account_only_option_at_global_scope`
- `config::policy_edit::tests::creates_a_sync_policy_table_when_the_config_file_has_none`
- `cli::tests::parses_global_policy_set_and_unset`
- `cli::tests::parses_account_all_mailboxes_policy_set_and_unset`
- `cli::tests::parses_mailbox_policy_set_and_unset`
- `control::tests::reload_reads_global_policy_from_the_config_source`
- `tests/control_plane.rs::policy_set_global_edits_the_shared_config_file`

**Validation (2026-12-30):** `cargo fmt --all --check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed. The full suite reported 466 passed, 0 failed, and 1 ignored; the
ignored test is the opt-in real-client test.

**Limitations:** `connection_limit` is account-only and
`storage_limit_bytes` is global or mailbox-only. `policy unset` removes one
option; `policy reset` remains a milestone 40 addition.

---

## G154 — Demand-driven sync yields to interactive content fetch ✅ Achieved

**Decision links:** D100. **Milestone:** 43. **Dependencies:** G138, G148.
**Requirements/design:** `REQUIREMENTS.md` §3.4.1; `DESIGN.md` §3.5, §3.7.

**Goal:** Stop a client-demanded mailbox synchronization from holding the
account's only upstream connection while a client waits for an uncached message
body, which Claws Mail reports as a network failure.

**Acceptance criteria:**
- Client-demanded synchronization uses only unreserved connection capacity.
- It observes the interactive waiter signal between metadata batches and
  returns a yielded result.
- A yielded demand is requeued rather than cleared.
- The interactive fetch can reuse the authenticated session and complete
  within `interactive_max_wait_seconds`.

**Status:** `✅ Achieved` (2026-12-30).

**Implementation evidence:**
- `src/upstream/session_pool.rs` adds `try_checkout_background`, which returns
  `None` when only reserved capacity remains and still permits a one-connection
  account to run background work.
- `src/upstream/sync.rs::sync_demanded_mailbox_with_pool` uses the unreserved
  checkout, passes the interactive waiter counter into `AccountSyncContext`, and
  returns `false` for `Yielded` or `Preempted` so the worker requeues the demand.
- `src/sync/runtime.rs` documents and logs the requeue path.

**Tests:**
- `upstream::session_pool::tests::try_background_checkout_leaves_the_reserve_free`
- `upstream::sync::tests::demanded_sync_yields_to_an_interactive_fetch_and_is_requeued`
- `upstream::sync::tests::pooled_demand_reuses_session_and_respects_connection_limit`

**Validation (2026-12-30):** `cargo fmt --all --check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed. The full suite reported 466 passed, 0 failed, and 1 ignored. An earlier
run hit the pre-existing timing-sensitive
`startup_reports_auth_command_without_prompting` test once; the test passed on
its own and in the full rerun.

**Limitations:** The interactive wait remains bounded by
`interactive_max_wait_seconds`; a single upstream command that itself exceeds
that bound still returns `NO [UNAVAILABLE]`.

---

## G155 — Manage secret memory TTL through the policy CLI ⏸️ Deferred

**Decision links:** D101, D104. **Milestone:** 44 (deferred). **Dependencies:** G152, G153.
**Requirements/design:** `REQUIREMENTS.md` §11.2; `DESIGN.md` §10.4.2.

**Goal:** Let the operator set and clear `secret_memory_ttl_seconds` with a
global CLI command using a short option name.

**Status:** `⏸️ Deferred` (2026-12-30). The operator rejected the policy-CLI
placement because the value is a global configuration setting, not an account
or mailbox policy field. The feature remains and is delivered through the
configuration CLI by G158/D104. Milestone 44 is deferred; milestone 47 replaces
its CLI placement.

**Historical implementation evidence (superseded by G158):**
- G155 originally added `PolicyOption::SecretMemoryTtlSeconds` to
  `src/config/policy_command.rs` and exposed it through `policy set` and
  `policy show`.
- `src/control.rs` stores the runtime TTL in an atomic and updates it during
  control-plane reload from the configuration source.
- G158 removes the policy option and moves the command surface to
  `config set`, `config unset`, and `config show`.

**Limitations:** The setting is global-only. It does not change the existing
credential storage model or per-account authentication behavior.

## G156 — Policy CLI discoverability and readable policy tables ✅ Achieved

**Decision links:** D102. **Milestone:** 45. **Dependencies:** G153, G155.
**Requirements/design:** `REQUIREMENTS.md` §4.1.2; `DESIGN.md` §3.9, §11.1.4.

**Goal:** Make the policy CLI self-explanatory and make `policy show` easy to
read at a glance.

**Acceptance criteria:**
- `policy set -h` and `policy unset -h` list every option with its scope and
  description.
- CLI option names use hyphens, not underscores.
- `policy show` prints aligned option/value tables for global, account, and
  mailbox scope instead of raw JSON.
- `policy show --json` keeps the existing machine-readable output.

**Status:** `✅ Achieved` (2026-12-30).

**Implementation evidence:**
- `src/cli.rs` adds the shared `POLICY_OPTION_HELP` table and attaches it to
  `policy set` and `policy unset`.
- `src/config/policy_command.rs` makes hyphenated names canonical and keeps a
  separate TOML key mapping, so configuration files still use underscores.
- `src/main.rs` renders the effective policy as aligned tables and formats
  values with units such as `365 days`, `20 s`, `4 KiB`, `unlimited`, and
  `disabled`.
- `README.md`, `REQUIREMENTS.md`, and `DESIGN.md` document the hyphenated CLI
  spelling and the table output.

**Tests:**
- `tests::policy_table_uses_hyphenated_names_and_friendly_values`
- `tests::policy_table_skips_fields_not_present_in_account_policy`
- `tests/control_plane.rs::policy_set_help_lists_hyphenated_options_and_scopes`
- `tests/control_plane.rs::policy_show_prints_readable_tables`

**Validation (2026-12-30):** `cargo fmt --all --check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed. The full suite reported 472 passed, 0 failed, and 1 ignored.

**Limitations:** `policy show --json` deliberately keeps underscore keys for
backward compatibility with existing scripts.

---

## G157 — Scoped policy display and global config CLI ✅ Achieved

**Decision links:** D103. **Milestone:** 46. **Dependencies:** G153, G155, G156.
**Requirements/design:** `REQUIREMENTS.md` §4.1.2; `DESIGN.md` §3.9.

**Goal:** Let operators narrow `policy show` to an account, mailbox, or option,
and manage non-secret global startup settings through `config set` and
`config unset`.

**Acceptance criteria:**
- `policy show` shows global policy and all accounts.
- `policy show ACCOUNT` shows the account table and configured mailboxes.
- `policy show ACCOUNT MAILBOX` shows that mailbox table.
- `policy show ACCOUNT MAILBOX OPTION` prints one effective value.
- `config show` prints startup settings and accounts as tables.
- `config show OPTION` prints one value; `--json` keeps machine output.
- `config set OPTION VALUE` and `config unset OPTION` edit and validate the
  global configuration file.
- `config set -h` lists every editable startup option.

**Status:** `✅ Achieved` (2026-12-30).

**Implementation evidence:**
- `src/config/policy_command.rs` adds `PolicyShowTarget` and
  `parse_show_arguments`.
- `src/config/config_command.rs` defines the editable `ConfigOption` set and
  typed values.
- `src/config/config_edit.rs` performs atomic, validated configuration edits.
- `src/cli.rs` adds scoped `policy show` arguments and `config set`, `unset`,
  and scoped `show` commands with option help tables.
- `src/main.rs` renders scoped policy tables, configuration tables, and the
  `config set`/`unset` commands.

**Tests:**
- `config::policy_command::tests::parses_policy_show_scopes`
- `config::config_command::tests::parses_hyphenated_names_and_values`
- `config::config_edit::tests::sets_and_unsets_global_config_values`
- `config::config_edit::tests::invalid_config_edit_leaves_the_file_unchanged`
- `tests/control_plane.rs::policy_show_prints_readable_tables`
- `tests/control_plane.rs::config_set_help_lists_hyphenated_options`
- `tests/control_plane.rs::config_show_prints_tables_and_single_values`
- `tests/control_plane.rs::config_set_and_unset_manage_startup_settings`

**Validation (2026-12-30):** `cargo fmt --all --check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed. The full suite reported 478 passed, 0 failed, and 1 ignored.

**Limitations:** `config set` manages global settings only. It does not edit
credentials, tokens, database paths, storage paths, TLS paths, or internal
listener settings. Most startup settings apply after restart; policy changes
continue to reload through the control socket. `secret-ttl` was added to this
surface by G158.

---

## G158 — Move secret TTL management to the global config CLI ✅ Achieved

**Decision links:** D104. **Milestone:** 47. **Dependencies:** G152, G155, G157.
**Requirements/design:** `REQUIREMENTS.md` §4.1.2, §11.2; `DESIGN.md` §3.9,
§10.4.2.

**Goal:** Manage `secret_memory_ttl_seconds` through `config set`, `config
unset`, and `config show`, and remove it from the policy command surface.

**Acceptance criteria:**
- `config set secret-ttl SECONDS` writes the top-level
  `secret_memory_ttl_seconds` key in the selected configuration file.
- `config unset secret-ttl` removes the key.
- `config show` lists `secret-ttl` as an editable configuration setting, and
  `config show secret-ttl` prints its effective value.
- `config set -h` lists `secret-ttl`.
- `policy set`, `policy unset`, and `policy show` no longer accept or display
  `secret-ttl`.
- A running server reloads the value immediately, including clearing retained
  finite-lifetime entries when set to zero.

**Status:** `✅ Achieved` (2026-12-30).

**Implementation evidence:**
- `src/config/config_command.rs` adds
  `ConfigOption::SecretMemoryTtlSeconds`, aliases, and parsing.
- `src/main.rs` includes it in `config show`, renders it with friendly units,
  and reloads the control plane after `config set`/`config unset`.
- `src/config/policy_command.rs` removes the policy option and its aliases.
- `src/cli.rs` moves the help entry and example to `config set -h`.

**Tests:**
- `config::config_command::tests::parses_hyphenated_names_and_values`
- `tests/control_plane.rs::policy_set_global_edits_the_shared_config_file`
- `tests/control_plane.rs::policy_set_help_lists_hyphenated_options_and_scopes`
- `tests/control_plane.rs::config_set_help_lists_hyphenated_options`
- `tests/control_plane.rs::config_show_prints_tables_and_single_values`

**Validation (2026-12-30):** `cargo fmt --all --check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed. The full suite reported 478 passed, 0 failed, and 1 ignored.

**Limitations:** The setting remains global-only and is not a policy field.

---

## G159 — SMTP submission multiplexer listener ✅ Achieved

**Decision links:** D105. **Milestone:** 48. **Dependencies:** G93, G152, G158.
**Requirements/design:** `REQUIREMENTS.md` §9.1; `DESIGN.md` §10.1, §11.1.6.

**Goal:** Accept messages on an optional SMTP submission listener, route each
message by its normalized `From` address to the matching account SMTP profile,
and use an explicitly enabled global fallback profile with a warning
notification when no account matches.

**Acceptance criteria:**
- A global `[smtp_listener]` block configures the listener, but it starts only
  when `enabled = true` is explicit.
- The listener binds only to a configured loopback address and port and rejects
  a non-loopback address.
- The listener requires SMTP AUTH with `IMAPCACHEPROXY_LOCAL_USER` and
  `IMAPCACHEPROXY_LOCAL_PASSWORD`; anonymous submission is rejected.
- Exactly one transport mode is selected: plaintext, STARTTLS, or implicit TLS.
  TLS requires a configured certificate and key.
- Account SMTP identities are parsed, normalized, and required to be unique at
  configuration load; duplicate identities fail validation.
- A message whose single normalized `From` mailbox matches one account's
  `[accounts.smtp].from` is durably queued in that account's Outbox and
  submitted through that account's SMTP profile.
- `MAIL FROM` must normalize to the same mailbox as `From` for account routing;
  a mismatch is rejected.
- Matching strips display names, trims, and ASCII-lowercases the address. Alias,
  plus-address, wildcard, and fuzzy matching are not supported.
- SMTP username and credential reference fall back to the account IMAP values
  when the SMTP-specific values are empty.
- A message with no matching account uses the global fallback profile only when
  it is configured and enabled, and emits a warning notification.
- Global fallback preserves the `From` header and uses the fallback profile's
  `from` address as the envelope sender.
- An authenticated local user may send to any recipient through the global
  fallback; no recipient allowlist is required in the first version.
- A message with no matching account and no global fallback is rejected with a
  permanent SMTP error.
- Multiple account matches are rejected as ambiguous.
- The listener uses SMTP envelope recipients from `RCPT TO` and preserves
  message headers.
- SMTP success is returned only after the message and queue record are durably
  stored.
- The listener uses the M1-service typed API and never accesses the metadata
  database or message store directly.
- The global fallback uses a dedicated M1-owned global Outbox, not an account
  Outbox.
- The listener is not an open relay. SMTP AUTH with the local credentials is
  required; loopback binding alone is not authorization. Global fallback is
  available only to authenticated local users and keeps recipient and rate
  limits.
- Message size, recipient count, rate, and submission-loop limits are enforced.
- Fallback warnings contain the sender address and no message content or
  credentials.

**Status:** `✅ Achieved` (2026-12-30). D105 is decided and implemented.

**Commit:** `af4e7f1b54cd2cee93533b2cb2ada3094d5593c6` on
`feature/G159-smtp-submission-multiplexer`.

**Implementation evidence:**
- `src/smtp/server.rs` implements the inbound SMTP submission listener with
  `EHLO`/`HELO`, `AUTH PLAIN`/`AUTH LOGIN`, `STARTTLS`, implicit TLS,
  `MAIL FROM`, `RCPT TO`, `DATA`, `RSET`, `NOOP`, and `QUIT`. It enforces
  loopback-only binding, one transport mode, message size, recipient count,
  per-listener submission rate, and durable queueing before `250`.
- `src/config/settings.rs` adds `SmtpListenerConfig`, `SmtpFallbackConfig`,
  SMTP identity parsing/normalization, duplicate-identity validation, loopback
  validation, fallback credential-reference validation, and submission-loop
  rejection when an account or fallback SMTP profile points at the listener. `src/config/file.rs`
  parses the global `[smtp_listener]` and `[smtp_fallback]` blocks.
- `src/main.rs` starts the listener only when `enabled = true`, builds account
  routes from `[accounts.smtp].from`, passes the local IMAP authenticator,
  starts the global fallback worker, and recovers interrupted global Outbox
  submissions on startup.
- `src/service.rs` exposes the M1-service typed operations
  `append_outbox_message`, `enqueue_global_outbox`, and the global Outbox state
  transitions. The listener never accesses the database or message store.
- `src/database/global_outbox.rs`, `src/database/entities/global_outbox.rs`,
  and `src/database/migrations/m20261230_000012_create_global_outbox.rs` add
  the durable global Outbox and its due/claim/submitted/retry/failed states.
- `src/smtp/worker.rs` adds `GlobalOutboxRoute` and
  `submit_due_global_outbox`, and starts account plus global submission from the
  same worker lifecycle.
- `src/smtp/mod.rs` exports the listener, route, fallback, and worker APIs.

**Tests:**
- `tests/smtp_listener.rs`: authentication is required before `MAIL FROM`;
  account identity routing reaches the account Outbox; `MAIL FROM`/`From`
  mismatch is rejected; unmatched senders use the global Outbox and emit a
  warning; no-fallback unmatched senders get a permanent error; recipient and
  message-size limits are enforced; the submission rate limit is enforced;
  implicit TLS and STARTTLS both work.
- `src/smtp/worker.rs` tests: `submits_due_global_outbox_message` verifies
  global fallback submission through a fake SMTP server, and
  `startup_requeues_interrupted_global_submissions` verifies restart recovery.
- `src/config/file.rs` and `src/config/settings.rs` tests: global SMTP listener
  and fallback parsing, non-loopback rejection, TLS certificate requirement,
  duplicate identities, address normalization, and fallback credential
  validation.

**Validation:** `cargo fmt --check`; `cargo check`;
`cargo clippy --all-targets --all-features -- -D warnings`; `cargo test`
(496 passed, 0 failed, 1 ignored: the explicit real-client test).
The validation commands were run with `IMAPCACHEPROXY_GUI_SYSTEM_LIBS=1` because
this environment has no X11 pkg-config development files.

**Limitations:** The listener is an optional local submission endpoint, not an
Internet-facing MTA. It has no recipient allowlist for authenticated local
users, no SPF/DKIM/DMARC handling, no delivery-status notifications, and no
runtime reload of account SMTP routes; restart the process after changing
account identities or listener settings. Submitted messages remain in the
account Outbox or global Outbox with their final status.

---

# 16. Completion criteria

The initial usable release is considered complete when the following goals are achieved:

- G1–G6, G97, and G98: Foundation, architecture, multiple upstream accounts, and the M1-service boundary.
- G7–G12: Existing server integration and protocol validation.
- G13–G27: Mailbox models and persistent storage.
- G28–G42: Upstream connectivity and synchronization.
- G43–G49: Caching and download policies.
- G50–G57: Client-facing IMAP functionality.
- G58–G64: Offline read operation.
- G65–G69: Local search and indexing.
- G75–G92: Reliability, security, and testing.
- G103–G106: IMAP client compatibility completion.
- G114: Structured CLI subcommands.
- G115–G120: Account management, runtime control plane, cached-only access,
  credential vault, dynamic authentication, and multi-user vault access.

Offline modifications (G70–G74), SMTP/Outbox (G93), and QRESYNC/VANISHED
(G102) are achieved. Milestones 15–20 cover G94, G99–G102.

The account management, cached-only access, credential vault, and
authentication goals G115–G120 are achieved in Milestones 22–25. G122 and G123
are achieved. Milestone 26 is complete; G121 was retired when the vault was
removed and is not required for the initial usable release.

G97 (multiple upstream accounts) is required for the initial usable release.

The initial usable release must not claim complete offline mailbox modification support unless G70–G74 have also been achieved.

---

# 17. Goal Completion Evidence

Every achieved or partially achieved goal must include implementation evidence.

Use the following format:

```text
### G<n> — Goal title ✅

**Implementation:**
- src/...
- Relevant types, functions, or modules.

**Tests:**
- Test names.
- Commands executed.
- Results.

**Verification:**
- Manual verification details, if applicable.

**Commit:**
- Commit hash and description, when available.
```

Evidence rules:

1. Source code alone is insufficient for protocol or behavioural goals.
2. Tests must actually have been executed before claiming they pass.
3. Manual verification must describe what was tested.
4. A compile-only check must not be presented as a successful integration test.
5. A goal that is only partially implemented must remain Partial.
6. Do not fabricate test results, commit hashes, or implementation references.

---

# 18. Instructions for Autonomous Coding Agents

When working on this project:

1. Read all project documentation before starting.
2. Read `GOALS.md` to identify the next incomplete goal.
3. Select one coherent, achievable goal per branch in bulk modes. Interactive
   Mode may group a small set of closely dependent goals when that is clearer.
4. Inspect the existing source tree before modifying it.
5. Do not assume a goal is incomplete without checking the current implementation.
6. Do not reimplement achieved functionality.
7. Do not mark goals achieved without verification.
8. Update goal status and evidence after completing work.
9. Keep goal IDs and milestone numbers stable.
10. Append new goals rather than renumbering or reusing IDs.
11. Update `GOALS.md` and `IMPLEMENTATION_PLAN.md` §16 when goals or milestones
    must be added, edited, deleted, retired, moved, or reassigned, then act
    according to the amended documents.
12. Update `IMPLEMENTATION_PLAN.md` when technology decisions are made.
13. Update `DESIGN.md` when architectural decisions change.
14. Update `REQUIREMENTS.md` when functional requirements change.
15. Do not silently change the project's architectural direction.
16. Work incrementally and run relevant tests after each meaningful change.

## Priority rule

When choosing the next goal, prefer:

1. Unresolved architectural blockers.
2. Goals that unblock several dependent goals.
3. Foundation and persistence.
4. Upstream synchronization.
5. Client-facing functionality.
6. Offline operation.
7. Reliability and security.
8. Future extensions.

The existing IMAP server evaluation and custom-backend proof of concept (G7 and G8) are the first major technical priorities.

---

# 19. Final project objective

The ultimate goal of `imapcacheproxy` is to provide a persistent local IMAP mailbox that remains useful independently of upstream connectivity.

A project-owned IMAP session layer provides the client-facing protocol interface.

Our own implementation will provide:

- Local mailbox management.
- Persistent message storage.
- Metadata synchronization.
- Background downloading.
- Cache management.
- Search.
- Offline reading.
- Offline modification synchronization.
- SMTP and Outbox functionality.

The system should make remote email feel like locally available mail while maintaining synchronization with the upstream IMAP server.

**The primary milestone is a reliable local IMAP mailbox with persistent metadata, cached message content, background synchronization, and offline read access.**
