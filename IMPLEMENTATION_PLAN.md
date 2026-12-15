# IMAP Caching Proxy — Implementation Plan

**Document:** `IMPLEMENTATION_PLAN.md`  
**Status:** Proposed implementation strategy  
**Parent documents:** `REQUIREMENTS.md`, `DESIGN.md`

---

# 1. Purpose

This document defines the implementation strategy for the IMAP caching proxy.

It translates the requirements and architecture into an engineering plan covering:

- Selection and integration of an existing Rust IMAP server.
- Internal module boundaries.
- Database and message storage implementation.
- Upstream IMAP client implementation.
- Synchronization engine.
- Cache management.
- Offline operation.
- Testing and validation.
- Development milestones.

This document is also the place to record concrete technology decisions as they are evaluated and approved.

A technology mentioned as a candidate is not considered selected.

Implementation must follow the architectural decisions established in `REQUIREMENTS.md` and `DESIGN.md`.

# 2. Confirmed Implementation Direction

The following decisions are established.

| Area | Decision |
|---|---|
| Programming language | Rust |
| Application type | IMAP caching proxy |
| Client-facing protocol | Existing Rust IMAP server implementation |
| Local mailbox | Implemented by this project |
| Message storage | Persistent local storage |
| Mailbox metadata | Persistent database |
| Upstream communication | IMAP client implementation |
| Synchronization | Independent background engine |
| Client connectivity | Local IMAP endpoint |
| Offline operation | Supported |
| Architecture | Modular Rust application |
| SMTP | Future extension |
| Outbox | Future extension |

## 2.1 Fundamental Implementation Rule

Do not implement a complete IMAP server protocol from scratch unless evaluation demonstrates that no suitable existing implementation can be adapted.

Prefer the following approach:

1. Select an existing Rust IMAP server implementation.
2. Integrate its protocol handling into the application.
3. Implement an adapter between its mailbox interface and our local mailbox backend.
4. Keep our database, message storage, and synchronization engine independent of that server.
5. Avoid adopting the selected server's storage model unless there is a compelling reason.

The selected IMAP server must be replaceable without redesigning the local mailbox system.

# 3. Existing Rust IMAP Server Evaluation

## 3.1 Objective

Find an existing Rust IMAP server implementation that can act as the front-facing server.

The main evaluation criterion is not merely protocol support.

It must be possible to connect its IMAP command handlers to our own persistent mailbox backend.

The selected implementation should ideally be reusable as a Rust library rather than requiring us to run a separate mail server process.

## 3.2 Candidate Evaluation

The following are initial candidates for investigation. They are not approved dependencies.

### Candidate A: rusmes-imap

Repository/package:

- https://docs.rs/rusmes-imap/
- https://crates.io/crates/rusmes-imap

Reasons to investigate:

- Rust server implementation using Tokio.
- Advertises IMAP4rev2 and IMAP4rev1 support.
- Includes FETCH, SEARCH, STORE, COPY, MOVE, EXPUNGE, and UID commands.
- Includes IDLE.
- Includes CONDSTORE and QRESYNC support.
- Exposes server, session, command, response, and handler modules.

Important concern:

Its dependency list includes companion `rusmes-storage`, `rusmes-auth`, and other RusMES components.

We must inspect whether its handlers can be adapted to an independent mailbox backend without importing or depending heavily on its storage architecture.

Initial assessment: Worth investigating, but backend coupling and project maturity must be evaluated.

### Candidate B: elektromail

Repository/package:

- https://gitlab.com/elektroladen/elektromail
- https://docs.rs/elektromail/

Reasons to investigate:

- Rust IMAP4rev2 server.
- SQLite persistence option.
- Includes an RFC 9051 compliance test harness.
- Provides an existing server implementation that may be useful for understanding integration and testing.

Important concerns:

- It is described as a minimal server for local development and testing.
- Its default storage is in-memory.
- It already has its own SQLite storage implementation.
- It may not provide the backend abstraction required by this project.

Initial assessment: Useful as a reference and possible prototype, but production suitability and backend extensibility require investigation.

### Candidate C: LightMail

Repository:

- https://github.com/il4mb/lightmail

Reasons to investigate:

- Rust-based asynchronous IMAP server.
- Has a documented architecture and storage design.
- Uses separate metadata and message-body storage concepts.

Important concerns:

- Its storage architecture is oriented around its own database and S3 storage.
- Its protocol implementation may be tightly coupled to its server architecture.
- Its suitability as an embeddable library must be established.

Initial assessment: Useful for architectural study and possible code reuse evaluation.

### Candidate D: Stalwart Mail Server

Repository:

- https://github.com/stalwartlabs/stalwart

Reasons to investigate:

- Mature, extensive Rust mail-server architecture.
- Provides IMAP4rev1 and IMAP4rev2 support.
- Has substantial protocol and storage functionality.

Important concerns:

- It is a complete mail-server platform rather than a small IMAP server library.
- Its architecture and storage abstractions may be much larger than needed.
- Embedding only its IMAP server functionality may not be practical.

Initial assessment: Study its architecture, but do not assume it is suitable for direct embedding.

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

The adapter translates the selected server's mailbox API into our internal mailbox API.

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
name
upstream_host
upstream_port
security_mode
username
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

The configuration layer must allow users to change these policies.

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

Use a configuration file with sensible defaults.

Configuration must support:

- Local IMAP bind address and port.
- Upstream account definitions.
- TLS settings.
- Authentication configuration.
- Database path.
- Message storage path.
- Synchronization intervals.
- Download policy.
- Retention policy.
- Connection limits.
- Logging.
- Cache limits.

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

- Define account model.
- Define mailbox model.
- Define message model.
- Define message identity.
- Define content availability states.
- Define mailbox backend interfaces.
- Define storage interfaces.
- Define synchronization interfaces.

**Exit condition:** Internal models and interfaces compile and have unit tests without depending on a specific IMAP server's internal types.

## Milestone 3 — Persistent Metadata and Message Storage

- Select database.
- Implement schema and migrations.
- Implement account and mailbox persistence.
- Implement message metadata persistence.
- Implement filesystem message storage.
- Implement atomic message publication.
- Implement storage recovery.

**Exit condition:** Messages and metadata survive application restarts and storage tests pass.

## Milestone 4 — Upstream IMAP Connectivity

- Select upstream IMAP client library.
- Implement secure connection.
- Implement authentication.
- Discover capabilities.
- List mailboxes.
- Select mailboxes.
- Fetch message metadata and headers.

**Exit condition:** The application can discover an upstream mailbox and persist its metadata.

## Milestone 5 — Initial Synchronization

- Implement initial synchronization.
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

- Integrate the selected server.
- Implement backend adapter.
- Implement authentication.
- Implement mailbox listing.
- Implement SELECT and EXAMINE.
- Implement SEARCH.
- Implement FETCH.
- Implement UID semantics.
- Implement IDLE notifications.

**Exit condition:** A real IMAP client can browse and retrieve locally stored messages.

## Milestone 8 — Offline Read Operation

- Test without upstream connectivity.
- Serve cached mailbox metadata.
- Serve cached headers.
- Serve complete cached messages.
- Implement correct unavailable-content behaviour.
- Implement local search.

**Exit condition:** Existing clients can use locally available mail while upstream is unavailable.

## Milestone 9 — Background Synchronization

- Implement scheduler.
- Implement periodic synchronization.
- Implement IDLE where supported.
- Implement retry and reconnect.
- Implement reconciliation.
- Implement status reporting.

**Exit condition:** The local mailbox stays synchronized independently of client activity.

## Milestone 10 — Offline Modifications

- Implement persistent operation queue.
- Implement local flag changes.
- Implement deletion and movement.
- Implement upstream replay.
- Implement conflict handling.

**Exit condition:** Supported offline modifications are reliably synchronized upstream.

## Milestone 11 — SMTP and Outbox

- Implement local message submission.
- Persist outgoing messages.
- Implement background submission.
- Implement retries.
- Track delivery/submission status.

**Exit condition:** Messages created offline can be submitted when connectivity returns.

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

Concrete technology decisions must be recorded here.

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

| Decision | Status |
|---|---|
| Rust | Selected |
| Tokio-based asynchronous architecture | Intended; verify existing project compatibility |
| Existing front-facing Rust IMAP server | Required direction; candidate not selected |
| Upstream Rust IMAP client | Evaluation required |
| Database | Not selected |
| Message storage | Filesystem preferred; final selection pending |
| Search engine | Not selected |
| Configuration format | Not selected |
| Credential storage | Not selected |
| SMTP implementation | Deferred |

No candidate crate should be treated as an approved dependency until its evaluation is recorded here.

# 19. Final Implementation Direction

The implementation will reuse an existing Rust IMAP server for client-facing protocol handling, provided that it can be integrated with our own persistent mailbox backend.

The project will own:

- Mailbox data models.
- Persistent metadata.
- Message storage.
- Cache policy.
- Upstream synchronization.
- Local search.
- Offline operation.
- Pending operation management.

The selected IMAP server will own protocol-level client handling to the extent supported by its architecture.

The upstream IMAP client will be responsible for remote communication.

The implementation must preserve the separation between these components.

**The first substantial engineering task is not implementing FETCH interception or building a custom IMAP parser. It is evaluating and proving that an existing Rust IMAP server can serve our own local mailbox backend.**

