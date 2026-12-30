# IMAP Caching Proxy — Implementation Plan

**Document:** `IMPLEMENTATION_PLAN.md`  
**Status:** Proposed implementation strategy  
**Parent documents:** `REQUIREMENTS.md`, `DESIGN.md`

Material decisions that constrain the plan are tracked in `DECISIONS.md`; the
reverse index is `DECISIONS.md` §11.4.

---

# 1. Purpose

This document defines the implementation strategy for the IMAP caching proxy.

It translates the requirements and architecture into an engineering plan covering:

- Evaluation and implementation of the front-facing protocol layer.
- Internal module boundaries.
- Database and message storage implementation.
- Upstream IMAP client implementation.
- Synchronization engine.
- Cache management.
- Offline operation.
- Testing and validation.
- Development milestones.

This document is also the place to record concrete technology decisions as they are evaluated and approved. Material decisions, open questions, blockers, and ruled-out options are tracked with stable IDs in `DECISIONS.md`.

A technology mentioned as a candidate is not considered selected.

Implementation must follow the architectural decisions established in `REQUIREMENTS.md` and `DESIGN.md`.

# 2. Confirmed Implementation Direction

The following decisions are established.

| Area | Decision |
|---|---|
| Programming language | Rust |
| Application type | IMAP caching proxy |
| Client-facing protocol | Project-owned IMAP session layer in `src/server` |
| Local mailbox | Implemented by this project |
| Message storage | Persistent local storage |
| Mailbox metadata | Persistent database |
| Upstream communication | IMAP client implementation |
| Synchronization | Independent background engine |
| Client connectivity | Local IMAP endpoint |
| Offline operation | Supported |
| Architecture | Modular Rust application |
| SMTP | Implemented (G93) |
| Outbox | Implemented (G93) |

**Decision references:** D001, D002, D003, D004, D005, D006.

## 2.1 Fundamental Implementation Rule

Do not implement a complete IMAP server protocol from scratch unless evaluation demonstrates that no suitable existing implementation can be adapted.

Prefer the following approach:

1. Select an existing Rust IMAP server implementation.
2. Integrate its protocol handling into the application.
3. Implement an adapter between its mailbox interface and our local mailbox backend.
4. Keep our database, message storage, and synchronization engine independent of that server.
5. Avoid adopting the selected server's storage model unless there is a compelling reason.

The front-facing protocol layer must be replaceable without redesigning the
local mailbox system.

**Evaluation outcome (2026-12-15):** no existing Rust IMAP server satisfied the
critical criteria. The documented fallback applies: the project owns the
front-facing session layer. It depends on `MailboxService`, so replacing the
protocol layer does not change storage, synchronization, or the mailbox model.
Decision references: D003, D051.

# 3. Existing Rust IMAP Server Evaluation

## 3.1 Objective

Find an existing Rust IMAP server implementation that can act as the front-facing server.

The main evaluation criterion is not merely protocol support.

It must be possible to connect its IMAP command handlers to our own persistent mailbox backend.

The selected implementation should ideally be reusable as a Rust library rather than requiring us to run a separate mail server process.

## 3.2 Verified candidate evaluation (2026-12-15)

Candidate data was read from the crates.io API on 2026-12-15. Named candidates
were checked directly; where a package did not exist, that is recorded. Download
counts are crates.io totals and are only a rough maturity signal.

| Candidate | Latest version | License | Downloads | Assessment |
|---|---:|---|---:|---|
| `rusmes-imap` | 0.0.1 | BUSL-1.1 | 354 | Reject: 0.0.1 contains no code; the earlier Apache-2.0 release (0.1.2) is yanked; the next release is Business Source License 1.1. |
| `elektromail` | 0.1.1 | EUPL-1.2 | 2,034 | Reject for embedding: a minimal IMAP/SMTP test server with its own in-memory/SQLite storage and no documented pluggable mailbox backend. Requires Rust 1.93. |
| `lightmail` | — | — | — | Reject: no crate named `lightmail` exists on crates.io. |
| `stalwart` | 0.16.0 | AGPL-3.0-only | 237 | Reject: a thin re-export of `stalwart-lite` with SQLite. AGPL-3.0 conflicts with the project's MIT OR Apache-2.0 license, and it is a full mail server rather than a small embeddable IMAP layer. |
| `imap-codec` | 2.0.0-alpha.10 | MIT OR Apache-2.0 | 1,077,434 | Dev-only protocol smoke-test codec; not on the production path. |
| `imap-types` | 2.0.0-alpha.8 | MIT OR Apache-2.0 | 1,078,328 | Transitive with `imap-codec`; not a production dependency. |
| `imap-next` | 0.3.4 | MIT OR Apache-2.0 | 126,229 | Candidate session-flow layer; not a production dependency. |
| `imap-proto` | 0.17.0 | MIT OR Apache-2.0 | 5,616,835 | Fallback codec: lower-level parser used by `async-imap`; less type-safe than `imap-codec`. |
| `async-imap` | 0.12.0 | MIT OR Apache-2.0 | 2,828,594 | Select for the upstream client: Tokio-compatible async session API with UID FETCH/SEARCH, IDLE, literals, and TLS-capable streams. |

Verified source details:

- `rusmes-imap` 0.0.1 `src/lib.rs` contains only a documentation comment, and
  its README states that the release contains no code.
- `stalwart` 0.16.0 `src/lib.rs` is `pub use stalwart_lib::*;` and depends on
  `stalwart-lite` 0.16.0 with the `sqlite` feature.
- `elektromail` 0.1.1 is a binary/test server using `rusqlite`, `axum`, and
  `rustls`; its README documents in-memory or SQLite storage and no external
  mailbox-backend interface.
- `imap-codec` 2.0.0-alpha.10 ships `examples/server.rs`, which demonstrates
  command decoding, literal continuation handling, AUTHENTICATE data, and IDLE
  state transitions.
- `imap-next` 0.3.4 provides a `Server` state machine for literals,
  AUTHENTICATE, and IDLE, and re-exports `imap-types`.

No named candidate satisfies the critical criteria of an embeddable IMAP server
with a pluggable mailbox backend and a compatible license. The project therefore
owns the front-facing session layer in `src/server/`. `imap-codec` remains a
development dependency for protocol smoke tests; its alpha API is not used in
production. The session layer owns literal-aware parsing and response encoding
and delegates mailbox operations to `MailboxService`.

## 3.3 Evaluation Criteria

Every candidate must be evaluated against the following criteria.

| Criterion | Importance |
|---|---|
| Can be embedded as a library | High |
| Allows custom mailbox backend | Critical |
| Allows custom message storage | Critical |
| Supports async Rust/Tokio | High |
| Supports IMAP literals correctly | Critical |
| Supports UID semantics | Critical |
| Supports FETCH and partial FETCH | Critical |
| Supports SEARCH | High |
| Supports IDLE | High |
| Supports multiple client sessions | High |
| Supports IMAP4rev1 compatibility | High |
| Supports IMAP4rev2 | Preferred |
| Supports CONDSTORE/QRESYNC | Preferred |
| Supports authentication customization | High |
| Allows capability customization | High |
| Actively maintained | High |
| License compatible with project | Critical |
| Does not force its own database | Critical |
| Does not force its own message storage | Critical |

## 3.4 Required Proof of Concept

Before selecting a candidate, build a small independent proof of concept.

The proof of concept must demonstrate:

1. Start the existing IMAP server implementation.
2. Accept a connection from a real IMAP client.
3. Authenticate a local user.
4. List a mailbox supplied by our own backend.
5. Select that mailbox.
6. Return a message list from our own database.
7. Fetch a message from our own message storage.
8. Return correct UIDs and UIDVALIDITY.
9. Handle an IDLE session if supported.
10. Avoid using the candidate's own mailbox storage.

A successful proof of concept is a prerequisite for selecting the server.

If the candidate cannot support a custom backend cleanly, evaluate another candidate.

Do not begin implementing the complete application around an unverified server API.

## 3.5 Selection decision

**Decision:** Use a project-owned IMAP session layer in `src/server/`.
`imap-codec` 2.0.0-alpha.10 remains a development dependency for protocol smoke
tests; `imap-types` and `imap-next` are not production dependencies.

**Rationale:**

- No candidate provided an embeddable server with a pluggable mailbox backend
  and a compatible license.
- The project already owns the literal-aware command parser, response encoder,
  session state, and `LocalBackend` adapter.
- `MailboxService` isolates the protocol layer from storage and synchronization.
- The codec remains verified on the toolchain, but its 2.0 alpha API is not on
  the production path.

**Constraints and risks:**

- The protocol layer is project-owned and must be maintained with protocol
  tests, including literals, UID semantics, IDLE, and malformed input.
- `imap-codec` is pinned exactly as a dev-dependency. Any future adoption must
  re-evaluate its alpha API and `imap-next` compatibility.
- A real-client compatibility suite remains part of the validation strategy.

**Verification:** `tests/imap_codec_smoke.rs` decodes and re-encodes a
CAPABILITY command, decodes UID FETCH, verifies binary-safe literal handling in
a FETCH response, and confirms that incomplete input is rejected rather than
truncated. The production server is exercised by `src/server/mod.rs` and
`tests/imap_integration.rs`.

# 4. Upstream IMAP Client

The application requires an IMAP client implementation to communicate with remote servers.

This is separate from the front-facing IMAP server.

The upstream client is responsible for:

- Establishing TCP connections.
- Establishing TLS.
- Authenticating.
- Discovering capabilities.
- Listing mailboxes.
- Selecting mailboxes.
- Searching for new and changed messages.
- Fetching metadata and headers.
- Fetching message bodies.
- Updating flags.
- Detecting deletions.
- Using IDLE when supported.
- Supporting synchronization extensions where available.

## 4.1 Evaluation Requirements

Evaluate existing Rust IMAP client libraries before implementing protocol handling manually.

Candidate evaluation must include:

- IMAP4rev1 support.
- IMAP4rev2 support.
- TLS support.
- Authentication mechanisms.
- UID FETCH and UID SEARCH.
- IDLE.
- CONDSTORE/QRESYNC.
- Partial FETCH.
- Literal handling.
- Large message handling.
- Connection timeout and recovery.
- Compatibility with common upstream providers.

The client implementation must not be confused with the front-facing server implementation.

They may use different crates.

## 4.2 Selected upstream client (G28)

Selected technology: `async-imap` 0.12.0 with the `runtime-tokio` feature.

TLS is provided by `tokio-rustls` 0.26 with `rustls` 0.23 and the `ring`
cryptographic provider. Root certificates are loaded from the operating system
through `rustls-native-certs` 0.8. An explicit CA file may be supplied through
`IMAPCACHEPROXY_CA_FILE` for private or test CAs. Certificate and hostname
verification remain mandatory; there is no insecure bypass.

The following `async-imap` APIs were verified against the 0.12.0 source:

- `Client::new`, `Client::read_response`, and `Client::login`.
- `Session::capabilities`, `Session::list`, and `Session::examine`.
- `Session::uid_fetch`, `Session::uid_search`, and `Session::idle`.
- `Fetch::flags`, `Fetch::internal_date`, `Fetch::envelope`, `Fetch::header`,
  `Fetch::body`, `Fetch::section`, and `Fetch::bodystructure`.
- `Session::logout`.

The implementation supports implicit TLS and STARTTLS. A plaintext-only
upstream connection is rejected in Milestone 4; the configuration still
requires an explicit opt-in for that mode.

`async-imap` buffers a message literal before exposing it through
`Fetch::body`. The client therefore enforces a maximum message size and rejects
oversized content before downloading it. Streaming literal-to-storage downloads
are deferred until a lower-level client is justified by measured need.

Credentials are supplied through environment variables derived from the
account's opaque `auth_reference`. The secret itself is never stored in TOML,
the database, logs, or test fixtures. See `DECISIONS.md` D011 and D023.

# 5. Internal Application Interfaces

Internal components must communicate through project-owned interfaces.

The interfaces should be designed before implementation of individual subsystems.

This prevents the selected IMAP server, database, or storage library from leaking into the rest of the application.

## 5.1 Mailbox Backend Interface

The mailbox backend is the central internal API.

It should provide operations equivalent to:

```text
list_mailboxes
get_mailbox_status
create_mailbox
delete_mailbox
rename_mailbox

open_mailbox
close_mailbox

search_messages
get_message_metadata
fetch_message
fetch_message_section

update_message_flags
copy_messages
move_messages
delete_messages
expunge_messages
```

These names describe logical operations, not finalized Rust signatures.

The interface must support:

- Multiple accounts.
- Multiple mailboxes.
- Multiple concurrent sessions.
- Read-only and read-write mailbox selection.
- UID-based message identity.
- Content availability information.
- Offline operation.
- Pending modification tracking.

## 5.2 IMAP Server Adapter

`LocalBackend` translates protocol-session operations into `MailboxService` calls. It does not expose protocol types to the mailbox backend.

It must:

- Convert server-specific mailbox identifiers.
- Translate message sequence numbers and UIDs correctly.
- Convert internal metadata into protocol responses through the server's API.
- Stream message content where possible.
- Report unavailable content correctly.
- Propagate backend errors as appropriate IMAP responses.
- Notify the server about mailbox changes for IDLE sessions.

The adapter must not implement synchronization.

It must not directly communicate with the upstream server.

## 5.3 Upstream Account Interface

The upstream account interface should expose logical operations:

```text
connect
authenticate
discover_capabilities
list_mailboxes
select_mailbox
fetch_mailbox_status
search_uids
fetch_metadata
fetch_headers
fetch_message
fetch_flags
update_flags
idle
disconnect
```

These operations are conceptual.

The interface is instantiated per configured account. Operations are scoped to that account's connection, credentials, capabilities, and mailbox namespace.

Actual signatures must account for upstream protocol capabilities and differences between providers.

## 5.4 Synchronization Interface

The synchronization engine should operate on accounts and mailboxes.

Conceptual operations:

```text
synchronize_account
synchronize_mailbox
discover_new_messages
synchronize_message_metadata
download_message_content
reconcile_mailbox
process_pending_operations
```

The synchronization engine should use the mailbox backend and storage interfaces rather than directly manipulating IMAP server internals.

# 6. Database Implementation

## 6.1 Database Responsibilities

The database stores:

- Accounts.
- Mailboxes.
- Messages.
- Message metadata.
- UIDVALIDITY and UIDNEXT.
- Synchronization checkpoints.
- MODSEQ values.
- Content availability.
- Pending operations.
- Synchronization errors and status.

Message bodies should not be stored as the primary responsibility of the metadata database.

## 6.2 Initial Schema Design

The initial schema should contain logical entities equivalent to:

### accounts

```text
id
local_name
upstream_host
upstream_port
username
auth_reference
tls_config
status
created_at
updated_at
```

Credential material should be stored separately or through an appropriate protected credential mechanism.

### mailboxes

```text
id
account_id
remote_name
attributes
uidvalidity
uidnext
highest_modseq
last_sync_at
sync_state
created_at
updated_at
```

### messages

```text
id
mailbox_id
uidvalidity
uid
message_id
internal_date
size
flags
envelope
headers
mime_structure
content_state
storage_reference
last_sync_at
last_access_at
```

### sync_state

```text
id
mailbox_id
last_uid_checked
highest_modseq
last_successful_sync
last_attempted_sync
sync_status
last_error
```

### pending_operations

```text
id
account_id
mailbox_id
message_id
operation_type
operation_data
status
retry_count
created_at
updated_at
last_error
```

Required constraints:

- `accounts.local_name` is unique.
- `mailboxes (account_id, remote_name)` is unique.
- `messages (mailbox_id, uidvalidity, uid)` is unique.
- Every mailbox and message row is reachable through exactly one account.

These are logical schema proposals.

Exact SQL types, indexes, constraints, serialization formats, and migration strategy must be established during database selection and implementation.

## 6.3 Database Selection

Evaluate databases based on:

- Reliability.
- Transaction support.
- Crash recovery.
- Rust ecosystem.
- Concurrent readers and writers.
- Migration support.
- Query performance.
- Backup and recovery.
- Deployment simplicity.

A local embedded database is preferred initially unless requirements demonstrate a need for a separate database service.

The database must support durable transactions.

**Selected (2026-12-15):** SQLite via SeaORM 2.0.4 (`DECISIONS.md` D004). PostgreSQL and MySQL
drivers are deferred until their feature flags and test infrastructure are
enabled.

# 7. Message Storage Implementation

## 7.1 Storage Responsibilities

Message storage is independent of the metadata database.

It stores complete raw messages and any separately materialized content.

The storage interface must support:

```text
store_message
open_message
read_message
read_message_section
delete_message_content
get_storage_metadata
```

## 7.2 Initial Storage Strategy

Prefer a local filesystem-based message store for the initial implementation unless evaluation demonstrates a strong reason to choose another backend.

The implementation should:

- Store complete raw RFC 5322 messages.
- Use stable internal identifiers.
- Avoid using remote UID as the only filesystem identity.
- Support streaming reads.
- Avoid loading large messages completely into memory.
- Support atomic publication of completed downloads.
- Track incomplete downloads.
- Support recovery after interrupted writes.

The storage path and filename format must be derived from internal identifiers, not untrusted mailbox names or message headers.

## 7.3 Download Lifecycle

A message download should follow this lifecycle:

```text
NotCached
    |
    v
DownloadPending
    |
    v
Downloading
    |
    v
Validation
    |
    v
Committed
    |
    v
Complete
```

A failed or interrupted download must never be reported as a complete cached message.

The database should only mark a message as fully available after its content has been successfully committed.

# 8. Synchronization Implementation

## 8.1 Synchronization Model

The synchronization engine is an independent subsystem.

It must not be implemented as a side effect of client FETCH commands.

Client requests may trigger an on-demand content fetch, but normal mailbox synchronization must continue independently.

## 8.2 Initial Synchronization

For a newly configured account:

1. Connect to upstream IMAP.
2. Authenticate.
3. Discover capabilities.
4. Discover accessible mailboxes.
5. Create local mailbox records.
6. Obtain mailbox UIDVALIDITY and UIDNEXT.
7. Discover existing message UIDs.
8. Download metadata and headers.
9. Schedule recent message bodies.
10. Persist synchronization checkpoints.

The application should make the local server available before full synchronization finishes.

## 8.3 Incremental Synchronization

For an existing mailbox:

1. Connect to upstream.
2. Select the mailbox.
3. Check UIDVALIDITY.
4. Determine available synchronization extensions.
5. Retrieve changes using QRESYNC/CONDSTORE where supported.
6. Otherwise perform UID-based reconciliation.
7. Update metadata and flags.
8. Discover new messages.
9. Detect deletions.
10. Schedule missing content.
11. Persist checkpoints.

The engine must never assume that sequence numbers are stable between sessions.

## 8.4 IDLE and Polling

Use IDLE where supported.

IDLE notifications should trigger synchronization work, not directly modify client-visible state without updating the local mailbox.

Periodic polling must remain available as a fallback.

The default polling interval is five minutes, as established in `REQUIREMENTS.md`.

## 8.5 Retry Strategy

Upstream failures should use exponential backoff.

Initial default values:

| Setting | Default |
|---|---:|
| Initial retry delay | 30 seconds |
| Maximum retry delay | 15 minutes |
| Connection timeout | 30 seconds |
| Maximum simultaneous upstream connections | 3 |

Retries must be bounded and observable.

Authentication failures should not be treated as ordinary transient network failures.

## 8.6 Download Scheduling

Prioritize work in this order:

1. Mailbox discovery.
2. New message discovery.
3. Metadata synchronization.
4. Header downloads.
5. Recent message bodies.
6. On-demand message bodies.
7. Older background downloads.
8. Full reconciliation.

The scheduler must avoid duplicate downloads for the same message.

# 9. Cache Implementation

## 9.1 Default Cache Policy

Implement the following initial defaults:

| Content | Default |
|---|---|
| Mailbox metadata | Synchronize all |
| Message metadata | Synchronize all discovered messages |
| Headers | Download proactively |
| Recent message bodies | Download last 90 days |
| Older message bodies | Download on demand |
| Attachments | Preserve with complete message; fetch missing content on demand |
| Metadata retention | Indefinite |
| Downloaded message retention | Indefinite |
| Storage limit | Unlimited unless configured |

The configuration layer must allow users to change these policies. The current
CLI exposes `--content-retention-days` and `--storage-limit-bytes`; metadata
retention remains indefinite.

## 9.2 Cache State

The implementation must distinguish:

```text
MetadataAvailable
HeadersAvailable
CompleteMessageAvailable
DownloadPending
DownloadInProgress
DownloadFailed
ContentEvicted
```

These states must be independent of whether the message exists remotely.

## 9.3 On-demand Retrieval

When a client requests uncached content:

1. Check whether another request is already fetching the content.
2. If a download is already in progress, coordinate with that operation.
3. If online, request the missing content from upstream.
4. Store the result.
5. Commit the database availability state.
6. Serve the content.
7. If offline, return an appropriate IMAP response.

Avoid duplicate upstream FETCH requests caused by concurrent client requests.

# 10. Offline Modification Queue

The initial implementation should prioritize reliable offline reading.

The architecture must nevertheless include a persistent operation queue.

The queue should eventually support:

- Flag changes.
- Deletions.
- Moves.
- Copies.
- Expunge operations.

Each operation must have a durable state and recovery mechanism.

Do not implement offline writes by pretending that an upstream operation succeeded.

The local server must expose a consistent local state while clearly tracking operations that remain pending upstream.

Conflict resolution rules must be documented before enabling offline writes by default.

# 11. Configuration Implementation

Use a configuration file with sensible defaults. The selected format is TOML
(`DECISIONS.md` D007, D010). Complete application configuration is loaded from
TOML; account definitions are database-authoritative and use versioned
metadata-only import/export (G115).

Configuration must support:

- Local IMAP bind address and port.
- One or more upstream account definitions, each with a unique local name.
- Per-account TLS settings.
- Authentication configuration.
- Database path.
- Message storage path.
- Synchronization intervals.
- Download policy.
- Retention policy.
- Connection limits.
- Logging.
- Cache limits.

Each account must define a unique local name, upstream host and port, username, authentication reference, TLS settings, and optional policy overrides. Duplicate local names and incomplete account definitions must be rejected at startup. The account array format is illustrated in `REQUIREMENTS.md` §4.3.

The initial local mailbox namespace is `<account>/<remote-mailbox>` (`DECISIONS.md` D007, D024). Account names must not contain `/`.

The default local listener must bind to:

```text
127.0.0.1:1143
```

The default upstream TLS mode must be enabled.

Configuration validation must happen at startup.

Invalid configuration must produce clear errors rather than silently applying unsafe defaults.

Secrets must not be written into ordinary diagnostic logs.

# 12. Authentication and Security Implementation

The implementation must distinguish:

1. Authentication of local IMAP clients.
2. Authentication of the application against upstream IMAP servers.

These are separate security boundaries.

Each upstream account has independent credentials and TLS settings. Local client authentication must authorize access per account. A credential or authentication failure for one account must not affect other accounts.

The local server should support an explicit local authentication policy.

The upstream authentication subsystem should support provider-specific mechanisms as required.

TLS certificate verification must be enabled for upstream connections.

Credential storage must be protected.

The local listener must bind to loopback by default.

Do not disable authentication or TLS verification merely to simplify development.

# 13. Rust Project Structure

The following is a proposed logical structure.

```text
src/
├── main.rs
├── lib.rs
│
├── config/
│   ├── mod.rs
│   ├── settings.rs
│   └── validation.rs
│
├── imap_server/
│   ├── mod.rs
│   ├── integration.rs
│   └── backend_adapter.rs
│
├── mailbox/
│   ├── mod.rs
│   ├── backend.rs
│   ├── model.rs
│   ├── identity.rs
│   └── session.rs
│
├── database/
│   ├── mod.rs
│   ├── account.rs
│   ├── mailbox.rs
│   ├── message.rs
│   ├── sync_state.rs
│   └── migrations/
│
├── storage/
│   ├── mod.rs
│   ├── message_store.rs
│   └── filesystem.rs
│
├── upstream/
│   ├── mod.rs
│   ├── client.rs
│   ├── connection.rs
│   ├── account.rs
│   └── capabilities.rs
│
├── sync/
│   ├── mod.rs
│   ├── engine.rs
│   ├── mailbox_sync.rs
│   ├── message_sync.rs
│   ├── reconciliation.rs
│   └── checkpoint.rs
│
├── scheduler/
│   └── mod.rs
│
├── search/
│   └── mod.rs
│
├── operation/
│   ├── mod.rs
│   ├── queue.rs
│   └── model.rs
│
├── auth/
│   ├── mod.rs
│   ├── local.rs
│   └── upstream.rs
│
└── error.rs
```

The structure may evolve as implementation progresses.

Do not create empty modules merely to match this layout.

Introduce modules when their responsibilities are sufficiently defined.

# 14. Dependency Management

Do not add dependencies speculatively.

For every dependency:

1. Verify that it exists and is maintained.
2. Inspect its current documentation.
3. Check its license.
4. Check its Rust version requirements.
5. Check compatibility with the project's async runtime.
6. Check whether it introduces unwanted transitive dependencies.
7. Verify the exact APIs against the selected version.
8. Add it only when a concrete implementation requirement exists.

The project must not rely on invented crate names, modules, types, or APIs.

Before implementing against an existing crate, inspect its actual public API and source code.

Use `cargo check`, `cargo test`, and focused integration tests continuously.

## 14.1 Dependency Categories

The application will need dependencies for:

- Async runtime and networking.
- IMAP server implementation.
- IMAP client implementation.
- TLS.
- Database access.
- Filesystem operations.
- Configuration parsing.
- Logging and tracing.
- Error handling.
- Message parsing and MIME handling.
- Search indexing.
- Operator web GUI.
- Native desktop GUI.
- Test infrastructure.

Specific crate selections remain subject to evaluation.

# 15. Testing Strategy

Testing must be performed at multiple levels.

## 15.1 Unit Tests

Test:

- Mailbox identity.
- UID and UIDVALIDITY handling.
- Message availability states.
- Metadata updates.
- Synchronization checkpoints.
- Storage commit and recovery.
- Cache policy decisions.
- Pending operation state transitions.

## 15.2 Storage Tests

Test:

- Store and retrieve complete messages.
- Read message headers.
- Read MIME sections.
- Handle large messages.
- Handle interrupted downloads.
- Recover incomplete writes.
- Detect missing storage objects.
- Prevent duplicate storage.

## 15.3 Synchronization Tests

Test:

- Initial mailbox synchronization.
- New message discovery.
- Flag changes.
- Remote deletion.
- UIDVALIDITY changes.
- Reconnection.
- Interrupted synchronization.
- Duplicate synchronization prevention.
- QRESYNC support.
- Fallback UID-based reconciliation.

## 15.4 IMAP Integration Tests

Use real IMAP clients against the local server.

At minimum test:

- Gnus.
- Mutt.
- Thunderbird or another widely used IMAP client.

Verify:

- Login.
- LIST.
- SELECT.
- STATUS.
- SEARCH.
- FETCH.
- UID FETCH.
- STORE.
- IDLE.
- Logout.

Test both cached and uncached message retrieval.

## 15.5 Offline Tests

Disconnect the upstream server while leaving the local application running.

Verify:

1. Existing clients can reconnect locally.
2. Mailbox listings remain available.
3. Cached headers remain available.
4. Cached messages remain readable.
5. Local searches work within their documented completeness.
6. Missing message content is not falsely reported as nonexistent.
7. Synchronization resumes when connectivity returns.

## 15.6 Protocol Compliance Tests

The front-facing server must be tested against relevant IMAP protocol test suites.

Do not assume that a server implementation's advertised RFC compliance guarantees that our backend adapter preserves correct protocol semantics.

Test the integrated system.

# 16. Development Milestones

Development must proceed in small, verifiable milestones.

## Milestone 0 — Repository Preparation

- Establish `README.md`.
- Establish `REQUIREMENTS.md`.
- Establish `DESIGN.md`.
- Establish `IMPLEMENTATION_PLAN.md`.
- Remove or isolate obsolete implementation assumptions.
- Establish the new module boundaries.
- Ensure the repository is ready for development.

No large feature implementation should begin before this preparation is complete.

## Milestone 1 — Existing IMAP Server Evaluation

- Evaluate candidate Rust IMAP servers.
- Inspect their public APIs.
- Inspect mailbox/storage abstractions.
- Evaluate protocol coverage.
- Build a minimal custom-backend proof of concept.
- Record the selected implementation and rationale.

**Exit condition:** An existing server can serve a mailbox backed by our own implementation.

If no candidate satisfies this condition, document the alternatives before deciding to fork or implement a server.

## Milestone 2 — Core Models and Interfaces

- Define account model for multiple accounts.
- Define the account-scoped local namespace.
- Define mailbox model.
- Define message model.
- Define message identity.
- Define content availability states.
- Define mailbox backend interfaces.
- Define storage interfaces.
- Define synchronization interfaces.

**Exit condition:** Internal models and interfaces compile and have unit tests without depending on a specific IMAP server's internal types.

**Delivery note (2026-12-15):** Models and interfaces are implemented and
unit-tested; see `GOALS.md` for evidence. Persistence was delivered in
Milestone 3.

**G97 scope note (2026-12-15):** The account model and namespace design support
multiple accounts. The account registry, multi-account configuration,
persistence, namespace routing, and per-account synchronization were
implemented under G97 across Milestones 3–9 and later made
database-authoritative by G115.

## Milestone 3 — Persistent Metadata and Message Storage

- Select database.
- Implement schema and migrations.
- Persist multiple accounts and enforce account-scoped uniqueness.
- Implement account and mailbox persistence.
- Implement message metadata persistence.
- Implement filesystem message storage.
- Implement atomic message publication.
- Implement storage recovery.

**Exit condition:** Messages and metadata survive application restarts and storage tests pass.

## Milestone 4 — Upstream IMAP Connectivity

- Select upstream IMAP client library.
- Implement secure connections per account.
- Implement authentication per account.
- Discover capabilities per account.
- List mailboxes for each account.
- Select mailboxes within an account.
- Fetch message metadata and headers.
- Isolate per-account connection and authentication failures.

**Exit condition:** The application can discover an upstream mailbox and persist its metadata.

## Milestone 5 — Initial Synchronization

- Implement initial synchronization per account.
- Isolate per-account synchronization failures.
- Discover message UIDs.
- Synchronize headers.
- Persist checkpoints.
- Detect new messages.
- Detect remote deletions.
- Implement UIDVALIDITY recovery.

**Exit condition:** A local database accurately represents the synchronized mailbox metadata.

## Milestone 6 — Message Body Caching

- Implement recent-message download policy.
- Implement complete message storage.
- Implement lazy retrieval.
- Implement MIME section retrieval.
- Implement duplicate-fetch prevention.
- Implement download recovery.

**Exit condition:** Recent messages are available locally and survive restarts.

## Milestone 7 — Front-facing IMAP Server Integration

- Implement the project-owned session layer.
- Implement the backend adapter.
- Implement authentication.
- Expose account-scoped mailbox names to local clients.
- Implement mailbox listing.
- Implement SELECT and EXAMINE.
- Implement SEARCH.
- Implement FETCH.
- Implement UID semantics.
- Implement IDLE notifications.

**Exit condition:** A real IMAP client can browse and retrieve locally stored messages.

**Delivery note (2026-12-15):** Implemented in `src/server/` and wired into
`src/main.rs`. TCP integration tests connect, authenticate, list, select,
search, fetch cached and lazily retrieved content, use UID operations, handle
command literals, and exercise IDLE. The listener requires
`IMAPCACHEPROXY_LOCAL_PASSWORD` and binds to loopback by default. Remaining
work: local client TLS and upstream APPEND/DELETE/RENAME.

## Milestone 8 — Offline Read Operation

- Test without upstream connectivity.
- Serve cached mailbox metadata.
- Serve cached headers.
- Serve complete cached messages.
- Implement correct unavailable-content behaviour.
- Implement local search.

**Exit condition:** Existing clients can use locally available mail while upstream is unavailable.

**Implementation status:** Met. Cached browsing, header retrieval (including
`HEADER.FIELDS`), full-message and MIME retrieval, and predictable cache misses
are implemented. `tests/real_clients.rs` verifies Mutt, Alpine, and GNU Emacs
Gnus against the local listener.

## Milestone 8.1 — Search and Indexing

- Select a local search/indexing solution.
- Index message metadata and available body text.
- Translate IMAP SEARCH conditions to local index queries.
- Represent incomplete local results accurately.
- Rebuild the index after corruption or interruption.

**Exit condition:** Local searches use a persistent index and can be rebuilt
from authoritative mailbox data.

**Implementation status:** Met. `src/database/search.rs` uses SQLite FTS5 with
the trigram tokenizer in the `message_search` table. Metadata and published body
text are indexed incrementally; eviction and deletion clear indexed body text.
`Database::ensure_search_index` rebuilds on startup when the index is missing or
out of sync, and `Database::rebuild_search_index` reconstructs it from stored
content. The IMAP adapter maps UIDs to sequence numbers and emits
`* OK [INCOMPLETE]` when local data cannot answer a query completely.

## Milestone 9 — Background Synchronization

- Implement scheduler.
- Schedule and report synchronization per account.
- Implement periodic synchronization.
- Implement IDLE where supported.
- Implement retry and reconnect.
- Implement reconciliation.
- Implement status reporting.

**Exit condition:** The local mailbox stays synchronized independently of client activity.

**Implementation status:** Met. `src/sync/runtime.rs` runs the long-lived
scheduler, and `main.rs` starts it for accounts whose credential environment
variable is present while retaining the shutdown sender for the process
lifetime. Initial and periodic synchronization use the checkpointed engine;
failed jobs are retried on the next poll. IDLE-triggered scheduling primitives
and persisted per-account status transitions are implemented by the scheduler
and checkpoint layers; connection limits remain a later reliability goal.

## Milestone 10 — Offline Modifications

- Implement persistent operation queue.
- Implement local flag changes.
- Implement deletion and movement.
- Implement upstream replay.
- Implement conflict handling.

**Exit condition:** Supported offline modifications are reliably synchronized upstream.

**Implementation status:** Met. Flags, deletion, copy, and move are
implemented. The front-facing server implements `STORE`, `COPY`, `MOVE`,
`EXPUNGE`, and their UID variants. Local state changes are persisted immediately
and queued in `pending_operations`. `src/sync/operations.rs` replays queued
operations before each account synchronization, retries transient failures,
records permanent failures, and records persistent conflicts for changed flags,
missing messages, missing mailboxes, and upstream command rejections. Copy and
move use provisional local destination UIDs until the next upstream
synchronization. APPEND is outside this milestone.


## Milestone 11 — SMTP and Outbox

- Implement local message submission.
- Keep the Outbox account-scoped.
- Persist outgoing messages.
- Implement background submission.
- Implement retries.
- Track delivery/submission status.

**Exit condition:** Messages created offline can be submitted when connectivity returns.

**Status:** Complete. G93 is achieved. The operator promoted this milestone on
2026-12-16. See `GOALS.md` G93 for evidence.

## Milestone 12 — Reliability, Recovery, and Service Ownership

- Enforce the M1-service ownership boundary (G98), including a transport-neutral
  contract that future adapters can implement.
- Implement graceful shutdown.
- Implement startup recovery.
- Support concurrent clients.
- Bound memory and large-message handling.
- Report health and synchronization status.
- Document backup and recovery.

**Exit condition:** The service shuts down cleanly, recovers after restart,
serves concurrent clients without corruption, reports health, has a tested
backup and restore procedure, and all synchronization mailbox-data access goes
through the typed M1-service API.

**Status:** Complete. G75, G76, G77, G78, G79, G80, and G98 are achieved.
Full-message, header, and body FETCH sections stream from storage. MIME-part
and filtered-header paths are bounded by `max_fetch_bytes`, and concurrent
FETCH commands are bounded by `max_concurrent_fetches`.

## Milestone 13 — Security

- Verify upstream TLS certificates and hostnames.
- Protect credentials and authentication tokens.
- Protect local message storage and database files.
- Restrict local listener exposure and enforce local authentication.
- Keep diagnostic logging free of secrets and message content.

**Exit condition:** Upstream connections verify TLS, credentials are not stored
or logged in plaintext, local data is protected, the listener is loopback by
default, and diagnostics do not expose secrets.

**Status:** Met.

## Milestone 14 — Testing and Validation

- Establish unit, integration, and real-client test infrastructure.
- Cover mailbox identity and UID semantics.
- Cover storage, database, migrations, transactions, recovery, and large
  messages.
- Cover upstream synchronization, reconnection, deletion, and duplicate
  prevention.
- Cover offline and degraded connectivity.
- Automate the two-account end-to-end acceptance workflow.

**Exit condition:** The automated suite covers the required unit, integration,
real-client, degraded-connectivity, and two-account acceptance scenarios and
passes reproducibly.

**Status:** Complete. G86–G92 are achieved. The combined two-account
acceptance scenario is automated, and degraded-connectivity coverage passes.
QRESYNC/VANISHED was later completed by G102 in Milestone 20.

## Milestone 15 — Advanced Mailbox Policies

- Implement G94: per-mailbox download and retention policy overrides.

**Exit condition:** A mailbox policy override can be configured per account and
mailbox, validated at startup, inherited from account and global defaults,
applied to download and retention decisions, and reported through diagnostics.
The full validation suite passes.

**Status:** Complete. G94 is achieved. Implemented on
`feature/G94-mailbox-policies` and merged into `agent/master` as `9ad2e3a`. See
§16.2 for the decision record and `GOALS.md` G94 for evidence.

## Milestone 16 — Custom IMAP Synchronization Extension

- Implement G99 as an adapter over the G98 transport-neutral M1-service
  contract.
- Run an external synchronizer process that owns upstream connections and
  scheduling and connects to the dedicated internal IMAP listener.

**Status:** Complete. G99 is achieved. The internal listener is implemented on
`feature/G99-sync-extension` and merged into `agent/master` as `290a5e0`.
M1-service provides
the adapter endpoint only. The external synchronizer remains a separate process
and must not access mailbox tables or message files. See §16.2 for the decision
record and `GOALS.md` G99 for evidence.

## Milestone 17 — Dedicated Internal RPC or Unix Socket

- Implement G100 as an adapter over the G98 transport-neutral M1-service
  contract.
- Run an external synchronizer process that owns upstream connections and
  scheduling and connects to the RPC endpoint.

**Status:** Complete. G100 is achieved. The Unix-domain RPC adapter is
implemented on `feature/G100-G101-internal-adapters` and merged into `agent/master`.
M1-service provides the RPC endpoint only. The external synchronizer remains a
separate process and must not access mailbox tables or message files. See §16.2
for the decision record and `GOALS.md` G100 for evidence.

## Milestone 18 — Durable Event Log or Outbox

- Implement G101 as an adapter over the G98 transport-neutral M1-service
  contract.
- Run an external synchronizer worker that consumes and produces events and
  owns upstream connections and scheduling.

**Status:** Complete. G101 is achieved. The durable event log is implemented on
`feature/G100-G101-internal-adapters` and merged into `agent/master` as
`af54b01`. M1-service owns event production and replay state. The external
synchronizer remains a separate process and must not access mailbox tables or
message files. See §16.2 for the decision record and `GOALS.md` G101 for
evidence.

## Milestone 19 — IMAP Client Compatibility Completion

- Implement APPEND into local-only mailboxes (G103).
- Implement DELETE and RENAME for local-only mailboxes (G104).
- Implement local COPY and MOVE into local-only mailboxes (G105).
- Advertise SPECIAL-USE attributes for recognized mailbox names (G106).

**Exit condition:** Clients can append to, delete, rename, and copy or move into
local-only mailboxes without queuing invalid upstream operations, and they can
recognize Sent, Drafts, Trash, and Junk folders through SPECIAL-USE. The full
validation suite passes.

**Status:** Complete. G103–G106 are achieved. The operator promoted this
milestone on 2026-12-16. Upstream APPEND is tracked by G107 in Milestone 21.

## Milestone 20 — QRESYNC/VANISHED Synchronization

- Implement G102: parse and apply QRESYNC `VANISHED (EARLIER)` responses.
- Reconcile expunged UIDs without a full UID scan.
- Persist and validate the QRESYNC MODSEQ checkpoint.
- Fall back to UID/CONDSTORE when QRESYNC is unavailable.

**Exit condition:** QRESYNC-capable upstreams delete expunged messages from the
local cache from `VANISHED` alone, non-QRESYNC upstreams still reconcile
correctly, and the full validation suite passes.

**Status:** Complete. G102 is achieved and G36 is complete. The operator
promoted the deferred QRESYNC work on 2026-12-16. See `GOALS.md` G102 and G36.

## Milestone 21 — Remaining Backlog Completion

- Implement queued upstream APPEND (G107).
- Implement upstream DELETE and RENAME (G108).
- Implement local client TLS (G109).
- Implement policy hot reload (G110).
- Implement a policy editing interface (G111).
- Implement per-mailbox storage limits (G112).
- Implement the local-destination move policy (G113).
- Implement structured CLI subcommands (G114).

**Exit condition:** Every remaining backlog goal is implemented, tested, and
documented. Security-sensitive G109 completes the security review required by
`AGENTS.md` §8 before implementation. The full validation suite passes.

**Status:** Complete. All eight goals are achieved and merged into
`agent/master`. Final validation: 279 library tests, 4 codec tests, 18
integration tests, 3 RPC adapter tests, and 3 server TLS tests passed; 1
real-client test remains ignored by design.

## Milestone 22 — Account Management and Runtime Control Plane

**Goals:** G115, G116.

**Exit condition:** Account definitions are database-authoritative, the
`account` CLI manages their lifecycle, the server starts with zero accounts, and
a local Unix-domain control socket applies account changes without restart.

**Scope:**
- Add immutable account UUID, lifecycle state, and persisted local access list.
- Backfill UUIDs for existing rows; match by local name, then remote tuple.
- Add `account add`, `list`, `show`, `disable`, `enable`, `remove`, `purge`,
  `import`, and `export`.
- Use versioned TOML for metadata-only import/export.
- Make removal retain data as `cached_only`; make purge explicit.
- Remove top-level and `server` upstream account flags and `--accounts-file`.
- Add the local control socket at the documented XDG/database fallback path.
- Add `server status` liveness reporting and retain `server health` as a
  one-shot report.
- Add runtime scheduler/authorization reload.
- Start successfully with zero accounts.

**Dependencies:** G114 command tree; existing database and server lifecycle.

**Status:** ✅ Complete. Account records are database-authoritative, the
`account` command group manages lifecycle and versioned metadata-only TOML, and
the server starts with zero accounts. Full server mode exposes the Unix-domain
control socket, and account mutations reload authorization, policies, and
scheduler jobs without restart.

**Implementation evidence:** `src/control.rs` provides the JSON control server,
peer-UID check, `0600` socket mode, status response, and runtime reload.
`src/database/migrations/m20261218_000009_add_account_lifecycle.rs` adds and
backfills account lifecycle columns. `src/database/accounts.rs` implements
database-authoritative matching and import reattachment. `src/cli.rs` and
`src/main.rs` implement the account commands and `server status`.

**Validation:** `cargo fmt --check`, `cargo check`,
`cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
passed: 294 library tests; 1 control-plane integration test, 4 codec tests,
18 IMAP integration tests, 3 RPC adapter tests, and 3 sync adapter tests; 1
ignored real-client test.

**Commit:** `07a629a`.

## Milestone 23 — Cached-Only Account Access

**Goals:** G117.

**Exit condition:** Removed accounts retain cached data and can be served
read-only only when both global and per-account opt-ins are enabled.

**Scope:**
- Preserve account lifecycle and cached data across removal.
- Add global and per-account cached-only serving settings.
- Enforce read-only IMAP operations and no upstream contact.
- Return not-cached or unavailable on cache misses.
- Keep cached-only data under explicit retention and visible in reports.
- Implement permanent purge.

**Dependencies:** G115, G116.

**Status:** ✅ Complete. G117 is achieved.

**Implementation evidence:** `src/config/settings.rs` defines the lifecycle;
`src/database/migrations/m20261218_000009_add_account_lifecycle.rs` persists
lifecycle and the per-account opt-in; `account remove` retains
data and `account purge` deletes it. The service and session layers enforce the
global plus per-account serving permission, the read-only command allowlist,
upstream isolation, cache-miss semantics, and cached-only reporting. See
`GOALS.md` G117 for tests and evidence.

**Validation:** lifecycle retention is covered by
`database::accounts::tests::lifecycle_and_purge_are_persisted` and the
control-plane integration test.

## Milestone 24 — Credential Vault and Dynamic Authentication

**Goals:** G118, G119.

**Exit condition:** Upstream credentials are encrypted at rest, the server can
start locked, and authentication can be completed or refreshed through the CLI
or mounted secret files without restart.

**Scope:**
- Argon2id key derivation, per-account data-encryption keys, and AEAD envelope
  encryption.
- Separate vault passphrase, locked/unlocked server states, and secure unlock
  inputs.
- Password, OAuth refresh token, client certificate, and Kerberos credential
  sources.
- `auth list`, `start`, `unlock`, `lock`, `revoke`, and `import`.
- Docker and Kubernetes mounted-secret support.
- Control-socket notification of authentication changes.

**Dependencies:** G115, G116; security review under `AGENTS.md` §8.

**Status:** ✅ Complete, then superseded by G124. The encrypted vault and
locked/unlocked states were removed; runtime authentication now covers
G119 behavior. See Milestone 27.

## Milestone 25 — Multi-User Vault Access

**Goals:** G120.

**Exit condition:** Multiple local vault users can unlock only the account keys
they are authorized for, with per-user key wrapping and passphrase rotation.

**Scope:**
- Multiple local vault users and per-user wrapped account keys.
- Separate vault access from mailbox access.
- User removal, passphrase change, and key re-wrapping.
- Cross-user isolation and unrecoverable-secret behavior.

**Dependencies:** G118, G119.

**Status:** ✅ Complete, then superseded by G124. Multi-user vault support was
removed with the vault. One local IMAP login now grants access to the account
namespace.

## Milestone 26 — Post-Release Hardening and Operator GUI

**Goals:** G122, G123. G121 was retired after the vault was removed.

**Exit condition:** Upstream
authentication can be selected from server capabilities without downgrading
TLS, and account/authentication management is available through loopback web
and native desktop GUIs.

**Scope:**
- CAPABILITY-based `--auth-method auto` selection with explicit override.
- Loopback web and native desktop GUI for account and auth management.

**Dependencies:** G118, G119.

**Status:** ✅ Complete. G122 and G123 are achieved. G121 was retired as
obsolete following operator instruction.

**Implementation evidence (G122):** `AuthMethod::Auto` persists the method;
`auth start --method auto` stores a password, OAuth refresh token, or client
certificate. After TLS, the unauthenticated client issues `CAPABILITY` and
selects EXTERNAL, XOAUTH2, or LOGIN with `LOGINDISABLED` enforcement. Explicit
methods bypass auto selection. See `GOALS.md` G122 for tests.

**Implementation evidence (G123):** `account gui` and `auth gui` start a
loopback-only axum web GUI; `--native` starts an eframe/egui desktop GUI. Both
use `src/gui/operator.rs`, which invokes the existing CLI account/auth commands
and passes secrets through inherited Unix file descriptors. The web GUI uses a
random launch token, `HttpOnly` `SameSite=Strict` cookie, `X-GUI-Request`
header, strict CSP, and embedded assets. See `GOALS.md` G123 for tests and
limitations.

## 16.1 Milestone registry, goal ownership, and mapping

Milestones and goals have a strict one-to-many relationship:

- A **milestone** is a delivery unit. It has an order, a scope, an exit
  condition, and one or more required goals.
- A **goal** is a measurable outcome. Every required goal belongs to exactly
  one milestone. A goal must not be claimed by two milestones.
- A goal that is not listed in this registry is backlog, not part of any
  milestone. It cannot be selected by a bulk run until the operator assigns it
  to a milestone and the assignment is recorded here.
- A `🟡 Partial` required goal keeps its milestone incomplete. A goal may be
  explicitly deferred by the operator; the deferral is recorded here and the
  goal is excluded from the milestone's completion condition.
- Adding a goal requires two edits in the same documentation commit: append the
  stable `G<n>` goal to `GOALS.md`, and assign it to exactly one milestone in
  this registry.
- Editing a goal keeps its ID and updates its definition, acceptance criteria,
  status, evidence, and milestone assignment if its scope changed.
- Deleting or retiring a goal is allowed when the goal is duplicate, erroneous,
  or explicitly cancelled. Prefer `⏸️ Deferred` or `⛔ Blocked` when evidence
  exists. Record the removed ID, date, and reason in the milestone decision log.
  Never reuse the ID.
- Adding a milestone uses the next unused number and appends it to the registry
  order unless the operator explicitly approves inserting it earlier.
- Removing a milestone requires moving or explicitly deferring every required
  goal first. Record where each goal went and why the milestone was removed.
- Moving a goal across milestones updates its single registry assignment,
  preserves its status and evidence, and records the reason.
- After any structural change, re-read this registry and act according to the
  amended documentation.

Document ownership:

| Document | Owns |
|---|---|
| `REQUIREMENTS.md` | Required externally observable behavior |
| `DESIGN.md` | Architecture, interfaces, and design decisions |
| `IMPLEMENTATION_PLAN.md` | Milestone order, scope, exit conditions, goal-to-milestone mapping, and milestone decision records |
| `GOALS.md` | Stable goal definitions, status, acceptance evidence, tests, and commit references |
| `DECISIONS.md` | Decision status, rationale, blockers, ruled-out options, and revisit conditions |
| `WORKFLOW.md` | How agents select, plan, implement, validate, merge, and report work |

`GOALS.md` area numbers are not milestone numbers and do not define milestone
order. Milestone selection and completeness checks MUST use this registry.

Milestones 0–9 are closed historical milestones. They remain documented above
for context and are not eligible for selection. The active registry is below.
The `Decision IDs` column lists the primary decisions; full status, rationale,
and revisit conditions are in `DECISIONS.md`.

| Milestone | Scope | Required goal IDs | Status | Decision IDs |
|---|---|---|---|---|
| 10 | Offline modifications | G70, G71, G72, G73, G74 | Complete | D001, D018 |
| 11 | SMTP and Outbox | G93 | Complete | D020, D034, D063 |
| 12 | Reliability, recovery, and service ownership | G75, G76, G77, G78, G79, G80, G98 | Complete | D013, D014 |
| 13 | Security | G81, G82, G83, G84, G85 | Complete | D011, D012, D021, D022, D023, D030, D031, D041, D047, D052, D053, D057 |
| 14 | Testing and validation | G86, G87, G88, G89, G90, G91, G92 | Complete | D026 |
| 15 | Advanced mailbox policies | G94 | Complete | D017 |
| 16 | Custom IMAP synchronization extension | G99 | Complete | D013, D014, D058 |
| 17 | Dedicated internal RPC or Unix socket | G100 | Complete | D013, D014, D058 |
| 18 | Durable event log or outbox | G101 | Complete | D013, D014, D058 |
| 19 | IMAP client compatibility completion | G103, G104, G105, G106 | Complete | D001, D019 |
| 20 | QRESYNC/VANISHED synchronization | G102 | Complete | D015 |
| 21 | Remaining backlog completion | G107, G108, G109, G110, G111, G112, G113, G114 | Complete | D017, D018, D019, D033, D048, D055, D064 |
| 22 | Account management and runtime control plane | G115, G116 | Complete | D007, D008, D009, D010, D021, D022, D024, D025, D061, D062 |
| 23 | Cached-only account access | G117 | ✅ Complete | D029, D036, D037, D038, D043, D044, D060 |
| 24 | Credential vault and dynamic authentication | G118, G119 | ✅ Complete, vault superseded by G124 | D030, D031, D032, D039, D040, D041, D045, D046, D047, D052, D057 |
| 25 | Multi-user vault access | G120 | ✅ Complete, superseded by G124 | D042 |
| 26 | Post-release hardening and operator GUI | G122, G123 | ✅ Complete | D039, D065 |
| 27 | Single-user prompt authentication | G124 | ✅ Complete | D066, D067 |
| 28 | Dynamic authentication attention and notifications | G125 | ✅ Complete | D068 |
| 29 | Runtime authentication and client compatibility fixes | G127 | ✅ Complete | D007, D024, D068, D070 |
| 30 | Mailbox visibility, prompt presentation, failure isolation, reconnection, and runtime diagnostics | G128, G129, G130, G131, G132 | ✅ Complete | D068, D071, D072, D073 |
| 31 | Bounded synchronization jobs, login-triggered authentication, lifetime notifications, and credential status feedback | G133, G134, G135, G136 | ✅ Complete | D074, D075, D076, D077 |
| 32 | Fair mailbox scheduling and a single-account native prompt | G137 | ✅ Complete | D078, D079 |
| 33 | Client-demand mailbox synchronization | G138 | ✅ Complete | D080 |
| 34 | Demand fallback when the connection limit is full | G139 | ✅ Complete | D081 |
| 35 | SELECT distinguishes unsynchronized from empty | G140 | ✅ Complete | D082 |
| 36 | Demand freshness and SQLite write contention | G141 | ✅ Complete | D083 |
| 37 | Per-user CLI configuration and path precedence | G142 | ✅ Complete | D084 |
| 38 | One-use upstream passwords and Secret Service | G143 | ✅ Complete | D085, D086, D089 |
| 39 | Guix-compatible native GUI library discovery | G144 | ✅ Complete | D065, D087, D088 |
| 40 | Policy-governed sync scope, execution, and interactive priority | G145, G146, G147, G148, G149, G150, G151 | ⬜ Not achieved | D091, D092, D093, D094, D095, D096, D097 |
| 41 | Optional encrypted password retention in process memory | G152 | ✅ Complete | D098 |
| 42 | Positional policy CLI and global configuration editing | G153 | ✅ Complete | D099 |
| 43 | Demand-driven sync yields to interactive content fetch | G154 | ✅ Complete | D100 |
| 44 | Manage secret memory TTL through the policy CLI | G155 | ⏸️ Deferred (superseded by milestone 47) | D101, D104 |
| 45 | Policy CLI discoverability and readable policy tables | G156 | ✅ Complete | D102 |
| 46 | Scoped policy display and global config CLI | G157 | ✅ Complete | D103 |
| 47 | Move secret TTL management to the global config CLI | G158 | ✅ Complete | D104 |
| 48 | SMTP submission multiplexer listener | G159 | ⬜ Not achieved | D105 |

Milestone 39 exit condition: the native operator GUI and one-shot prompt run
from a representative Guix package using its declared graphical inputs, with
no manually configured runtime library search path, and the G144 verification
and documentation criteria are met. It follows milestone 38; it does not
change the scope or order of existing milestones.

Milestone 39 is complete. The operator confirmed on 2026-12-28 that a real Guix
package build produces working native windows without a runtime library search
path.

Milestone 41 exit condition: `secret_memory_ttl_seconds = 0` preserves the
one-use password path; a positive value retains a verified password in the
encrypted process credential map for the fixed TTL, allows new connections to
reuse it, and removes it at expiry. Credential map entries are sealed with a
random process key and zeroized, and the operator documentation states that
this does not protect against a full process-memory compromise. G152 is
implemented and validated.

Milestone 42 exit condition: `policy set` and `policy unset` accept
`-g OPTION [VALUE]`, `ACCOUNT -a OPTION [VALUE]`, and
`ACCOUNT MAILBOX OPTION [VALUE]`; global edits preserve unrelated keys in the
configuration file and validate atomically; account and mailbox edits update
the account record; and a running server reloads global defaults from the
configuration source. G153 is implemented and validated.

Milestone 43 exit condition: a client-demanded mailbox synchronization uses
only unreserved connection capacity, yields at a safe boundary when an
interactive content fetch is waiting, checks its authenticated session back
into the pool, and requeues the demand. The interactive fetch reuses the
session within `interactive_max_wait_seconds` instead of failing with
`NO [UNAVAILABLE]`. G154 is implemented and validated.

Milestone 44 exit condition: deferred. G155 originally placed `secret-ttl` in
the policy CLI. The operator withdrew that placement because the value is a
global configuration setting, not an account or mailbox policy field. The
credential retention behavior and command surface are delivered by G158 in
milestone 47.

Milestone 45 exit condition: `policy set -h` and `policy unset -h` list every
policy option with its scope and description, using hyphenated names. `policy
show` prints aligned option/value tables for global, account, and mailbox
scope, while `--json` keeps the machine-readable form. G156 is implemented and
validated.

Milestone 46 exit condition: `policy show` accepts account, mailbox, and option
scope arguments and prints each as a table. `config show` prints startup
settings and accounts as tables, `config show OPTION` prints one value, and
`config set`/`config unset` edit and validate non-secret global startup
settings. G157 is implemented and validated.

Milestone 47 exit condition: `config set secret-ttl SECONDS` and
`config unset secret-ttl` edit the top-level `secret_memory_ttl_seconds` key,
`config show` lists and prints it, and the policy command surface no longer
accepts or displays it. A running server reloads the value immediately. G158 is
implemented and validated.

Milestone 48 exit condition: an optional SMTP submission listener accepts
messages, routes a normalized `From` mailbox to exactly one matching account
SMTP profile, queues through the M1-service, and uses an explicitly enabled
global fallback only with a warning notification. The listener is loopback-only,
starts only with `enabled = true`, requires SMTP AUTH using the local IMAP
credentials, never acts as an open relay, enforces message and recipient limits,
and returns success only after durable queueing. The global fallback uses a
dedicated M1-owned global Outbox. D105 is decided: global fallback may send to
any recipient for the authenticated local user, account identities must be
unique, `From` and `MAIL FROM` must normalize to the same mailbox for account
routing, and fallback rewrites the envelope sender to the fallback `from`.
G159 is implemented and validated.

Milestone 40 exit condition: the effective global, account, and mailbox policy
resolves and reloads atomically; background sync stores message-list metadata
for all messages, raw headers for the 365-day default window, and complete
bodies for the 30-day default window; queued body downloads execute in
production and survive restart; an interactive client FETCH for an uncached
body preempts background work at a safe boundary or uses reserved capacity,
reuses the authenticated session, and returns `NO [UNAVAILABLE]` rather than
hanging past `interactive_max_wait_seconds`; the CLI can inspect, set, unset,
reset, and validate all policy scopes; the native and web GUI policy dashboards
use the same policy service; and the planner boundary is documented and tested
without implementing content-based rules.

Milestones 10–39, 41, 42, 43, 45, 46, and 47 are complete. Milestone 40
remains open for its GUI and end-to-end validation goals. Milestone 44 is
deferred and superseded by milestone 47. Milestone 48 is not achieved and is
blocked on the security and activation decisions in D105. The operator
confirmed that Sent Items displays
messages, completing G128 and milestone 30. Milestone 24's encrypted vault
and Milestone 25's multi-user vault were removed by G124. Milestone 27 replaces
them with runtime-only upstream credentials and one local IMAP login. Milestone
26 is complete: G122 and G123 are achieved, and G121 was retired.
Milestone 28 adds per-account dynamic authentication attention and the generic
desktop notification layer. Milestone 30 fixes large-UID mailbox listing,
the native authentication prompt presentation, per-mailbox synchronization
failure isolation, reconnection after a mailbox network failure,
notification/per-mailbox diagnostics, and manual synchronization visibility.
Milestone 31 bounds scheduler jobs, triggers the authentication prompt when a
mail client logs in without a credential, fixes native prompt focus and submit
behavior, and adds new-mail and synchronization-failure notifications.
Every goal in `GOALS.md` §15.3 has exactly one milestone assignment.
G114 supplies the CLI command tree used by G110, G111, and the operator
commands.
G109 is security-sensitive and requires the review in `AGENTS.md` §8 before
implementation.
## 2026-12-15 — G133–G135 — Bounded jobs, login prompting, lifetime notifications

- **Operator report:** `sync run` returned `already_running: 1` with
  `active_jobs: 1`; no later mailbox synchronized. No GUI prompt appeared when
  a client connected without a credential. Dunst only showed the startup notice.
- **G133:** Add a ten-minute job timeout. A hung upstream operation is
  abandoned, recorded as a failure, reported to the operator, and removed from
  the active set so queued work continues.
- **G134:** Trigger authentication attention after a successful local IMAP
  login when an accessible account lacks a credential. Focus the native prompt,
  submit on Enter, and close it after success.
- **G135:** Notify on newly discovered messages and synchronization failures.
  New-mail notices are not deduplicated; failures are per-account deduplicated.
- **G136:** Report credential storage, upstream acceptance, and rejection
  separately in logs and notifications. Retry prompt focus until the secret
  field is focused.
- **G137:** Rotate mailbox attempts, cap each mailbox at 60 seconds, keep INBOX
  for the end of its attempt bucket, and reconnect after a mailbox timeout.
  Return mailbox failures in the account report without discarding successful
  mailboxes. Render the one-shot prompt for one preserved account only.
- **Compatibility:** No database or IMAP protocol change. `bind_with_attention`
  is additive; existing `bind` callers keep working.
- **G138:** Let client demand (SELECT/EXAMINE/STATUS) override the rotation:
  a free connection slot syncs the demanded mailbox in parallel, otherwise the
  running pass preempts the current mailbox at the next safe boundary and runs
  the newest demanded mailbox next.
- **G139:** Requeue demand when the parallel worker finds no connection slot.
  The running pass preempts and claims it, and the pass clears each claim on
  completion, failure, or preemption. This fixes the default connection limit
  of one.
- **G140:** `SELECT`/`EXAMINE` waits up to ten seconds for a
  never-synchronized, locally empty mailbox. On timeout it returns
  `NO [UNAVAILABLE]` with the last error instead of `0 EXISTS`. A completed
  empty mailbox and `STATUS` stay non-blocking.
- **G141:** Demanded mailboxes use a ten-minute slice and fetch newest UIDs
  first. The pass skips worker-claimed mailboxes, and SQLite's busy timeout is
  sixty seconds. This keeps recent Sent Items messages visible and prevents
  `database is locked` from aborting the account pass.
- **Compatibility:** No schema or protocol change. Demand is in-memory hint
  state lost on restart; the next periodic pass reconciles everything.

## 2026-12-15 — G132 — Manual synchronization and scheduler visibility

- **Operator report:** `server status` showed `credential_available: true`, but
  `sync status` never updated. There was no way to tell whether the scheduler
  was running, idle, or blocked.
- **Fix:** expose scheduler and credential state, add `sync run [--account]`,
  and print startup warnings when synchronization is idle or disabled.
- **Compatibility:** New control response fields are additive; older responses
  default to zero/false. No database or IMAP protocol change.

## 2026-12-15 — G131 — Reconnect after per-mailbox network failure

- **Operator report:** `sync status --json` showed `INBOX/data` failed with
  `Broken pipe (os error 32)` and every mailbox after it was `NeverSynced`.
- **Cause:** A mailbox-level network error aborted the account pass. The
  account retry reconnected but started from the first mailbox again, so the
  same failure prevented every later mailbox from ever synchronizing.
- **Fix:** Reconnect after a mailbox network failure, retry that mailbox once,
  then reconnect again and continue with later mailboxes if the retry fails.
  Authentication and TLS failures still abort the account pass.
- **Compatibility:** No schema or protocol change.

## 2026-12-15 — G130 — Desktop notification and mailbox synchronization diagnostics

- **Operator report:** Dunst showed no notification from a running
  `server run`, and all non-INBOX mailboxes still showed no messages.
- **Cause:** Notification delivery was best effort but had no direct diagnostic
  command, and a failed delivery consumed the deduplication cooldown. Sync
  status exposed only account-level errors, not which mailbox was empty or why.
- **Fix:** Add `server notify-test`; retry failed startup notifications briefly;
  start notification cooldowns only after successful delivery; expose
  per-mailbox status, UID state, message counts, and last error in
  `sync status`; and add a regression test for Claws Mail's exact envelope FETCH.
- **Compatibility:** No schema or protocol change.

## 2026-12-15 — G129 — Per-mailbox synchronization isolation

- **Operator report:** After the G128 large-UID fix, Sent Items still showed no
  messages. In the account tree, INBOX and the folders listed before it had
  content, while later folders including Sent Items were empty.
- **Cause:** A mailbox-specific failure aborted the entire account
  synchronization pass. Discovery also returned an error for the whole account
  when one mailbox returned `EXAMINE` failure, and the synchronization loop
  returned immediately on the first mailbox error.
- **Fix:** Keep non-account-wide `EXAMINE` failures at mailbox scope during
  discovery. During synchronization, persist the failed mailbox state, log the
  error, and continue with later mailboxes. Return an aggregated protocol error
  after the pass. Authentication, TLS, and network failures still stop the
  account pass.
- **Compatibility:** No schema change. A later pass retries failed mailboxes
  while already synchronized mailboxes remain available.

## 2026-12-15 — G128 — Mailbox visibility and authentication prompt presentation

- **Operator report:** Sent Items and most non-INBOX mailboxes showed no message
  list even though INBOX worked. The native authentication prompt opened with
  window-manager decorations and was not centered, which interfered with
  StumpWM.
- **Cause:** Claws Mail discovers message UIDs with `UID FETCH 1:*`. The local
  sequence-set parser expanded every value and rejected ranges larger than
  100,000, so mailboxes with large UIDs returned `BAD` and the client showed an
  empty list. `UIDNEXT` also trusted a stale persisted value that could be lower
  than the highest stored UID. The prompt used decorated, resizable viewport
  defaults and no explicit centering.
- **Fix:** Parse sequence sets as ranges; derive `UIDNEXT` from the highest
  local UID; make the native prompt borderless, fixed-size, centered, and
  dismissible with Close or Escape.
- **Compatibility:** No database migration is required. Clients should re-select
  affected mailboxes after upgrading.

## 2026-12-15 — G127 — Runtime authentication and client compatibility fixes

- **Operator report:** `auth_prompt = ask` did not open a GUI prompt at startup,
  no startup D-Bus notification appeared, a valid upstream credential still
  produced repeated `Broken pipe` synchronization failures, and Claws Mail did
  not show the account-scoped mailbox hierarchy.
- **Cause:** Startup missing-credential handling only printed `auth start`
  directions; it never invoked `AuthAttention`. No general notification was
  emitted after a successful start. The synchronization path had no retry for a
  transient upstream connection close. The local server did not implement
  RFC 2342 `NAMESPACE`, leaving clients to infer the `<account>/` prefix.
- **Fix:** Applies the account policy after listeners are ready, emits a startup
  notice, advertises and implements `NAMESPACE`, and retries transient upstream
  network failures once with a fresh connection.
- **Compatibility:** Existing account, mailbox, and message data is unchanged.
  Clients may re-run `LIST`/`NAMESPACE` after the server starts.

### 2026-12-15 — G126 — Fix account namespace roots and Exchange special-use

- **Operator report:** Local clients did not present mailboxes under each
  account name, and an Exchange account exposed Drafts but not Sent.
- **Cause:** `LIST "" "%"` returned no account root because only full
  `<account>/<mailbox>` names existed. Special-use attributes reported by the
  upstream server were parsed only for hierarchy flags and discarded; the
  remaining fallback matched `Gesendet` but not Exchange's
  `Gesendete Elemente` / `Éléments envoyés` forms.
- **Fix:** `LIST` now returns a synthetic `<account>` node with `\Noselect` and
  `\HasChildren` before account-scoped children. `MailboxAttributes` stores an
  optional RFC 6154 `SpecialUse`, populated from upstream `LIST` attributes and
  emitted by the local server before the name-based fallback. The fallback now
  normalizes `items`/`elements` and recognizes Exchange localized Sent names.
- **Follow-up:** The local delimiter is fixed at `/`. Upstream delimiters are
  translated to `/`; literal `/` and `%` in remote names are percent-encoded as
  `%2F` and `%25` so names round-trip. `LIST` synthesizes missing ancestor
  nodes and marks real parents with `\HasChildren`.
- **Collision policy:** `CREATE` and `RENAME` reject canonical local-name
  conflicts. Discovery compares each upstream mailbox against existing canonical
  names, skips conflicts, logs them, and records `DiscoveryConflict` entries in
  `DiscoveryReport.conflicts` without deleting the existing mailbox.
- **Compatibility:** Existing mailbox attribute JSON without `special_use`
  deserializes to `None`; no database migration is required. Local mailbox names
  are generated from remote names and delimiters, so no name migration is
  stored. Clients should re-list after upgrading.

### 2026-12-15 — G125 — Dynamic authentication attention and notifications

- **Operator request:** Add dynamic authentication prompting when credentials
  are rejected, and a general desktop notification layer separate from
  authentication. Startup must continue to print instructions only.
- **Outcome:** Added `src/notifications.rs` with a generic notice contract and
  a best-effort freedesktop D-Bus backend using `notify-rust`, with logging
  fallback. Added `src/auth_attention.rs` with per-account `auth_prompt`
  policies (`ask`, `notify`, `silent`), display detection, a ten-minute
  cooldown, notification fallback, and a non-blocking native prompt launcher.
- **Authentication behavior:** An upstream authentication failure now marks the
  account failed, unregisters its scheduler entry, and emits one prompt or
  notification according to the account policy. Supplying a credential through
  the existing control plane reloads and re-registers the account. Startup
  still prints `auth start` directions without opening a GUI.
- **CLI:** `account add --auth-prompt <ask|notify|silent>`,
  `account auth-prompt <name> --mode <mode>`, and `auth prompt <name>`.
- **Security:** Prompt subprocess arguments contain no secrets. Inherited
  `IMAPCACHEPROXY_PASSWORD_*` variables are removed from the prompt child.
  Notifications never contain credentials.

### 2026-12-15 — G124 — Single-user prompt authentication

- **Operator request:** Remove local multi-user support and remove encrypted
  local-password storage of upstream credentials. Supply upstream credentials
  at runtime like a standard IMAP client.
- **Outcome:** Added `src/auth.rs` with an in-memory `CredentialStore`;
  replaced `VaultCredentialProvider` with `PromptCredentialProvider`; removed
  `local_users` from configuration, account files, database entities, control
  requests, CLI, and GUIs; deleted `src/vault.rs` and `tests/auth_vault.rs`;
  reduced the CLI to `auth status|list|start|revoke`; added a migration that
  drops vault tables. `server run` prints authentication commands for
  active or pending accounts without credentials but does not prompt. A running
  server accepts `auth start` and `auth revoke` through the control socket.
- **Security:** Secrets remain in server memory only. They are never stored in
  SQLite, TOML, argv, URLs, logs, or browser storage. The existing protected
  file and inherited file-descriptor paths remain available for container and
  GUI use.

### 2026-12-15 — Milestones 22–25 — Account management, cached-only access, and credential vault

- **Operator request:** Replace runtime account configuration with a management
  CLI, retain and optionally serve cached accounts, encrypt credentials with a
  local vault passphrase, support dynamic authentication, and add multi-user
  key wrapping last.
- **Milestones and exit conditions:** Milestone 22 (G115, G116) makes the
  database authoritative and adds the runtime control plane. Milestone 23
  (G117) implements cached-only access. Milestone 24 (G118, G119) implements the
  encrypted vault and authentication CLI. Milestone 25 (G120) implements
  multi-user vault key wrapping as the final milestone.
- **Questions asked (with recommendations):**
  1. Should config remain the account source? Recommendation: no; use database
     plus import/export.
  2. Should secrets be encrypted with the local login password? Recommendation:
     no; use a separate vault passphrase and envelope encryption.
  3. Should multi-user key wrapping be supported? Recommendation: yes, last.
  4. Should unattended startup require unlock? Recommendation: start locked,
     serve cached data, unlock on demand.
  5. Should account removal delete data? Recommendation: no; retain as
     cached_only and require explicit purge.
  6. Should runtime changes require restart? Recommendation: no; use a Unix
     control socket.
  7. Should export include secrets? Recommendation: no; metadata only.
  8. Should cached message content be encrypted? Recommendation: out of scope.
- **Operator answers or explicit delegation:** Follow all recommendations.
  Remove top-level legacy account flags and `--accounts-file`. Use the
  recommended `server status` liveness semantics. Backfill UUIDs and match by
  local name, then remote tuple. Use versioned TOML for metadata-only
  import/export. Use the recommended control socket path and policy migration.
  One local user for now; multi-user is required as the final goal and
  milestone. Unix-domain control socket is acceptable. Export metadata only.
  Mail content encryption is out of scope. Per-account listeners are deferred
  backlog and are not assigned to Milestones 22–25.
- **Accepted decisions:** Database-authoritative accounts; import/export for
  Docker/Kubernetes; immutable account UUID; cached-only default denial and
  read-only access; separate vault passphrase; Argon2id plus AEAD envelope
  encryption; locked/unlocked server states; secret files for containers;
  dynamic `auth` CLI; metadata-only export; multi-user key wrapping in G120.
- **Deferrals and partial-goal treatment:** No goal is deferred. G120 is
  deliberately last. Cached message content encryption is out of scope.
- **Validation commands and limits:** Documentation-only planning. No
  implementation branch was created and no code validation was required.
- **Outcome:** Milestones 22–25 are assigned. At the time of this planning
  record, Milestone 22 was the next valid milestone. Milestone 22 is now
  complete; see the 2026-12-15 entry above.

### 16.2 Milestone decision log

2026-12-30: D105 decided for G159. The listener uses exactly one selected
transport mode, explicit `enabled = true`, loopback binding, and SMTP AUTH with
`IMAPCACHEPROXY_LOCAL_USER`/`IMAPCACHEPROXY_LOCAL_PASSWORD`. Account SMTP
identities are normalized and unique; `From` and `MAIL FROM` must match for
account routing. Global fallback uses a dedicated M1-owned Outbox, may send to
any recipient for the authenticated local user, preserves the `From` header,
and sets the envelope sender to the fallback `from`. No implementation code has
been written.

2026-12-30: Interactive requirement capture for the proposed SMTP submission
multiplexer (operator request). Append milestone 48 and G159 after milestone
47; no existing milestone scope or order changes. The requirement defines
optional listener activation, account routing by normalized `From` mailbox,
per-account SMTP credential fallback, and a global fallback SMTP profile with a
warning notification. D105 records the routing intent and the unresolved
security and activation questions. No implementation code is authorized until
the operator answers them.

2026-12-30: Interactive planning amendment for Milestone 40 (operator request).
Append Milestone 40 and goals G145–G151 after Milestone 39; no existing
milestone scope or order changes. The operator confirmed:

- Message-list metadata (UID, flags, internal date, size, envelope, MIME
  structure) remains synchronized for all messages; only raw headers and full
  bodies are windowed.
- The default raw-header window is 365 days and the default complete-body
  window is 30 days, both configurable globally, per account, and per mailbox.
- Interactive content fetch outranks background sync. With
  `connection_limit = 1`, background work yields at a safe command or mailbox
  boundary and checks the authenticated session back into the pool; the
  interactive fetch reuses it.
- Content-based syncing is a future extension. The planner boundary is
  implemented now; rules such as domain allow-lists and mailing-list or
  auto-submitted detection are deferred.
- The operator requested CLI and GUI policy dashboards using the same policy
  service and validation.

The amendment also records the production gap found during investigation:
`process_pending_body_downloads` was only called from tests and
`SyncJobKind::BodyDownload` was never enqueued by the runtime. G146 includes
wiring and testing that durable queue. Decisions D091–D096 record the policy,
tiering, priority, planner, and control-surface choices.

2026-12-28: Documentation reconciliation for milestone 38/G143 (operator
request; superseded later the same day by the completion record below). At that
point the registry status remained `🟡 Partial`. Reconciled `REQUIREMENTS.md`
§11.2, `DESIGN.md` §10.4.1/§10.4.2, `DECISIONS.md` D085/D086, `README.md`, and
`GOALS.md` G143 to distinguish merged foundations from unfinished work.
Implemented and merged: the shared authenticated-session pool, pooled
scheduled/demanded/lazy production wiring, pooled QRESYNC slot accounting, the
Secret Service read adapter, and the CLI/GUI `save_password` surface. Still
required: control-plane one-use password login and session adoption, threading
`save_password` into the control runtime with a post-login keyring write,
availability via `has_session`, reload/revoke session invalidation and keyring
deletion, honest CLI verification output, control-plane security tests, full
validation, and the `AGENTS.md` §8.2 security review. No milestone scope,
order, or goal assignment changes.

2026-12-28: The operator confirmed Sent Items shows proper messages and
G128 is complete. With G129–G132 already achieved, milestone 30 is complete.

2026-12-28: The operator cancelled and retired G121 (vault unlock throttling
and audit) because G124 removed the vault. The ID is reserved and not reused.
Remove G121 from milestone 26; its remaining required goals G122 and G123 are
achieved and its documented exit condition is met, so milestone 26 is complete.

Interactive planning amendment: operator requested a Guix-compatible build-time
GUI library configuration. Append milestone 39 and G144 after milestone 38;
no existing milestone scope or order changes. The implementation approach is
open under D087. Verified source evidence: winit 0.30.13's X11 feature and
glutin 0.32.3's X11 feature use `x11-dl`. A Guix executable and project Guix
package definition were not found in this environment. This amendment plans the
work; it does not assert that the GUI is already package-compatible.

Interactive maintenance for milestone 38 (superseded by the 2026-12-28
completion record below): scope, order, and goal assignment were unchanged.
Remaining work was divided into G143 tasks rather than new goals because all
tasks were interdependent parts of the existing acceptance criteria.

2026-12-28: Milestone 38 decision record for G143 (D085, D086 implemented).

- **One-use authentication:** `SetCredential` for password and auto-password
  performs one `connect_with_credential` login and adopts the authenticated
  session. The password is not inserted into `CredentialStore`; a first lookup
  removes any previously stored password entry. Availability checks neither
  consume nor prompt. OAuth, client certificate, environment, and local login
  paths are unchanged.
- **Session pool:** scheduled, demanded, and lazy content work lease sessions
  from the per-account pool. Endpoint, authentication method, or limit changes,
  revocation, removal, shutdown, cancellation, timeout, and failed or uncertain
  operations invalidate sessions. Idle, leased, and auxiliary QRESYNC
  connections count against the connection limit. A pooled sync reuses its
  authenticated session after the password is gone, and QRESYNC falls back to
  full UID reconciliation when an auxiliary connection cannot authenticate.
- **Consent and reporting:** Secret Service writes occur only when
  `--save-password` is set and only after successful upstream login. Save and
  deletion failures are returned as status warnings; `auth start` reports a
  failed save as a non-success result. Revocation invalidates the session.
- **Validation:** `cargo fmt --check`, `cargo check --all-targets`, strict
  `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`
  passed (see `GOALS.md` for counts). A real desktop Secret Service instance
  was not available; loopback tests are not a substitute for that environment.

2026-12-28: Milestone 39 decision record for G144 (D087 decided, D088 ruled out).
The operator needs a Guix package definition that declares the graphical
libraries and gets a working native prompt and operator window without a runtime
library search path.

- **Verified dependency graph (source, not documentation):** winit 0.30.13
  `x11/xdisplay.rs` opens `Xlib`, `Xcursor`, `Xlib_xcb`, and `XInput2` through
  `x11-dl` 2.21.0, which has no linking feature; winit's `x11` feature adds
  `x11rb` with `dl-libxcb`, which opens `libxcb.so.1`; `xkbcommon-dl` 0.4.2
  opens `libxkbcommon.so.0` and `libxkbcommon-x11.so.0`; glutin 0.32.3 opens
  `libGL.so.1` and `libEGL.so.1` with `libloading`, and its `wayland-sys`
  dependency hardcodes the `dlopen` feature, which opens `libwayland-client`,
  `libwayland-egl`, and `libwayland-cursor`.
- **Chosen mechanism:** a default Linux build step that makes `build.rs`
  resolve those libraries with `pkg-config`, link them with `--no-as-needed`,
  and emit their build-time directories as `RUNPATH` entries. The loader maps
  the pinned libraries before `main`, so the later `dlopen` calls resolve to
  them and no runtime search path is needed. A missing module fails the build.
  `IMAPCACHEPROXY_GUI_SYSTEM_LIBS=1` restores runtime loading for builds that
  cannot supply the GUI development packages.
- **Why a build-script flag rather than a Cargo feature:** the project's
  mandatory validation command runs `cargo clippy --all-targets --all-features`,
  which would enable the feature and fail on machines without the GUI
  development packages. The environment variable keeps validation independent
  of the graphical toolchain when needed.
- **Ruled out:** removing `dlopen` itself by patching `x11-dl`, `x11rb`,
  `xkbcommon-dl`, `wayland-sys`, and glutin (D088).
- **Operator decision (2026-12-28):** pinning is the default, so a Guix package
  definition needs no build-phase hook. `IMAPCACHEPROXY_GUI_SYSTEM_LIBS=1`
  restores runtime loading for builds without the development packages.
- **Verified by the operator (2026-12-28):** a real Guix package build with the
  declared graphical inputs produces working native windows without a runtime
  library search path, so G144 and milestone 39 are complete. A Wayland desktop
  session and the closure size were not independently verified.

#### Milestone 38 — completed implementation sequence (G143)

1. **Connection lifecycle (complete):** Integrate one shared, per-account session pool
   into scheduled sync, demanded sync, and on-demand content fetch. Count every
   live upstream connection against the limit, including idle and auxiliary
   connections. Preserve newest-demand parallelism or safe preemption and full
   UID reconciliation when a separate QRESYNC connection cannot be opened.
   Invalidate on revoke, account removal or configuration change, shutdown,
   cancellation, timeout, or uncertain protocol state. Test these real paths,
   including limit changes and repeated jobs after credential disposal.
2. **One-use authentication (complete):** Transfer a submitted password directly to a
   single login attempt; remove password and auto-password entries from the
   reusable runtime credential map. Availability checks must not consume or
   prompt. Preserve OAuth, client certificates, local login and environment
   behavior. Test success, rejection, cancellation, reconnection, and isolation
   from non-password credentials. Do not expose passwords in logs or status.
3. **Secret Service and consent (complete):** Wire startup and reconnect lookups, distinguish
   missing, locked, unavailable and rejected credentials, and retain cached-mail
   access. Offer an unchecked, explicit save choice only after successful GUI
   login; save only after consent, report save failures, and clear transient
   material on rejection, decline, cancellation, or completion. Revocation must
   invalidate sessions and report any failed keyring deletion. Verify using a
   real Secret Service instance when available; document environmental limits.
4. **End-to-end and delivery (complete):** Exercise local client demand, parallel and
   one-slot preemption, cache hits, reconnect after session loss, account
   removal/reconfiguration, shutdown, and authentication-method regressions.
   Update behavior and operational documentation, run formatting, check, strict
   Clippy and full tests, and review the security-sensitive paths. Validation
   completed on 2026-12-28: 433 tests passed with one opt-in real-client test
   ignored. The change adds no new cryptographic construction or persistent
   credential format; logs and status omit secrets. A live desktop Secret
   Service instance was not available; loopback provider and consent/failure
   tests supplement it.

The numbered tasks are implementation checkpoints, not separately complete
security guarantees. Integrate dependent pieces without exposing a half-wired
password flow as complete. D085 and D086 remain authoritative.

Interactive amendment: append Milestone 37 for G142 (D084). Exit condition:
server and operator commands use the same CLI/TOML/path precedence, preserve
the legacy database/store pair, and keep passwords out of TOML. G121 and G128
are unchanged.

Every milestone in Milestone Mode and Bulk Milestone Stack Mode MUST have an
entry here before its first implementation branch is created. Material decisions
are also tracked in `DECISIONS.md`; this log records the milestone gate and the
operator answers. This is the
artifact that proves the M3 question gate was completed. The initial mode
request is not an entry and is not an answer.

Use this format:

```text
### <date> — Milestone <number> — <name>

- Operator request:
- Milestone and exit condition:
- Questions asked (with recommendations):
- Operator answers or explicit delegation:
- Deferrals and partial-goal treatment:
- Validation commands and limits:
```

Records begin with the 2026-12-15 workflow correction. Work performed before
this gate was enforced does not have a valid M3 record and MUST NOT be used to
justify skipping an earlier incomplete milestone. At the time of the
correction, the earliest incomplete non-deferred milestone is Milestone 10
(Offline modifications), with G74 `🟡 Partial`. Milestones 12–14 contain work
performed before the correction; Milestone 14 evidence is preserved on
`wip/testing-milestone-evidence` and is not merged.

### 2026-12-15 — Milestone 22 complete; Milestone 23 partial

- **Operator request:** Finish and merge the account management and runtime
  control-plane work, document the control-socket security problem, and create
  a register for remaining decisions and goals.
- **Milestone and exit condition:** Milestone 22 (G115, G116) is complete:
  accounts are database-authoritative, the account CLI manages lifecycle, the
  server starts with zero accounts, and the Unix control socket applies changes
  without restart. Milestone 23 (G117) is partial: lifecycle retention and purge
  exist, but cached-only serving and read-only enforcement do not.
- **Questions asked (with recommendations):** None. The operator delegated the
  implementation to the documented account decisions and requested the
  remaining work be tracked as goals.
- **Operator answers or explicit delegation:** Proceed with the documented
  decisions, merge the validated work, and record remaining goals and
  decisions.
- **Deferrals and partial-goal treatment:** G117 remains partial with explicit
  remaining work. G118, G119, and G120 remain not achieved in Milestones 24 and
  25. No later milestone was started.
- **Validation commands and limits:** `cargo fmt --check`, `cargo check`,
  `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`.
  Result: 294 library tests, 1 control-plane integration test, 4 codec tests,
  18 IMAP integration tests, 3 RPC adapter tests, and 3 sync adapter tests
  passed; 1 real-client test ignored by design.
- **Outcome:** Milestone 22 complete and merged as `67fb0ed`; G115/G116
  implementation commit `07a629a`. Milestone 23 is the next valid milestone.
  `DECISIONS.md` is the new decision register.

### 2026-12-16 — Milestone 18 — Durable event log or outbox (G101)

- **Operator request:** Continue Bulk Milestone Stack Mode after Milestone 17.
  Do not re-ask answered questions; apply recommendations and proceed.
- **Milestone and exit condition:** Milestone 18 / G101. A durable per-mailbox
  event log persists remote-state events, supports at-least-once reads,
  in-order acknowledgement, duplicate suppression, checkpoints, and replay,
  and exposes the operations through the shared contract. The full validation
  suite passes.
- **Questions asked (with recommendations):**
  1. Event log or outbox? Recommendation: event log with consumer checkpoints;
     it directly supports replay and decoupled workers.
  2. Where should events live? Recommendation: the existing metadata database,
     with `sync_events` and `sync_event_checkpoints`.
  3. How should per-mailbox ordering work? Recommendation: a transactional
     mailbox-local sequence, serialized in-process.
  4. How should at-least-once work? Recommendation: reads do not advance the
     checkpoint; acknowledgement does.
  5. How should duplicate suppression work? Recommendation: stable event ids
     and idempotent duplicate acknowledgement.
  6. How should out-of-order acknowledgement behave? Recommendation: reject it
     with `conflict`.
  7. How should replay work? Recommendation: delete the consumer checkpoint
     with `event-checkpoint-reset`.
  8. Should events contain message content? Recommendation: no; store metadata
     and use the existing content operations.
  9. How should remote events avoid client mutations? Recommendation: event
     append only writes the log; it never enqueues operations.
  10. Run limit? Recommendation: complete Milestone 18, report, and stop.
- **Operator answers or explicit delegation:** Prior instruction delegated
  answered and recommendation-only decisions to the agent and required
  continuation under BMSM.
- **Accepted decisions:** Implemented as recommended. Events are durable and
  per-mailbox ordered. Reads are at-least-once. Acknowledgement is in order
  and idempotent. Checkpoints can be reset for replay. Payloads contain
  metadata only. Appending an event never enqueues a client operation.
- **Deferrals and partial-goal treatment:** Event retention and compaction,
  cross-process append serialization beyond SQLite's writer model, and a
  standalone worker binary remain outside this goal. Milestone 11 remains
  deferred.
- **Validation commands and limits:** `cargo fmt --check`, `cargo check`,
  `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test`,
  event-log conformance tests through both adapters, and concurrent-append
  ordering. No live upstream account is required.
- **Outcome:** G101 achieved. Validation passed: 225 library tests, 4 codec
  tests, 16 integration tests, 3 sync-adapter tests, 3 RPC-adapter tests, and 1
  ignored real-client test. Commit `e06d3d5` on `feature/G100-G101-internal-adapters`, merged as `af54b01`.

### 2026-12-16 — Milestone 17 — Dedicated internal RPC or Unix socket (G100)

- **Operator request:** Continue Bulk Milestone Stack Mode after Milestone 16.
  Do not re-ask answered questions; apply recommendations and proceed.
- **Milestone and exit condition:** Milestone 17 / G100. A dedicated
  Unix-domain RPC adapter exposes the G98 contract with version negotiation,
  owned request/response types, streaming content, authentication context,
  shared errors, frame limits, timeouts, and conformance tests. The full
  validation suite passes.
- **Questions asked (with recommendations):**
  1. Unix socket or TCP RPC? Recommendation: Unix-domain socket; it avoids a
     network listener and supports filesystem permissions.
  2. Where should it live? Recommendation: `src/internal/rpc.rs`, sharing
     contract execution with G99 through `src/internal/contract.rs`.
  3. How should framing work? Recommendation: one-byte kind plus a four-byte
     big-endian length; JSON control frames and binary content frames.
  4. How should authentication work? Recommendation: a separate RPC token in
     the first version-and-token handshake.
  5. What permissions should the socket have? Recommendation: mode `0600`.
  6. Should it be enabled by default? Recommendation: no; require
     `--rpc-socket`.
  7. How should content stream? Recommendation: `content-put` declares a
     length and sends a binary frame; `content-get` returns a length and a
     binary frame.
  8. How should backpressure and cancellation work? Recommendation: one frame
     at a time, a maximum frame size, a per-request timeout, and abort active
     connections on shutdown.
  9. How should stale sockets be handled? Recommendation: remove a path only
     when it is a socket; reject regular files.
  10. Run limit? Recommendation: complete Milestone 17, report, then continue
      to Milestone 18 under BMSM.
- **Operator answers or explicit delegation:** Prior instruction delegated
  answered and recommendation-only decisions to the agent and required
  continuation under BMSM.
- **Accepted decisions:** Implemented as recommended. The adapter is a
  Unix-domain socket with mode `0600` and a separate token. It shares contract
  execution and idempotency with G99. It uses length-prefixed frames, enforces
  frame limits and timeouts, and removes its socket on shutdown. The external
  synchronizer remains separate.
- **Deferrals and partial-goal treatment:** A full external synchronizer
  binary, cross-platform Windows transport, and multi-process deployment remain
  outside this goal. G101 remains active and unimplemented. Milestone 11 remains
  deferred.
- **Validation commands and limits:** `cargo fmt --check`, `cargo check`,
  `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test`,
  RPC conformance tests, socket-permission checks, and a manual binary check.
  No live upstream account is required.
- **Outcome:** G100 achieved. Validation passed: 225 library tests, 4 codec
  tests, 16 integration tests, 2 sync-adapter tests, 2 RPC-adapter tests, and 1
  ignored real-client test. Commit `e06d3d5` on `feature/G100-G101-internal-adapters`, merged as `af54b01`.

### 2026-12-16 — Milestone 16 — Custom IMAP synchronization extension (G99)

- **Operator request:** Continue Bulk Milestone Stack Mode after Milestone 15.
  Do not re-ask answered questions; apply recommendations and proceed.
- **Milestone and exit condition:** Milestone 16 / G99. A dedicated internal
  IMAP listener exposes the G98 contract with `X-IMAPCACHE-SYNC`, separate
  authentication, versioning, batch and streaming forms, idempotency keys, and
  conformance tests. The full validation suite passes.
- **Questions asked (with recommendations):**
  1. Where should the adapter live? Recommendation: a new `src/internal`
     module over `MailboxService`.
  2. What transport framing? Recommendation: tagged IMAP-like commands with
     owned JSON request/response DTOs and IMAP literals for content.
  3. How should authentication work? Recommendation: a dedicated sync token,
     independent of client passwords.
  4. Should the listener be enabled by default? Recommendation: no; require
     `--sync-listen` and a token.
  5. Should external bindings be allowed? Recommendation: no; loopback only.
  6. How should idempotency work? Recommendation: optional `request_id` on
     mutations plus natural keys for content publication.
  7. How should batch and streaming be represented? Recommendation:
     `XSYNC BATCH` for JSON envelopes and literal commands for content.
  8. Should the adapter expose credentials? Recommendation: expose only the
     opaque credential reference and non-secret account settings.
  9. What is the external synchronizer boundary? Recommendation: not part of
     this milestone; the adapter endpoint and conformance tests are in scope.
  10. Run limit? Recommendation: complete Milestone 16, report, then continue
      to Milestone 17 under BMSM.
- **Operator answers or explicit delegation:** Prior instruction delegated
  answered and recommendation-only decisions to the agent and required
  continuation under BMSM.
- **Accepted decisions:** Implemented as recommended. The adapter is a
  loopback-only, token-authenticated control plane. It is disabled by default.
  It uses owned DTOs and never accesses database or message-store handles.
  Content uses IMAP literals. Batch uses JSON envelopes. The external
  synchronizer remains separate and is not implemented in this milestone.
- **Deferrals and partial-goal treatment:** A full external synchronizer
  binary, client-facing TLS, and multi-process deployment remain outside this
  goal. G100 and G101 remain active and unimplemented. Milestone 11 remains
  deferred.
- **Validation commands and limits:** `cargo fmt --check`, `cargo check`,
  `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test`,
  adapter conformance tests, and a manual binary check. No live upstream account
  is required.
- **Outcome:** G99 achieved. Validation passed: 224 library tests, 4 codec
  tests, 16 integration tests, 2 sync-adapter tests, and 1 ignored real-client
  test. Commit `bb050c6` on `feature/G99-sync-extension`, merged as `290a5e0`.

### 2026-12-16 — Milestone 15 — Advanced mailbox policies (G94)

- **Operator request:** Promote Milestones 15–18 and run Bulk Milestone Stack
  Mode in that order. Latest instruction: "if a milestone has no open questions
  or they are already answered, do not ask again — continue implementation
  under BMSM."
- **Milestone and exit condition:** Milestone 15 / G94. A mailbox policy
  override can be configured per account and mailbox, validated at startup,
  inherited from account and global defaults, applied to download and retention
  decisions, and reported through diagnostics. The full validation suite
  passes.
- **Questions asked (with recommendations):**
  1. Where should overrides live? Recommendation: nested in the existing TOML
     accounts file.
  2. Should overrides apply to download, retention, or both? Recommendation:
     both.
  3. How should inheritance work? Recommendation: mailbox fields inherit from
     account fields, and account fields inherit from global defaults.
  4. Should wildcard mailbox patterns be supported? Recommendation: no; exact
     names, with `INBOX` case-insensitive.
  5. Should account-level retention be added? Recommendation: yes.
  6. How should policy be reported? Recommendation: startup logs and `--health`.
  7. What should `0` mean? Recommendation: `0` download window means all
     messages; `0` retention disables age-based retention.
  8. Should the global storage limit be overrideable per mailbox?
     Recommendation: no; keep the storage limit global.
  9. Should `download_on_demand = false` be allowed per mailbox?
     Recommendation: yes.
  10. Run limit? Recommendation: complete Milestone 15, report, then continue
      to Milestone 16 under BMSM.
- **Operator answers or explicit delegation:** The operator instructed the agent
  not to re-ask answered questions and to continue implementation under BMSM.
  This is recorded as explicit delegation to apply the recommendations above.
- **Accepted decisions:** Policies are configured in the accounts file. Account
  and mailbox overrides apply to download and retention. Inheritance follows
  mailbox → account → global. Mailbox names match exactly except `INBOX`, which
  is case-insensitive. Wildcards, per-mailbox storage limits, and a policy
  editing UI are deferred. `0` has the documented disable/all semantics.
  Effective policy is logged at startup and included in `--health`.
- **Deferrals and partial-goal treatment:** Wildcard patterns, per-mailbox
  storage limits, policy hot reload, and policy editing UI remain backlog.
  Milestone 11 (G93 SMTP/Outbox) remains deferred and security-sensitive.
- **Validation commands and limits:** `cargo fmt --check`, `cargo check`,
  `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test`,
  targeted policy tests, and a manual `--health` check. No live upstream
  account is required.
- **Outcome:** G94 achieved. Final validation passed: 222 library tests, 4 codec
  tests, 16 integration tests, and 1 ignored real-client test. Implementation
  commit: `1791bf6` on `feature/G94-mailbox-policies`, merged as `9ad2e3a`.

### 2026-12-16 — Milestones 15–18 — Promotion for Bulk Milestone Stack Mode

- **Operator request:** "Keep Milestone 11 deferred. Promote Milestones 15, 16,
  17, and 18 to active and run Bulk Milestone Stack Mode in that order. Ask the
  Milestone Mode questions for each milestone before implementation. Use my
  answers or explicit delegation for each milestone."
- **Milestones and exit conditions:** Milestone 15 (G94, advanced mailbox
  policies), Milestone 16 (G99, custom IMAP synchronization extension),
  Milestone 17 (G100, dedicated internal RPC or Unix socket), and Milestone 18
  (G101, durable event log or outbox), in that order.
- **Questions asked:** Milestone Mode question batches will be asked and
  recorded separately for each milestone before its implementation begins.
- **Operator answers or explicit delegation:** Promotion and ordering accepted.
  Milestone 11 remains deferred. Per-milestone M3 answers are pending.
- **Deferrals and partial-goal treatment:** Milestone 11 (G93, SMTP and Outbox)
  remains deferred. G102 remains deferred backlog. No goal is reassigned.
- **Validation commands and limits:** Documentation-only promotion. No
  implementation branch was created. Future validation per milestone:
  `cargo fmt --check`, `cargo check`,
  `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test`,
  plus milestone-specific protocol, persistence, concurrency, and security
  tests.
- **Result:** Milestones 15–18 are active. Milestone 15 is selected first.
  Implementation is blocked until its M3 answers are recorded.

### 2026-12-16 — Milestone 19 — IMAP client compatibility completion

- **Operator request:** "use your recommendations and as well as record all
  questions/all answers/accepted answers in some documentation, may be some
  decision registry or EPISODIC memory or combined. go ahead"
- **Milestone and exit condition:** Milestone 19, IMAP client compatibility
  completion. Exit condition: clients can append to, delete, rename, and copy
  or move into local-only mailboxes without queuing invalid upstream
  operations, and can recognize Sent, Drafts, Trash, and Junk through
  SPECIAL-USE; the full validation suite passes.
- **Questions asked (with recommendations):**
  1. Which milestone should be promoted? Recommendation: add Milestone 19 with
     G103–G106. Alternative: promote Milestone 11, which is security-sensitive.
  2. Should APPEND be local-only in this milestone? Recommendation: yes;
     queued upstream APPEND remains backlog.
  3. Should DELETE and RENAME remain local-only? Recommendation: yes; remote
     mailbox mutations remain unsupported.
  4. Should COPY/MOVE to a local-only destination stay local? Recommendation:
     yes; no upstream operation may be queued for a local-only destination.
  5. Should SPECIAL-USE flags be advertised? Recommendation: yes, for matching
     mailbox names.
  6. Run limit? Recommendation: complete Milestone 19, report, then ask before
     Milestone 11 because SMTP is security-sensitive.
- **Operator answers or explicit delegation:** "use your recommendations".
  All six recommendations are accepted.
- **Accepted decisions:** Milestone 19 is promoted with required goals G103,
  G104, G105, and G106. APPEND targets local-only mailboxes only. DELETE and
  RENAME target local-only mailboxes only. COPY/MOVE to a local-only
  destination is local and queues no upstream operation; moving or copying
  from a local-only mailbox to an upstream mailbox is rejected. SPECIAL-USE is
  advertised for recognized Sent, Drafts, Trash, and Junk names. The run stops
  after Milestone 19.
- **Deferrals and partial-goal treatment:** Upstream queued APPEND is backlog.
  Milestone 11 (G93 SMTP/Outbox) remains deferred and security-sensitive.
  Milestones 15–18 and G102 remain deferred.
- **Validation commands and limits:** `cargo fmt --check`, `cargo check`,
  `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test`,
  targeted protocol integration tests, and post-merge verification. No live
  upstream account is required.
- **Outcome:** G103, G104, G105, and G106 are achieved and merged. Final
  validation passed: 213 library tests, 16 integration tests, 4 codec tests,
  and 1 ignored real-client test. Implementation commits: `d5f91ef` (G103),
  `3f0037f` (G104), `59ba90c` (G105), `b24be16` (G106). The run stopped after
  Milestone 19 as accepted.

### 2026-12-16 — Milestones 11 and 20 — SMTP/Outbox and QRESYNC promotion

- **Operator request:** "OK complete these all", referring to G93 (SMTP and
  persistent Outbox), G102 (full QRESYNC/VANISHED synchronization), and G36
  (QRESYNC/CONDSTORE).
- **Milestones and exit conditions:** Milestone 11 (G93) and Milestone 20
  (G102). Milestone 11 exits when locally composed messages can be stored in a
  persistent Outbox and submitted in the background with retries and status.
  Milestone 20 exits when `VANISHED` removes expunged messages without a full
  UID scan and fallback synchronization still works.
- **Questions asked (with recommendations):** The operator had already promoted
  both goals explicitly. No further scope questions were material. Security
  recommendations applied: TLS by default, plaintext only with explicit
  `allow_plaintext`, certificate and hostname verification, no secrets in logs,
  and no SMTP mechanisms beyond PLAIN/LOGIN.
- **Operator answers or explicit delegation:** "complete these all".
- **Accepted decisions:** G93 and G102 are promoted and implemented. G36 is
  completed by G102. The Outbox is account-scoped and local-only. QRESYNC uses
  a short-lived raw `async-imap` client connection because the crate does not
  expose QRESYNC on an authenticated `Session`.
- **Deferrals and partial-goal treatment:** No formal goal remains deferred.
  Backlog items without milestone assignment remain backlog: upstream queued
  APPEND, local client TLS, policy hot reload, policy editing UI, per-mailbox
  storage limits, and similar future work.
- **Validation commands and limits:** `cargo fmt --check`, `cargo check`,
  `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`.
  No live upstream IMAP or SMTP account is required; TLS and protocol behavior
  use in-process test servers.
- **Outcome:** G93, G102, and G36 are achieved. Milestones 11 and 20 are
  complete.

### 2026-12-16 — Milestone 21 — Remaining backlog assignment

- **Operator request:** "create Goals for remaining backlog and assign them to a
  milestone first", after documenting the security problem and merging the
  G93/G102 work.
- **Milestone and exit condition:** Milestone 21, Remaining Backlog Completion.
  Exit condition: G107–G113 are implemented, tested, and documented, including
  the G109 security review, and the full validation suite passes.
- **Questions asked (with recommendations):** None. The operator asked for goal
  creation and milestone assignment before implementation. Scope was taken from
  the previously documented backlog.
- **Operator answers or explicit delegation:** Create goals and assign them to
  a milestone first.
- **Accepted decisions:** G107 (queued upstream APPEND), G108 (upstream DELETE
  and RENAME), G109 (local client TLS), G110 (policy hot reload), G111 (policy
  editing interface), G112 (per-mailbox storage limits), and G113
  (local-destination move policy) are created and assigned only to Milestone
  21. G111 is specified as an operator interface; a web UI is not required.
  G109 is security-sensitive. G114 (structured CLI subcommands) was added by
  operator request before implementation and assigned only to Milestone 21.
- **Deferrals and partial-goal treatment:** No goal is deferred. All eight goals
  are `⬜ Not achieved`.
- **Validation commands and limits:** Documentation-only goal and milestone
  creation. No implementation branch was created and no code validation was
  required beyond the post-merge suite.
- **Outcome:** Milestone 21 is assigned and not started. It is the next valid
  milestone.

### 2026-12-16 — Milestone 21 — CLI subcommand goal added

- **Operator request:** Before starting Milestone 21, add a requirement and goal
  to implement subcommands and further nested subcommands for `server`, policy
  editing (G111), and other operator areas that need them.
- **Milestone and exit condition:** Milestone 21. The exit condition is
  unchanged and now includes G114.
- **Questions asked (with recommendations):** None. This is a scope addition
  requested before implementation.
- **Operator answers or explicit delegation:** Add the requirement and goal
  before starting the milestone.
- **Accepted decisions:** G114 is created and assigned only to Milestone 21.
  The required command groups are `server`, `config`, `account`, `policy`,
  `sync`, `outbox`, `cache`, and `internal`. G111 uses `policy show`, `set`,
  `unset`, and `validate`. Legacy bare invocation and `--health` remain
  compatibility aliases. Further nested subcommands are added by the goal that
  owns the operation.
- **Deferrals and partial-goal treatment:** No goal is deferred. G114 is
  `⬜ Not achieved`.
- **Validation commands and limits:** Documentation-only scope addition. No
  implementation branch was created.
- **Outcome:** Milestone 21 now has eight goals: G107–G114.

### 2026-12-16 — Milestone 21 — M3 answers and execution authorization

- **Operator request:** "use your recommendations" for the complete Milestone 21
  question batch.
- **Milestone and exit condition:** Milestone 21, Remaining Backlog Completion.
  Every mapped goal is implemented, tested, and documented, G109 completes the
  security review, and the full validation suite passes.
- **Questions asked (with recommendations):**
  1. Keep all eight goals? Recommendation: keep G107–G114.
  2. Implement G114 first with the documented command tree? Recommendation: yes.
  3. G107 APPEND reconciliation? Recommendation: store content, use UIDPLUS,
     otherwise targeted sync and Message-ID/size/date reconciliation.
  4. G108 offline DELETE/RENAME? Recommendation: yes, with pending state and
     rollback or conflict recording.
  5. G109 TLS design? Recommendation: rustls, certificate/key paths, TLS 1.2/1.3,
     TLS required, no client certificates, loopback default, fail closed.
  6. G110 reload trigger? Recommendation: SIGHUP plus `config reload`, no
     filesystem watcher.
  7. G111 CLI-only policy editing? Recommendation: yes, with an overlay file and
     atomic validated writes.
  8. G112 storage limit shape? Recommendation: `storage_limit_bytes`, zero or
     omitted disables, enforce mailbox and global limits, report in health.
  9. G113 move policy? Recommendation: `reject`, `copy_only`,
     `move_after_copy`, default `reject`.
  10. Additive migrations? Recommendation: yes, automatic migration and
      documented recovery.
  11. In-process test servers and generated certificates? Recommendation: yes.
  12. Complete all eight goals? Recommendation: yes, then stop and report.
- **Operator answers or explicit delegation:** "use your recommendations". All
  twelve recommendations are accepted.
- **Accepted decisions:** Execute G114, G107, G108, G109, G110, G111, G112, and
  G113 in that order. G114 is the CLI foundation. G109 security-sensitive design
  is approved as described. Existing bare invocation and `--health` remain
  compatibility aliases. All schema changes are additive. No live upstream or
  SMTP account is required for validation.
- **Deferrals and partial-goal treatment:** No goal is deferred. A goal that
  cannot be completed without changing this scope stops the run.
- **Validation commands and limits:** Per goal and after each merge:
  `cargo fmt --check`, `cargo check`,
  `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`.
  Push each validated merge to `origin/agent/master`.
- **Outcome:** Authorization granted for the full Milestone 21 run.

### 2026-12-16 — Milestone 14 — Registry reconciliation (documentation only)

- **Operator request:** Start Bulk Milestone Stack Mode.
- **Milestone and exit condition:** Milestone 14, Testing and validation. Exit
  condition: the automated suite covers unit, integration, real-client,
  degraded-connectivity, and two-account acceptance scenarios and passes
  reproducibly.
- **Questions asked (with recommendations):** None. This entry reconciles
  stale registry text with the existing G86–G92 evidence before milestone
  selection, as required by WORKFLOW.md S2.
- **Operator answers or explicit delegation:** Not applicable; no
  implementation branch was created.
- **Deferrals and partial-goal treatment:** G102 remains deferred backlog and is
  not required by Milestone 14. G93 is assigned only to Milestone 11;
  Milestone 15 owns G94 only.
- **Validation commands and limits:** Documentation-only consistency fix. No
  code validation was required.
- **Result:** Milestone 14 is recorded complete. No non-deferred milestone
  remains incomplete; Milestones 11 and 15–18 remain deferred pending operator
  promotion.

### 2026-12-16 — Milestone 14 — Testing and validation

- **Operator request:** Start Bulk Milestone Stack Mode.
- **Milestone and exit condition:** Milestone 14, Testing and validation. Exit
  condition: the automated suite covers unit, integration, real-client,
  degraded-connectivity, and two-account acceptance scenarios and passes
  reproducibly.
- **Questions asked (with recommendations):** Whether to keep all G86–G92 in
  the milestone; how to expose the test harness; whether to run real clients;
  how to treat QRESYNC in G89; how to simulate two accounts and degraded
  connectivity; the run limit; and whether to add CI.
- **Operator answers or explicit delegation:** Keep all G86–G92 in Milestone
  14 and use the recommendations. Defer the QRESYNC part of G89 to the end.
  Use account-prefixed mailbox names and serve multiple upstream accounts
  simultaneously. Stop after Milestone 14.
- **Deferrals and partial-goal treatment:** Full QRESYNC/VANISHED
  synchronization is not implemented. G89 is ordered last and tests the
  implemented UID/CONDSTORE fallback paths plus QRESYNC capability detection;
  full QRESYNC remains future work. Real-client tests stay opt-in because Mutt,
  Alpine, and Emacs are not installed. Deferred milestones 15–18 are skipped.
- **Validation commands and limits:** `cargo fmt --check`, `cargo check`,
  `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test`, and
  the opt-in real-client test where the tools are available. No live upstream
  account is required.
- **Result:** G86–G92 achieved. The suite now covers reusable integration
  fixtures, UID/UIDVALIDITY mapping, transactions and failed writes, large
  messages, protocol flows, offline and degraded upstream behavior, and a
  two-account acceptance workflow with account-prefixed mailboxes served
  simultaneously. Full QRESYNC/VANISHED remains deferred as G102; G36 stays
  partial. Real-client tests remain opt-in.

### 2026-12-16 — Milestone 12 — Large-message memory and adapter milestones

- **Operator request:** Resolve G78. Document that G99, G100, and G101 are
  implemented using the G98 contract and that each also needs an external
  synchronizer. Put the adapters in separate milestones.
- **Milestone and exit condition:** Milestone 12 for G78. Milestones 16, 17,
  and 18 are deferred adapter milestones. Milestone 12 is complete when G78
  streams large sections and enforces explicit size and concurrency limits.
- **Questions asked (with recommendations):** Whether to stream MIME parts
  through a new parser or bound the existing `mailparse` path; whether adapter
  goals share one milestone or use one milestone each. Recommendation: keep
  `mailparse` and bound it, and give each adapter its own milestone.
- **Operator answers or explicit delegation:** The operator directed G78
  resolution and separate adapter milestones, and required the external
  synchronizer dependency to be documented.
- **Deferrals and partial-goal treatment:** G99, G100, and G101 remain deferred
  in Milestones 16, 17, and 18. MIME-part extraction remains buffered but is
  bounded by `max_fetch_bytes`; full-message, header, and body sections stream.
- **Validation commands and limits:** `cargo fmt --check`, `cargo check`,
  `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`.
  No live upstream account is required.
- **Result:** G78 is complete in `9088a88`; Milestone 12 is complete.

### 2026-12-16 — Milestone 12 — M1-service ownership boundary

- **Operator request:** Adopt the boundary where M1-service owns mailbox data,
  S1 uses a typed internal API, and S1 does not touch M1 tables or message
  files. Make the decision extendible to a custom IMAP synchronization
  extension (2b), a dedicated internal RPC or Unix socket (3a), and a durable
  event log or outbox (3c). Document those adapters now and implement them
  later.
- **Milestone and exit condition:** Milestone 12. This branch implements G98
  only. The milestone remains incomplete until G78 is also resolved.
- **Questions asked (with recommendations):** M1/S1 boundary; direct database
  access; remote-state versus client-mutation intent; queue ownership;
  checkpoint ownership; process separation; validation scope.
- **Operator answers or explicit delegation:** The operator approved the
  M1-service ownership boundary and directed implementation.
- **Deferrals and partial-goal treatment:** G78 remains `🟡 Partial` and is not
  part of this branch. The seven G78 decisions remain open. G99 (custom IMAP
  synchronization extension), G100 (internal RPC or Unix socket), and G101
  (durable event log or outbox) are documented as deferred future adapters.
- **Validation commands and limits:** `cargo fmt --check`, `cargo check`,
  `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`.
  No live upstream account is required.

### 2026-12-15 — Milestone 10 — Offline Modifications

- **Operator request:** Use the recommended answers for Milestone 10, and
  decide how milestones and goals are managed.
- **Milestone and exit condition:** Milestone 10, Offline Modifications.
  Exit condition: supported offline modifications are reliably synchronized
  upstream.
- **Questions asked (with recommendations):** G74 scope (broaden copy/move
  conflict handling); conflict-resolution policy (no silent overwrite, keep
  operator-visible conflict); APPEND (out of scope); schema (reuse existing
  fields, no migration); later partial goals (do not touch until their
  milestone); run limit (complete Milestone 10, then ask again); validation
  (full suite plus targeted replay/conflict tests, no live account).
- **Operator answers or explicit delegation:** "use your recommendations."
  All recommendations are accepted.
- **Deferrals and partial-goal treatment:** APPEND is out of scope. G78 and G92
  remain in their own milestones and are not part of this run. G74 is the only
  required goal for this iteration.
- **Validation commands and limits:** `cargo fmt --check`, `cargo check`,
  `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test`.
  Stop after Milestone 10 and ask for the Milestone 12 decision record.
- **Result:** G74 is complete in `56545e8`; Milestone 10 is complete
  after merge `138ec60`.

# 17. Development Rules for Coding Agents

Any coding agent working on this repository must follow these rules.

1. Read `README.md`, `REQUIREMENTS.md`, `DESIGN.md`, and `IMPLEMENTATION_PLAN.md` before making architectural changes.
2. Treat `REQUIREMENTS.md` as the authoritative source of functional requirements.
3. Treat `DESIGN.md` as the authoritative source of architecture.
4. Treat this document as the implementation strategy and technology decision record.
5. Do not revive obsolete command-interception designs unless explicitly requested.
6. Do not introduce a new IMAP parser/server implementation without evaluating the existing-server strategy.
7. Do not couple the local mailbox model to a particular server crate.
8. Do not couple message storage to the IMAP protocol implementation.
9. Do not implement synchronization as a side effect of individual client requests.
10. Do not silently change UID or UIDVALIDITY semantics.
11. Do not invent APIs or assume crate interfaces.
12. Inspect actual dependency documentation and source before using an API.
13. Make small changes and compile/test after each meaningful step.
14. Keep tests for all important state transitions.
15. Update this document when an implementation decision is approved or superseded.
16. Do not make large architectural changes without documenting the rationale.

# 18. Implementation Decision Record

Concrete technology decisions are recorded here and tracked in `DECISIONS.md`.

Use the following format:

```text
Decision:
Selected technology:
Version:
Alternatives considered:
Reason for selection:
Constraints:
Known limitations:
Date:
```

## 18.1 Current Decision Status

| Decision | Status | Decision IDs |
|---|---|---|
| Rust | Selected | D002 |
| Tokio-based asynchronous architecture | Selected and in use | D006 |
| Front-facing IMAP protocol foundation | Implemented: project-owned session layer; `imap-codec` is dev-only | D003, D051 |
| Upstream Rust IMAP client | Implemented: `async-imap` 0.12.0 with `runtime-tokio` | D006, D032 |
| Database | Implemented: SQLite via SeaORM 2.0.4; PostgreSQL/MySQL deferred | D004, D035, D049 |
| ORM | Implemented: SeaORM 2.0.4 | D004 |
| Message storage | Implemented: filesystem with atomic publication | D005 |
| Search engine | Implemented: SQLite FTS5 inside `src/database/search.rs`, behind the service search API | D016 |
| Configuration format | Implemented: TOML; complete file loading and account import | D007, D010 |
| Multiple upstream accounts | Implemented; database-authoritative with stable UUIDs | D007, D024, D025 |
| Credential storage | Runtime-only memory store keyed by `auth_reference`; prompt, protected file/descriptor, and environment fallback; nothing persisted (G124) | D023, D066, D067 |
| SMTP implementation | Implemented (G93) | D020, D034, D063 |
| Operator web GUI | Implemented: axum 0.8, loopback only | D065 |
| Native desktop GUI | Implemented: eframe/egui 0.38.1 | D065 |

## 18.2 Legacy decision records

These records preserve the original implementation-plan rationale. Their
`D1`–`D9` labels are legacy and are not the canonical decision IDs. Do not cite
them outside this historical section. The current status and links are in
`DECISIONS.md`.

| Legacy ID | Canonical decision IDs |
|---|---|
| D1 | D003, D051 |
| D2 | D005 |
| D3 | D007, D010 |
| D4 | D002, D006 |
| D5 | D007, D024, D025 |
| D6 | D004, D035, D049 |
| D7 | D006, D032 |
| D8 | D011, D023, D030, D031 |
| D9 | D007, D008, D009, D010, D021, D022, D029, D030, D031, D036, D037, D038, D042, D043, D044 |

### Legacy D1 — Front-facing IMAP protocol foundation

```text
Decision:          Front-facing IMAP protocol foundation
Selected technology: project-owned session layer in src/server
Version:           implementation in repository; imap-codec 2.0.0-alpha.10
                   remains a dev-dependency for smoke tests
Alternatives:      rusmes-imap 0.0.1, elektromail 0.1.1, stalwart 0.16.0,
                   imap-proto 0.17.0, imap-codec + imap-types + imap-next
Reason:            No embeddable Rust IMAP server with a pluggable mailbox
                   backend and a license compatible with MIT OR Apache-2.0 was
                   found. The project therefore owns the literal-aware parser,
                   response encoder, session state, and LocalBackend adapter.
                   MailboxService keeps storage and synchronization independent
                   of protocol types.
Constraints:       The protocol layer must remain covered by literal, UID,
                   IDLE, malformed-input, and real-client tests. Any future
                   adoption of imap-codec or imap-next must re-evaluate their
                   alpha APIs and compatibility.
Known limitations: None for the implemented foundation. Local client TLS is
                   optional (G109); upstream APPEND/DELETE/RENAME are
                   implemented (G107, G108).
Date:              2026-12-15; architecture note updated 2026-12-15.
```

### Legacy D2 — Message storage

```text
Decision:          Persistent message content storage
Selected technology: Local filesystem
Version:           std::fs (no external dependency)
Alternatives:      Embedded object store; database BLOBs
Reason:            Simple, portable, and streamable. Atomic publication uses a
                   temporary file, flush, and rename. Content is kept separate
                   from metadata.
Constraints:       Storage references are path-safe opaque names. Database
                   linkage, recovery, usage reporting, and retention/eviction
                   are implemented.
Known limitations: Directory-permission hardening is implemented (G83).
Date:              2026-12-15
```

### Legacy D3 — Configuration format

```text
Decision:          Configuration file format
Selected technology: TOML
Version:           serde 1.0.230; toml 1.2.3
Alternatives:      YAML, JSON, environment variables only
Reason:            TOML is readable, has stable Rust support, expresses nested
                   account and policy settings cleanly, and avoids YAML's
                   implicit typing pitfalls.
Constraints:       Validation remains explicit and must reject unsafe values.
                   Secrets must not be written to ordinary configuration logs.
Known limitations: Complete application configuration is loaded from TOML.
                   Account definitions are database-authoritative and use
                   versioned metadata-only import/export (G115). Credentials
                   remain opaque references.
Date:              2026-12-15
```

### Legacy D4 — Rust and async runtime

```text
Decision:          Implementation language and async runtime
Selected technology: Rust stable; Tokio 1.x
Version:           Rust stable (verified on 1.100.1); Tokio 1.x
Alternatives:      async-std
Reason:            Tokio is the de-facto standard for async networking in Rust
                   and is supported by the selected IMAP crates.
Constraints:       Async tasks must have explicit lifecycle and failure handling.
Known limitations: None; upstream networking and the synchronization runtime
                   are implemented.
Date:              2026-12-15
```

### Legacy D5 — Multiple upstream IMAP accounts

```text
Decision:          Multiple upstream IMAP accounts
Selected approach: One local IMAP endpoint serving a configured list of named
                   accounts. Each account has independent connection,
                   authentication, TLS, synchronization, status, and policy
                   overrides. Mailboxes are exposed under an account-scoped
                   namespace.
Alternatives:      One process per account; one local listener port per
                   account; a single merged mailbox namespace without account
                   prefixes.
Reason:            Users commonly have multiple IMAP providers. A named
                   account list keeps one local endpoint while preserving
                   account identity and preventing mailbox/message collisions.
Constraints:       Account local names are unique and stable. Every mailbox and
                   message is account-scoped. One account failure must not stop
                   other accounts. Local authentication must authorize access
                   per account. The initial namespace is `<account>/<remote-mailbox>`.
Known limitations: Namespace syntax and local authentication are implemented.
                   Advanced per-mailbox policies are implemented (G94).
Date:              2026-12-15
```


### Legacy D6 — Metadata database and ORM

```text
Decision:          Metadata database and ORM
Selected technology: SQLite default; SeaORM 2.0.4 + sea-orm-migration 2.0.4
Alternatives:      Diesel 2.4.1; SQLx 0.9.1 (query library, not an ORM);
                   custom embedded storage
Reason:            SeaORM is async, supports SQLite, PostgreSQL, and MySQL,
                   provides migrations and entity mapping, and matches the
                   project's Tokio direction. SQLite is the default embedded
                   database; PostgreSQL and MySQL are deferred until their
                   driver features and test infrastructure are enabled.
Constraints:       Domain models remain project-owned and are mapped at the
                   database boundary. SQLite uses WAL, foreign_keys = ON,
                   busy_timeout = 5s, and five connections. Database credentials
                   are supplied through environment references, not inline
                   TOML passwords.
Known limitations: Only SQLite is enabled; PostgreSQL and MySQL remain
                   deferred (D035, D049). Core schema and repositories are
                   implemented. Database directory permissions are implemented
                   (G83).
Date:              2026-12-15
```

### Legacy D7 — Upstream IMAP client

```text
Decision:          Upstream IMAP client
Selected technology: async-imap 0.12.0 with runtime-tokio
Version:           async-imap 0.12.0; tokio-rustls 0.26; rustls 0.23;
                   rustls-native-certs 0.8
Alternatives:      imap 3.0.0-alpha.15; imap-next 0.3.4 client flow;
                   imap-proto plus a custom session layer
Reason:            async-imap is actively maintained, licensed MIT OR
                   Apache-2.0, and provides the required Tokio-compatible
                   session operations: LOGIN, CAPABILITY, LIST, EXAMINE,
                   UID FETCH, UID SEARCH, IDLE, literals, and partial FETCH.
                   imap-next is lower-level and would require a larger custom
                   client flow; the synchronous imap crate does not match the
                   Tokio runtime.
Constraints:       The client uses rustls with mandatory certificate and
                   hostname verification. Message literals are buffered by
                   async-imap, so a maximum message size is enforced before
                   download. Plaintext-only upstream connections are rejected
                   in Milestone 4. The project-owned UpstreamSource boundary
                   remains async and library-independent.
Known limitations: Large-message streaming is not provided by async-imap;
                   oversized messages are rejected rather than partially
                   downloaded. A lower-level streaming client can be added
                   later without changing the domain model.
Date:              2026-12-15
```

### Legacy D8 — Upstream credential and TLS handling

```text
Decision:          Credential references and TLS trust
Selected approach: Environment variables keyed by auth_reference; rustls
                   native certificate store; optional IMAPCACHEPROXY_CA_FILE
Alternatives:      Plaintext TOML passwords; OS keyring; custom credential
                   database
Reason:            Environment references avoid persisting secrets in the
                   repository or metadata database, keep the account record
                   safe to log, and work in containers and service managers.
                   Native roots respect the host trust store. An optional CA
                   file supports private and test servers without weakening
                   verification.
Constraints:       The normalized environment key is
                   IMAPCACHEPROXY_PASSWORD_<AUTH_REFERENCE>. Secrets are wrapped
                   in a redacted, zeroizing type. Authentication failures must
                   be distinguishable from network and TLS failures. No
                   insecure certificate bypass is allowed. Credentials must
                   never appear in logs or error messages.
Known limitations: OS keyring integration is not implemented. The environment
                   must be protected by the service manager or container
                   runtime.
Date:              2026-12-15
```

### Legacy D9 — Account ownership, cached-only access, and credential vault

```text
Decision:          Account and credential ownership
Selected approach: Metadata database is authoritative for accounts; account
                   lifecycle managed through the `account` CLI; metadata-only
                   import/export; local Unix control socket for runtime changes;
                   cached-only accounts are retained but denied by default and
                   read-only when enabled; credentials encrypted with
                   Argon2id-derived envelope keys and a separate vault
                   passphrase; multiple local vault users with per-user wrapped
                   account keys and per-account authorization.
Alternatives:      Keep accounts in TOML; serve removed accounts automatically;
                   store plaintext secrets; encrypt secrets directly with the
                   local login password; environment-only credentials.
Reason:            Database ownership supports runtime account changes and
                   stable cache reattachment. Metadata-only export avoids
                   leaking secrets. Default denial prevents stale-account data
                   exposure. Envelope encryption avoids re-encrypting secrets
                   on passphrase change and limits each account key's exposure.
                   A separate vault passphrase avoids coupling IMAP login to
                   credential decryption.
Constraints:       No custom cryptography. No secrets in argv, logs, or
                   plaintext database columns. Unix-domain control socket only.
                   Locked server must not synchronize or authenticate upstream.
                   Cached message content and account metadata are not
                   encrypted.
Known limitations: Cached message content is not encrypted. Failed-unlock
                   rate limiting is not implemented. OAuth, Kerberos, and
                   client-certificate support require provider implementations
                   and verification against the upstream client API.
Date:              2026-12-15
```

# 19. Final Implementation Direction

The implementation uses a project-owned IMAP session layer for client-facing
protocol handling. Milestone 1 found no suitable embeddable Rust IMAP server
with a pluggable mailbox backend and a compatible license.

The project owns:

- The client-facing protocol layer.
- Mailbox data models.
- Persistent metadata.
- Message storage.
- Cache policy.
- Upstream synchronization.
- Local search.
- Offline operation.
- Pending operation management.

The upstream IMAP client is responsible for remote communication.

The implementation must preserve the separation between these components. In
particular, the protocol layer must depend on `MailboxService` rather than on
database entities, filesystem paths, or synchronization internals.

**The fundamental design decision remains to synchronize mail into a local
mailbox and serve that mailbox through IMAP, rather than intercepting and
caching individual upstream commands.**

