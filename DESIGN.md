# IMAP Caching Proxy — System Design

**Document:** `DESIGN.md`  
**Status:** Proposed Architecture  
**Parent document:** `REQUIREMENTS.md`

Material decisions that constrain this design are tracked in `DECISIONS.md`; the
reverse index is `DECISIONS.md` §11.2.

---

# 1. Design Overview

## 1.1 Architectural Goal

The application will provide a persistent local representation of one or more remote IMAP accounts and their mailboxes.

Existing IMAP clients connect to a local IMAP server. That server accesses the local mailbox backend, which contains synchronized mailbox metadata and locally stored messages.

A separate synchronization engine communicates with each configured remote IMAP account and updates the local mailbox.

The architecture separates three major responsibilities:

1. **Client-facing IMAP service:** Serves IMAP clients through the project-owned IMAP session layer.
2. **Local mailbox system:** Maintains persistent mailbox metadata, message content, indexes, and pending operations.
3. **Upstream synchronization:** Synchronizes the local mailbox with remote IMAP servers.

The system must not be designed as a transparent TCP proxy that merely intercepts and caches selected IMAP commands.

It is a local mailbox system with an IMAP server interface and an upstream synchronization engine.

## 1.2 High-Level Architecture

```mermaid
flowchart TB
    C[IMAP Clients]
    S[Project-owned IMAP Session Layer]
    A[Mailbox Backend API]

    DB[(Mailbox Database)]
    MS[(Message Storage)]
    SI[(Search Index)]
    OQ[(Operation Queue)]

    SYNC[Upstream Synchronization Engine]
    U[Remote IMAP Server]

    C <-->|IMAP Protocol| S
    S <-->|Mailbox Operations| A

    A <--> DB
    A <--> MS
    A <--> SI
    A <--> OQ

    SYNC <-->|IMAP Protocol| U
    SYNC <-->|Synchronize and Update| DB
    SYNC <-->|Store Messages| MS
    SYNC <-->|Update Index| SI
    SYNC <-->|Process Pending Operations| OQ
```

The diagram represents logical components, not mandatory operating-system processes.

## 1.3 Architectural Principles

1. Local mailbox storage is persistent.
2. The client-facing IMAP service and synchronization engine operate independently.
3. Both interact with the same logical local mailbox backend.
4. Local data should be served without contacting the upstream server whenever possible.
5. Each upstream account remains authoritative for its remote mailbox state.
6. Local metadata and message content must have explicitly defined synchronization states.
7. IMAP protocol handling must be delegated to a suitable existing implementation where practical.
8. Storage and synchronization must not depend on a particular IMAP server implementation.
9. Offline support must be built into the architecture.
10. SMTP and Outbox support must not require redesigning the mailbox system.
11. Multiple upstream IMAP accounts are a required capability, not a future extension.

---

**Decision references:** D001, D002, D003, D004, D005, D006, D050.

# 2. Major Components

## 2.1 Front-facing IMAP Server

**Responsibility:** Provide the IMAP protocol interface to local email clients.

Milestone 1 evaluation (recorded in `IMPLEMENTATION_PLAN.md` §3.5) found no
suitable embeddable Rust IMAP server with a pluggable mailbox backend and a
license compatible with this project. The project therefore owns the
front-facing session layer. `imap-codec` remains a development dependency for
protocol smoke tests, while production command parsing and response encoding
live in `src/server/`.

It handles:

- Client TCP connections.
- IMAP authentication.
- IMAP session management.
- Command parsing and protocol validation.
- IMAP responses.
- Tagged and untagged responses.
- Continuation responses.
- Message literals.
- Client session state.
- Supported IMAP extensions.

The server is integrated with the project's local mailbox backend through
`src/server/backend.rs`. It does not require an independent remote mailbox to
become the source of truth.

Command literals are read by declared octet count for synchronizing and
non-synchronizing forms. Text command arguments are reconstructed after literal
decoding; APPEND content remains raw bytes. Multiple literals per command are
supported.

Local client TLS is optional. The listener is plaintext loopback by default;
operators can configure a certificate chain and private key to require TLS
before the IMAP greeting. Cache misses for body content trigger authenticated
upstream retrieval when online; when offline they are reported as unavailable
rather than as a missing message.

**Decision references:** D003, D011, D012, D033, D048.

### 2.1.1 Backend Integration

`LocalBackend` adapts the metadata database and filesystem message store to the
session layer. Protocol handlers use project-owned `ScopedMailbox` and
`MailboxSnapshot` types rather than database entities.

Conceptually, the server should request operations such as:

- List mailboxes.
- Open a mailbox.
- Retrieve mailbox status.
- Search messages.
- Fetch message metadata.
- Fetch message content.
- Update flags.
- Copy or move messages.
- Delete messages.
- Expunge messages.

The session layer calls `LocalBackend`, which delegates to `MailboxService`.
`MailboxService` is the project-owned mailbox backend and the only component
that owns the metadata database and message store.

```text
IMAP Client
    |
    v
Project-owned IMAP Session Layer (src/server)
    |
    v
LocalBackend adapter
    |
    v
MailboxService (M1-service)
    |
    +--> Metadata database
    +--> Message store
```

Protocol handlers translate commands into project-owned mailbox operations.
The mailbox backend and synchronization engine do not depend on protocol
types or on a third-party IMAP server.

### 2.1.2 Server Selection Constraint

The chosen implementation must be evaluated for:

- Active maintenance.
- License compatibility.
- IMAP protocol coverage.
- Rust asynchronous I/O compatibility.
- Extensible mailbox backend.
- Message streaming support.
- UID and UIDVALIDITY handling.
- FETCH and SEARCH support.
- Literal handling.
- IDLE support.
- Authentication extensibility.
- Ability to serve a local backend without requiring its own storage engine.

The selected implementation may be used as a library, embedded component, or adapted/forked implementation.

This choice is deferred to `IMPLEMENTATION_PLAN.md`.

### 2.1.3 Account-Scoped Local Namespace

Each configured upstream account has a stable local name. Local mailbox names must include that name so that identical remote mailbox names from different accounts do not collide.

The initial proposed namespace is:

```text
<account>/<remote-mailbox>
```

The front-facing adapter must:

- Validate that account names are unique and do not contain `/`.
- Route mailbox operations to the account identified by the namespace prefix.
- Strip the account prefix before calling the account-scoped mailbox backend.
- Return account-scoped names in LIST, LSUB, STATUS, and related responses.
- Use `/` as the local hierarchy delimiter regardless of the upstream
  delimiter. Translate an upstream `.` hierarchy to `/`; percent-encode literal
  `/` and `%` in upstream names as `%2F` and `%25` when translation is needed.
  Treat the translated local path as canonical: remote `dir1.subdir2` with
  delimiter `.` and local `dir1/subdir2` are the same client-visible mailbox,
  and only one mailbox may occupy it.
- Return synthetic ancestor nodes with `\Noselect` and `\HasChildren` in LIST,
  including the `<account>` root, so clients that discover hierarchy with `%`
  can render the account root and nested mailboxes. Mark real parents with
  `\HasChildren` when they have descendants.
- Reject attempts to access an account the authenticated client is not authorized to use.

The exact namespace syntax is a design decision recorded in `DECISIONS.md` D007 and D024. It may be revised before the local server is implemented, but the requirement that account identity is visible and unambiguous is mandatory. The local server advertises `NAMESPACE` and reports each accessible account as a personal namespace prefix `<account>/` with delimiter `/`. This gives clients that use RFC 2342 a direct way to discover the account tree before issuing `LIST`. `LIST` and `LSUB` share hierarchy building, but their untagged response names remain `LIST` and `LSUB` respectively so clients that discover folders through `LSUB` parse the response.

---

**Decision references:** D007, D024.

## 2.2 M1-service: Local Mailbox Backend

**Responsibility:** Own all local mailbox data and provide the typed internal API used by the front-facing server and the synchronization engine.

M1-service is the **only** component allowed to access the metadata database or the message store. The front-facing server and S1 must use the M1-service API; neither may open mailbox tables or message files directly.

This is the central abstraction connecting the front-facing server, synchronization engine, storage, and search subsystems.

The mailbox backend exposes logical operations rather than raw IMAP command handling.

Every backend operation is scoped to an account. No operation may access mailboxes or messages from another account implicitly.

Conceptual interface:

```text
M1-service
    |
    +-- client query: list, select, status, search, fetch, read section
    |
    +-- client mutation: update flags, append, copy, move, delete, expunge,
    |       create, delete or rename mailboxes
    |       (local state plus outbound operation, atomically when upstream
    |        synchronization is required)
    |
    +-- remote state: upsert mailbox, upsert metadata, apply flags,
    |       publish content, remove message
    |       (no outbound operation is queued)
    |
    +-- operation queue: enqueue, list, claim, complete, retry, conflict, fail
    |
    +-- synchronization state: load and save checkpoints
    |
    +-- content: publish, load, stream, remove
    |
    +-- notification: mailbox changed
```

The API must distinguish **remote-state application** from **client mutation**. Applying upstream state must not enqueue a new outbound operation; a client mutation must update local state and enqueue its outbound operation atomically.

The API must be batch-oriented and streaming where appropriate. It must not require one database transaction or one full-message copy per message.

These are conceptual operations, not finalized Rust function signatures.

**Decision references:** D013, D014, D058.

### Transport-neutral contract and future adapters

The M1-service contract is a logical API. The current adapter is an in-process
typed Rust API. The contract must remain independent of that transport so that
future adapters can implement the same semantics without changing the
front-facing server or S1.

Supported future adapter directions:

| Adapter | Purpose | Status |
|---|---|---|
| In-process typed API | Current implementation; lowest overhead | Current |
| Custom IMAP synchronization extension | Expose the same operations on a dedicated internal IMAP listener with a capability such as `X-IMAPCACHE-SYNC` | Current (G99) |
| Dedicated internal RPC / Unix socket | Process or language separation with a typed internal protocol | Current (G100) |
| Durable event log / outbox | Decoupled, replayable synchronization events | Deferred (G101) |

The following rules keep those adapters possible:

- Contract operations use owned, transport-neutral request and response types.
  `Database`, `MessageStore`, SeaORM entities, and filesystem handles must not
  appear in the contract.
- Operations are versioned and named consistently across adapters.
- Mutations carry an idempotency key or operation identifier so retries are
  safe.
- Batch operations and streaming content are part of the contract, not an
  in-process shortcut.
- Errors use the shared taxonomy: invalid input, conflict, retryable,
  not found, unavailable, storage, and internal.
- Authentication and authorization context is explicit per call.
- Notifications are events, not direct calls into client sessions.
- Adapters translate transport-specific framing, authentication, and errors.
  They do not implement mailbox policy or bypass M1-service ownership.
- A conformance test suite must be reusable by every adapter.

The custom IMAP extension must not be enabled on the public client listener by
default. It is an internal control plane and requires separate authentication
and authorization.

The durable event-log adapter must define ordering per mailbox, at-least-once
delivery, duplicate suppression, replay, and checkpoint semantics. It must not
turn remote-state application into client mutations.

The internal RPC adapter must use a dedicated socket or endpoint and must not
reuse the client-facing IMAP port.

#### G99 custom IMAP synchronization adapter

The G99 adapter is implemented in `src/internal/`. It is a dedicated listener,
not a mode of the client-facing IMAP server. It is disabled unless
`--sync-listen` is configured, rejects non-loopback bind addresses, and requires
a sync token that is independent of client passwords. The token is compared in
constant time and redacted from debug output.

The listener speaks tagged, IMAP-like commands:

- `CAPABILITY` advertises `IMAP4rev1 X-IMAPCACHE-SYNC=1`.
- `AUTHENTICATE XSYNC <token>` establishes the control-plane session.
- `XSYNC VERSION` reports protocol version 1.
- `XSYNC REQUEST <json>` executes one `SyncRequestEnvelope`.
- `XSYNC BATCH <json-array>` executes multiple envelopes and returns one
  outcome per request.
- `XSYNC CONTENT-PUT <message-id> [request-id] {n}` streams content into the
  M1-service.
- `XSYNC CONTENT-GET <message-id>` streams cached content as an IMAP literal.

Requests and responses use owned DTOs in `src/internal/protocol.rs`. They do not
contain `Database`, `MessageStore`, SeaORM entities, or filesystem handles.
Mutations accept an optional `request_id`; successful outcomes are cached so a
retry does not repeat the side effect. Errors use the shared taxonomy and are
returned as tagged `NO [KIND]` responses. The adapter does not open upstream
connections, does not access mailbox tables or message files, and does not
implement mailbox policy. An external synchronizer remains responsible for
upstream connections, scheduling, retries, and policy decisions.

#### G100 internal RPC adapter

The G100 adapter is implemented in `src/internal/rpc.rs` and shares contract
execution with the G99 adapter through `src/internal/contract.rs`. It uses a
Unix-domain socket, not a TCP port. The socket is created with mode `0600` and
requires a token that is independent of client passwords. The adapter rejects a
path that exists and is not a socket; a stale socket is removed at bind time and
the socket file is removed on shutdown.

Frames use a one-byte kind and a four-byte big-endian length. Kind `0` carries
JSON control payloads and kind `1` carries binary content. The first control
frame is a version-and-token handshake. Subsequent calls are `request`,
`batch`, `content-put`, `content-get`, or `ping`. Requests use the same owned
`SyncRequestEnvelope` and `SyncResponse` types as G99. Responses use
`SyncOutcome` and `SyncErrorKind`.

The adapter enforces a maximum frame size, applies a per-request timeout, and
aborts active connections on shutdown. It does not open upstream connections,
does not access mailbox tables or message files, and does not implement mailbox
policy. The external synchronizer remains responsible for upstream connections,
scheduling, retries, and policy decisions. The adapter is available on Unix
platforms only.

#### G101 durable event log

The G101 adapter stores remote-state events in `sync_events` and consumer
checkpoints in `sync_event_checkpoints`. Each event has a stable id, an
account, a mailbox, a mailbox-local sequence, a type, a JSON payload, and a
creation timestamp. The sequence is assigned inside the append transaction, so
events for one mailbox are totally ordered.

Reads return events after the consumer checkpoint or an explicit sequence.
Reading does not advance the checkpoint. `event-ack` advances the checkpoint
only for the next expected sequence; duplicate acknowledgements are no-ops and
out-of-order acknowledgements return `conflict`. Resetting a checkpoint makes
the mailbox log replayable. This gives at-least-once delivery with duplicate
suppression at the consumer.

The log stores remote-state metadata only, not message content. Appending an
event never enqueues a client operation. The external synchronizer decides
which remote-state changes to record and how to process them; the M1-service
owns durability, ordering, checkpoints, and replay state.

G98 defined the contract and the in-process implementation. G99 adds the
custom IMAP synchronization adapter, G100 adds the Unix-domain RPC adapter, and
G101 adds the durable event log.

Every adapter is an implementation of the G98 M1-service contract. An adapter
translates transport framing, authentication, errors, and streaming; it does
not own mailbox data and does not access the metadata database or message
store.

Each adapter also requires an **external synchronizer**. The external
synchronizer owns upstream IMAP connections, synchronization policy, retries,
and scheduling, and it drives the adapter. M1-service never connects upstream.
The current in-process adapter uses S1 as its external synchronizer in the same
process. G99 and G100 use a separate synchronizer process connected to the
internal IMAP or RPC endpoint. G101 uses an external synchronizer worker that
consumes and produces durable events. The external synchronizer is not part of
M1-service.

The backend must:

- Enforce mailbox and message identity rules.
- Track content availability.
- Coordinate database and message storage access.
- Provide consistent results to concurrent clients.
- Support offline access.
- Record changes that require upstream synchronization.
- Distinguish missing local content from nonexistent remote messages.

The backend must not directly implement upstream synchronization logic.

---

## 2.3 Mailbox Database

**Responsibility:** Persist mailbox and message metadata.

The database stores the logical representation of each configured remote IMAP account and its mailboxes.

### Account records

Each account should maintain:

- Internal account identifier.
- Immutable account UUID used for cache reattachment.
- Stable local namespace name, treated as a mutable alias.
- Upstream host and port.
- Upstream username.
- Authentication mechanism and non-secret authentication reference.
- TLS configuration.
- Lifecycle state: `pending_auth`, `active`, `cached_only`, or `disabled`.
- Whether cached-only serving is enabled for this account.
- Account status.
- Per-account synchronization policy overrides.
- Last successful and last attempted synchronization times.
- Last synchronization error.

### Mailbox records

Each mailbox should maintain:

- Account identifier.
- Internal mailbox identifier.
- Remote mailbox name.
- Mailbox attributes.
- Hierarchy information.
- UIDVALIDITY.
- UIDNEXT.
- Highest known MODSEQ, where supported.
- Last successful synchronization time.
- Synchronization status.
- Relevant mailbox counters.

### Message records

Each message should maintain:

- Internal message identifier.
- Account identifier.
- Mailbox identifier.
- Remote UID.
- UIDVALIDITY association.
- Message flags.
- Internal date.
- Message size.
- Envelope metadata.
- Header metadata.
- MIME structure metadata.
- Message-ID, when available.
- Body availability state.
- Last synchronization time.
- Last access time, where useful.

### Identity rules

The primary identity of an upstream IMAP message must be based on:

```text
Account + Mailbox + UIDVALIDITY + UID
```

UID alone must never be treated as globally unique.

Internal database identifiers should be independent of upstream UIDs.

A UIDVALIDITY change must invalidate the affected mailbox's previous UID mapping and trigger reconciliation.

### Metadata and content separation

The database must not contain the only copy of a message's actual content.

Message content belongs to the message storage subsystem.

The database references the corresponding stored content and describes its availability.

---

**Decision references:** D004, D007, D024, D025, D035, D049.

## 2.4 Message Storage

**Responsibility:** Persist message content independently of mailbox metadata.

The storage subsystem maintains complete or partially downloaded messages.

It should support:

- Raw RFC 5322 message storage.
- Header retrieval.
- Body retrieval.
- MIME part retrieval.
- Attachment retrieval.
- Partial content retrieval where supported.
- Large message streaming.
- Content availability tracking.

### Storage abstraction

The rest of the application should use a message storage interface rather than depend directly on a specific filesystem layout or storage technology.

Conceptual interface:

```text
MessageStorage
    |
    +-- store_message()
    |
    +-- read_message()
    |
    +-- read_header()
    |
    +-- read_body()
    |
    +-- read_mime_part()
    |
    +-- delete_content()
    |
    +-- get_content_status()
```

### Storage consistency

Database metadata and message content must be updated consistently.

A partially completed download must never be marked as a complete cached message.

The storage subsystem should use atomic publication of completed downloads where possible.

For example:

1. Download into temporary storage.
2. Validate the completed content.
3. Commit the content into its permanent location.
4. Update the database availability state.

If the application crashes during a download, the incomplete content must not be served as a complete message.

### Content representation

The initial design should favor storing the complete raw message when it has been downloaded.

This preserves the original message representation and simplifies serving different IMAP FETCH sections.

Additional indexes and derived MIME metadata may be maintained separately.

---

**Decision references:** D005.

## 2.5 Synchronization Engine

**Responsibility:** Keep the local mailbox synchronized with each configured upstream IMAP account.

This component must operate independently of client connections.

It must not require a client to be connected to trigger synchronization.

Each account has an independent synchronization lifecycle. A failure in one account must not stop synchronization of other accounts.

### Responsibilities

- Connect to each configured upstream IMAP account.
- Authenticate each account.
- Discover mailboxes for each account.
- Detect canonical local-path conflicts before persisting a discovered mailbox.
  Skip the conflicting upstream mailbox, preserve the existing mailbox and its
  cached content, and report the conflict.
- Synchronize mailbox metadata.
- Discover new messages.
- Detect deleted messages.
- Detect flag changes.
- Download message-list metadata for every message.
- Download raw headers for messages inside the configured header window.
- Ask the `SyncPlanner` whether a message should have its body downloaded.
- Enqueue body downloads according to policy and execute the durable queue.
- Update per-account synchronization checkpoints.
- Process pending local operations.
- Recover from connection failures per account.
- Maintain independent per-account connection and authentication state.
- Isolate per-account failures.
- Isolate per-mailbox discovery and synchronization failures, recording the
  failed mailbox and continuing with later mailboxes. When a mailbox loses the
  upstream connection, reconnect and retry it once, then continue with later
  mailboxes on the fresh connection if the retry also fails. Authentication and
  TLS failures still stop the account pass.
- Bound each scheduler job. `SchedulerConfig.job_timeout` defaults to ten
  minutes. `run_scheduler` aborts the job future on timeout, records a failure,
  invokes the timeout observer, removes it from the active set, and continues
  with queued work. The observer reports the failure through the notification
  path. This prevents
  one blocked upstream read or body download from holding the scheduler
  forever.
- Bound each mailbox inside the account pass to a 60-second time slice. The
  slice prevents a large or slow INBOX from consuming the entire account job.
  Mailboxes are ordered by least-recent attempt, with INBOX after other
  mailboxes in the same attempt bucket, so later passes rotate to folders that
  have not run. A timed-out mailbox keeps the metadata already upserted, is
  recorded as failed, and the upstream connection is reset before the next
  mailbox because the canceled command may have left the session unusable.
- Let client demand override the rotation order. `SELECT`/`EXAMINE`/`STATUS`
  register per-mailbox demand (newest first) with the synchronization
  scheduler; this is a hint channel only — the client handler never waits for
  or runs upstream work. At pass start, demanded mailboxes run first. If a
  `ConnectionLimiter` slot is free for the account, a demand worker
  synchronizes the demanded mailbox in parallel on its own connection. If no
  slot is free, an in-progress mailbox is raced against the demand signal: on
  preemption its partial metadata is retained, it is not marked failed, and
  the pass moves to the demanded mailbox next. The demand is claimed exactly
  once, so repeated client requests coalesce and are not lost. If the parallel
  worker claims demand but finds no unreserved connection slot, it requeues
  the demand and waits briefly instead of clearing it. The running pass then
  observes the pending demand, preempts, and claims the mailbox when it starts
  it. This makes the no-slot fallback work with the default account connection
  limit of one. A demanded mailbox is background work for interactive priority:
  it uses only unreserved capacity, checks the interactive waiter signal between
  batches, and returns a yielded demand to the queue.
- Interactive content fetch outranks background synchronization. When a
  client FETCH needs an uncached body or header and no connection slot is free,
  the background worker is asked to yield at a safe boundary. It checks its
  authenticated session back into the pool, records the mailbox as resumable,
  and lets the interactive request reuse the session. If the interactive wait
  expires first, the client receives `NO [UNAVAILABLE]` rather than a stalled
  connection.
- `SELECT`/`EXAMINE` waits up to ten seconds for a mailbox that has never
  completed a synchronization and has no local messages. Discovery exposes
  UIDVALIDITY, so without this wait the proxy would answer `0 EXISTS` for a
  mailbox that was only discovered, not synchronized. If the wait expires, the
  command returns `NO [UNAVAILABLE]` with the stored last error. A mailbox that
  has completed an empty synchronization is returned normally as empty. `STATUS`
  remains non-blocking.
- Demanded mailboxes use a ten-minute slice and fetch UIDs newest first. The
  background pass keeps its 60-second slice. The pass skips a mailbox already
  claimed by the demand worker, so two writers do not synchronize the same
  mailbox concurrently.
- SQLite uses WAL and a 60-second busy timeout. The previous five-second timeout
  surfaced `database is locked` during concurrent demand and pass writes and
  aborted the whole account pass.
- Return the account pass as successful when only individual mailboxes failed.
  `AccountSyncReport.failed_mailboxes` carries their names and errors. This
  keeps upstream authentication success visible even when one folder fails,
  while the operator still receives the mailbox failure notification.
- Preserve stored UID state when discovery cannot read it because an EXAMINE
  failed; a temporary failure must not erase the mailbox generation or its
  cached messages.

### Synchronization workflow

For each mailbox:

1. Discover the mailbox.
2. Determine whether its identity has changed.
3. Check the synchronization checkpoint.
4. Discover new or changed messages.
5. Update message-list metadata for every message.
6. Fetch raw headers for messages inside the header window.
7. Ask the `SyncPlanner` for each message and schedule body downloads.
8. Drain pending body downloads with a background lease.
9. Detect remote deletions.
10. Persist the new checkpoint.
11. Record synchronization results.
12. On a mailbox-specific failure, persist the mailbox error and continue with
    the next mailbox. Report the aggregated failure after the pass.

### Synchronization techniques

Prefer the following IMAP mechanisms:

| Mechanism | Purpose |
|---|---|
| UID SEARCH | Discover messages |
| UID FETCH | Retrieve message metadata and content |
| UID STORE | Update message flags |
| UID COPY | Copy messages |
| UID MOVE | Move messages |
| UID EXPUNGE | Expunge selected messages |
| IDLE | Receive remote mailbox updates |
| CONDSTORE | Track modification sequences |
| QRESYNC | Efficient change synchronization |

The engine must inspect upstream capabilities and select an appropriate synchronization strategy.

CONDSTORE and QRESYNC should be used when available.

Fallback synchronization must work when they are unavailable.

### Connection management

The synchronization engine should manage its own upstream connections.

A synchronization attempt retries once with a fresh connection when an upstream
command fails with a transient network error such as `Broken pipe` or
`Connection reset`. Authentication, TLS, protocol, and configuration failures
are returned without retrying. The retry must not duplicate durable state
changes; mailbox checkpoints and idempotent upserts remain the recovery
mechanism.

The front-facing server should not own or control the synchronization engine's connections.

S1 must not access the metadata database or message store directly. It reads and writes local mailbox state only through the typed M1-service API. S1 may own private synchronization state such as upstream cursors, retry timers, and scheduler state; mailbox data remains owned by M1-service.

Upstream connection management should include:

- Configurable connection limits.
- Timeouts.
- Reconnection.
- Exponential backoff.
- Authentication failure handling.
- Connection health tracking.

### Milestone 4 connection implementation

The upstream client uses `async-imap` 0.12 with Tokio. TLS is provided by
`tokio-rustls` and `rustls`; trust roots come from the operating-system store,
with an optional `IMAPCACHEPROXY_CA_FILE` for private or test CAs. Certificate
and hostname verification are mandatory. Implicit TLS and STARTTLS are
supported. Plaintext-only upstream connections are rejected in Milestone 4.

Credentials are obtained from environment variables keyed by the account's
opaque `auth_reference`. The account record stores only that reference.
Secrets are wrapped in a redacted, zeroizing type and must never be logged or
persisted. Authentication failures are reported separately from network and
TLS failures.

The project-owned upstream boundary is asynchronous and independent of the
client crate. The concrete client buffers message literals, so it checks the
message size before download and rejects oversized content. Full synchronization
state remains the responsibility of the synchronization engine.

---

**Decision references:** D006, D015.

## 2.6 Synchronization Scheduler

The scheduler determines when synchronization tasks execute.

It should support:

- Initial synchronization.
- Periodic synchronization.
- IDLE-triggered synchronization.
- Manual synchronization.
- Retry after failure.
- Background body downloads.
- Full reconciliation.

The scheduler should prioritize metadata synchronization over large body downloads.

Suggested priority order:

1. Interactive client content fetch (outside the queue, preempts background work).
2. Mailbox discovery.
3. New message discovery.
4. Flags and metadata updates.
5. Header downloads.
6. Recent message body downloads.
7. Older message downloads.
8. Full reconciliation.

The scheduler must avoid running duplicate synchronization jobs for the same mailbox concurrently unless explicitly designed to do so.

The runtime must enqueue and execute `SyncJobKind::BodyDownload` when pending
body operations exist. Enqueueing the operation is not sufficient; the body
worker must lease a background session, process a bounded batch, record each
result, and leave the rest for the next pass. Interactive content fetch is not
a scheduler job: it requests a priority lease directly and may preempt
background work at a safe boundary.

The scheduler must schedule each account independently. Per-account backoff, status, and failure isolation are required so that one unreachable account does not delay or block the others.

The runtime implementation is `src/sync/runtime.rs::run_scheduler`. It drains the
priority queue from `src/upstream/scheduler.rs`, completes every job even when it
fails, and retries on the next polling interval instead of spinning. `main.rs`
registers only active accounts whose runtime credential is available. Pending,
cached-only, and disabled accounts are never registered for upstream work;
without credentials the local listener continues in cache-only mode.

---

## 2.7 Search and Indexing Engine

**Responsibility:** Provide efficient local search.

The index is derived from mailbox metadata and downloaded message content. It
must never become authoritative for mailbox or message state.

The implementation uses SQLite FTS5 with the `trigram` tokenizer in the
`message_search` virtual table. The trigram tokenizer preserves IMAP's
case-insensitive substring semantics and lets SQLite use the FTS index for
`LIKE '%text%'` predicates.

The index stores:

- Subject.
- From.
- To.
- Cc.
- Message-ID.
- Raw headers.
- Available message body text.

Mailbox identity, UID, UIDVALIDITY, internal date, size, and flags remain on the
authoritative `messages` row. Search joins `message_search` to `messages` by the
message row ID, so flag and date changes do not rewrite text-index rows.

Index maintenance rules:

- Metadata insertion and update refresh the indexed metadata without discarding
  an already-indexed body.
- Publishing complete content indexes the body after the header separator.
- Eviction, deletion, and storage recovery remove body text that is no longer
  available.
- Startup compares the index row count with the message count and rebuilds when
  they differ.
- `Database::rebuild_search_index` can drop and recreate the index from
  persistent metadata and stored content without modifying `messages`.

The search engine must communicate result completeness.

For example, if only headers are cached for older messages, a local body search
cannot claim that no matching message exists. `SearchResult::complete` is false
when indexed metadata rows are missing, or when the query needs body text or
headers that are absent for at least one message in the searched range. The
IMAP adapter reports this as an untagged `* OK [INCOMPLETE]` response before the
tagged completion.

The search implementation remains replaceable independently of the IMAP server
because the protocol layer depends on the project-owned search API rather than
on SQLite details.

---

**Decision references:** D016.

## 2.8 Persistent Operation Queue

**Responsibility:** Track operations that must be applied to the upstream mailbox.

The operation queue is required for reliable offline modifications.

It must persist operations across restarts.

Examples:

- Set or clear flags.
- Delete messages.
- Move messages.
- Copy messages.
- Expunge messages.

Each operation should have:

- Unique operation ID.
- Account and mailbox identity.
- Target message identity.
- Operation type.
- Operation parameters.
- Creation time.
- Current state.
- Retry information.
- Error details, where applicable.

Possible states:

```text
Pending
   |
   v
InProgress
   |
   +------> Completed
   |
   +------> Retry
   |
   +------> Conflict
   |
   +------> Failed
```

The operation queue must support safe recovery after a crash.

Operations should be idempotent where possible.

**Implementation:** `pending_operations` stores `set_flags`, `expunge`, `copy`,
and `move` rows with account, mailbox, optional message identity, JSON
parameters, status, retry count, and last error. `src/server/backend.rs`
performs the local change and queues the upstream operation in one request.
`src/sync/operations.rs` replays queued operations before each account
synchronization.

State transitions are `pending -> in_progress -> completed`, with `retry` for
transient network, TLS, authentication, storage, database, or malformed-response
failures, `failed` for permanent local validation or configuration failures, and
`conflict` when upstream state no longer matches the operation's base state.
Conflicts include changed flags, a missing upstream message, a missing mailbox,
and an upstream command rejection for a copy, move, expunge, or flag update.
Conflicts are persistent and are resolved by treating upstream state as
authoritative on the next successful synchronization. Pending flag edits
suppress upstream flag overwrites so the local change is not silently discarded
before replay. No automatic overwrite occurs.

Copy and move operations use provisional local destination UIDs until the next
upstream synchronization replaces them with server-assigned UIDs.

## 2.9 Account Lifecycle and Control Plane

The metadata database is authoritative for account definitions. A configuration
or import file is a declarative input for Docker, Kubernetes, and disaster
recovery; it is not required at runtime.

Lifecycle transitions:

```text
add --auth later       -> pending_auth
add --auth now + auth  -> active
auth success           -> active
disable                -> disabled
enable                 -> active or pending_auth
remove                 -> cached_only
purge                  -> deleted
```

`cached_only` retains mailboxes, messages, metadata, and content. It never
synchronizes and never contacts upstream. Serving it is disabled by default and
requires both a global permission and a per-account opt-in. When serving is
enabled, the account is read-only and available through the single local IMAP login.
That login accepts IMAP `LOGIN` and `AUTHENTICATE PLAIN`; the local username is
read from `IMAPCACHEPROXY_LOCAL_USER`, with
`IMAPCACHEPROXY_LOCAL_USERNAME` accepted as a compatibility alias.

The server starts with zero accounts. A local Unix-domain control socket accepts
account and authentication mutations and reconfigures the scheduler and local
authorization without restart. The control socket is local-only and must not be
exposed on a network interface.

Account identity is the UUID. The migration backfills UUIDs for existing rows
and matches by local name first, then by `(upstream_host, upstream_port,
username)`. Re-adding an account matches the UUID first and falls back to the
same remote tuple for import. A local name change does not orphan cached data.

The import/export format is versioned TOML containing account metadata only.
`--accounts-file` and the top-level upstream account flags are removed; the
supported bulk input is `account import`.

The control socket defaults to
`$XDG_RUNTIME_DIR/imapcacheproxy/control.sock`, falling back to the database
directory. It uses mode `0600`, same-user peer checks, and a configurable
override. `server status` queries this socket for daemon liveness; `server
health` remains a one-shot report that works while the server is stopped.

Account removal retains data. `account purge` is the only operation that deletes
an account's mailboxes, messages, content, and wrapped keys, and it requires
explicit confirmation.

`server status` reports whether the synchronization scheduler is running, the
number of registered accounts, and queued and active jobs. `sync status` includes
the per-account credential and scheduler state when the server is running.
`sync run [--account NAME]` queues an immediate manual synchronization and
reports whether the job was queued or was already running. A missing scheduler
or missing credential is reported instead of silently producing an idle server.

---

**Decision references:** D007, D008, D009, D010, D021, D022, D025.

# 3. Caching and Download Policy

The system must implement a multi-level caching strategy.

## 3.1 Metadata Cache

Mailbox metadata and message-list metadata are synchronized proactively for
every discovered message.

Message-list metadata includes UID, flags, internal date, size, envelope, and
MIME structure. It is required to answer mailbox listings, sequence numbers,
flag updates, and summaries without upstream access. It remains synchronized
for all messages regardless of the header or body window.

This allows mailbox listings and message summaries to remain available offline.

## 3.2 Header Cache

Raw RFC822 headers are downloaded proactively only for messages inside the
configured header window.

The header window is `headers_recent_days`; the default is 365 days and `0`
means all messages. Envelope metadata remains synchronized for all messages, so
a mailbox listing does not depend on raw-header availability.

For messages outside the window:

- the header cache is left absent,
- the server may synthesize a displayable header block from the cached
  envelope,
- an explicit client request for missing header content may fetch it on demand
  when interactive fetching is enabled.

A metadata-only refresh must not overwrite a previously cached header block
with `NULL`. The upsert path preserves existing headers when the fetched
metadata omits them.

## 3.3 Body Cache

Message body synchronization supports multiple policies:

| Policy | Behaviour |
|---|---|
| Lazy | Download only when requested |
| Recent | Download messages within a configured age |
| Background | Download messages asynchronously |
| Full | Download all messages |
| Hybrid | Combine recent, background, and lazy strategies |

### Default policy

The initial default is:

- Synchronize all accessible mailbox metadata.
- Synchronize message-list metadata for all discovered messages.
- Download raw headers from the most recent 365 days.
- Download complete messages from the most recent 30 days.
- Retrieve older headers and message bodies on demand.
- Preserve all downloaded content indefinitely.
- Allow per-account and per-mailbox policy overrides. Effective policy is
  resolved from global defaults, account defaults, and mailbox overrides.

### Background execution

The body policy is not satisfied by enqueueing alone. Recent body downloads are
persisted in the operation queue, and the runtime must drain that queue:

- metadata work has priority over bulk body downloads,
- a `BodyDownload` job is enqueued when pending downloads exist,
- the body worker leases a background session and processes a bounded batch,
- successful operations are completed, failed operations are recorded, and the
  remaining work survives restart,
- interactive content fetching can preempt the body worker between messages.

### Tier separation

| Tier | Data | Scope |
|---|---|---|
| Discovery | UID, flags, size, internal date | All messages |
| Summary | Envelope, MIME structure | All messages |
| Header | Raw RFC822 header block | `headers_recent_days` |
| Content | Full message and MIME sections | `download_recent_days` plus on-demand |

This separation keeps client listings fast while allowing recent content to be
available offline.

## 3.4 Cache Availability States

The system must track content availability explicitly.

Suggested states:

```text
Unknown
   |
   v
MetadataAvailable
   |
   v
HeadersAvailable
   |
   v
CompleteMessageAvailable
```

Additional states:

```text
DownloadPending
DownloadInProgress
DownloadFailed
ContentEvicted
```

These states must not be confused with remote message existence.

A message may exist remotely while its complete content is unavailable locally.

A message may also have been deleted remotely while its locally stored content is retained for recovery or retention purposes.

## 3.5 Cache Miss Behaviour

When a client requests content:

1. Check local message storage.
2. If the requested content is available, serve it immediately.
3. If content is missing, read the effective interactive policy.
4. If on-demand fetching is enabled and upstream is available, request a
   priority content lease.
5. If the account has spare connection capacity, use it. If the only capacity
   is held by background work, including client-demanded mailbox
   synchronization, signal the background worker to yield at a safe command or
   mailbox boundary and reuse its authenticated session. A yielded demand is
   requeued.
6. Wait no longer than `interactive_max_wait_seconds`.
7. If the content arrives, store it, update availability metadata, and return
   the requested content.
8. If the wait expires or upstream is unavailable, return a tagged temporary
   failure such as `NO [UNAVAILABLE]`. Do not leave the client waiting for its
   own network timeout.
9. If on-demand fetching is disabled by policy, return the configured
   unavailable response. Body content may be `NIL` in that case, and the
   behavior must be documented.

The system must not report an uncached message as nonexistent.

The client controls the FETCH items it requests. The proxy controls only what
it pre-fetches, whether a cache miss is satisfied, the priority of that fetch,
and the response when it cannot be satisfied.

**Decision references:** D028, D038, D060, D071, D091, D092, D093, D094.

### Large-message and FETCH memory management

FETCH must not require a whole-message buffer when the storage layer can stream
the requested section.

- Full-message, header, and body sections stream from storage in fixed-size
  chunks.
- Partial FETCH applies its offset and length to the stream before writing the
  IMAP literal.
- MIME-part sections resolve their byte range with `mailparse`, which requires
  complete message bytes, then stream that range directly from the stored file.
  The parser's temporary complete-message buffer is released before streaming.
- Fallback buffered sections are bounded by `max_fetch_bytes`; an oversized
  buffered section returns a tagged `NO [LIMIT]` response instead of risking
  unbounded memory.
- `max_fetch_bytes` also bounds filtered-header sections.
- `max_concurrent_fetches` bounds concurrent FETCH commands across client
  sessions with a shared semaphore.
- Metadata-only FETCH items do not load message content.

The defaults are 64 MiB for `max_fetch_bytes` and 8 for
`max_concurrent_fetches`. Both are configurable.

## 3.6 Policy Model and Resolution

The effective policy is a single value resolved from three scopes:

```text
global defaults
      |
      v
account overrides
      |
      v
mailbox overrides
```

Fields:

| Field | Scope | Default | Meaning |
|---|---|---|---|
| `headers_recent_days` | global, account, mailbox | 365 | Raw-header window; `0` means all |
| `download_recent_days` | global, account, mailbox | 30 | Complete-body window; `0` means all |
| `download_on_demand` | global, account, mailbox | true | Allow cache-miss fetching |
| `interactive_priority` | global, account, mailbox | true | Interactive fetch outranks background |
| `interactive_max_wait_seconds` | global, account, mailbox | 20 | Bound on a client FETCH wait |
| `interactive_max_bytes` | global, account, mailbox | 0 | Interactive content size limit; `0` means unlimited |
| `interactive_reserve_connections` | global, account | 1 | Capacity kept for interactive work |
| `connection_limit` | account | 1 | Total upstream connections |
| `content_retention_days` | global, account, mailbox | disabled | Age-based content retention; `0` disables it |
| `storage_limit_bytes` | global, mailbox | disabled | Complete-content byte limit; `0` disables it |

An unspecified field inherits from the next broader scope. `None` is not the
same as `0`: `None` inherits and `0` means all (or unlimited where documented).

Policy has two storage sources. Global defaults come from the configuration
file, the same file that holds `user`, `data`, `database-path`, and
`storage-path`. Account and mailbox overrides live in the account record in the
metadata database, next to lifecycle, local access, and non-secret
authentication settings. The `[[accounts]]` and `[[accounts.mailboxes]]` TOML
sections are an import/export and one-time legacy bootstrap format; they are not
a second runtime source once the account exists. `policy set -g` and
`policy unset -g` edit the configuration file atomically; the account and
mailbox forms write the account record directly.

`PolicyRegistry` remains the resolution owner. It stores the effective policy
snapshot behind a read-write lock. A reload builds a complete replacement and
swaps it atomically; in-flight work keeps the snapshot it already read.
Validation failure leaves the previous snapshot in place.

## 3.7 Background and Interactive Lanes

The connection pool exposes two lease classes:

```rust
pub enum LeaseClass {
    Background,
    Interactive,
}
```

Rules:

- `connection_limit` is the total number of upstream connections for the
  account, including idle, leased, and auxiliary QRESYNC connections.
- `interactive_reserve_connections` is the capacity kept available for
  interactive work. Background work may use spare reserved capacity only while
  no interactive request is waiting.
- An interactive request that finds no free capacity signals background leases
  to yield. Background work checks the yield signal between commands and
  between messages, not inside a command.
- On yield, background work checks its authenticated session back into the
  pool, records the mailbox as resumable, and returns to the scheduler. The
  interactive fetch reuses that session, so a one-use password is not lost.
- Background work resumes from its checkpoint after interactive work finishes.
- With `connection_limit = 1`, this is safe-boundary preemption. It does not
  cancel a command mid-flight.
- If the interactive wait expires, the proxy returns `NO [UNAVAILABLE]` rather
  than hanging until the client's own network timeout.

The pool must never hold a lock across an upstream network operation.

## 3.8 Policy Extension Point

Background sync decisions are made through a small planner boundary:

```rust
pub struct MessageContext<'a> {
    pub mailbox: &'a Mailbox,
    pub message: &'a Message,
    pub envelope: Option<&'a Envelope>,
    pub headers: Option<&'a str>,
    pub size: u64,
    pub internal_date: Option<i64>,
    pub flags: &'a Flags,
}

pub struct SyncPlan {
    pub fetch_headers: bool,
    pub fetch_body: bool,
}

pub trait SyncPlanner: Send + Sync {
    fn plan(&self, context: &MessageContext<'_>) -> SyncPlan;
}
```

`PolicySyncPlanner` implements the date-window policy. Future
`RuleBasedPlanner` implementations can inspect `From`, `List-Id`,
`List-Unsubscribe`, `Precedence`, `Auto-Submitted`, subject, size, and
attachment metadata and return a different plan. Composition can combine
multiple planners, with the first explicit rule taking precedence and the
date-window policy serving as the fallback.

The planner is called after message-list metadata has been persisted. It must
not access the database or the upstream connection directly. The synchronization
engine persists the message, asks the planner for a plan, and schedules the
resulting header or body work.

Content-based rules are deferred. This boundary exists so they can be added
without changing the IMAP handler, the database schema, or the session pool.

## 3.9 Policy Control Surfaces

The CLI, native GUI, and web GUI use the same policy service:

- `policy show` prints aligned option/value tables. With no arguments it shows
  global policy and every account; `policy show ACCOUNT`, `policy show ACCOUNT
  MAILBOX`, and `policy show ACCOUNT MAILBOX OPTION` narrow the output.
  `policy get` reports one scope.
- `policy set -g OPTION VALUE`, `policy set ACCOUNT -a OPTION VALUE`, and
  `policy set ACCOUNT MAILBOX OPTION VALUE` select global, account, and mailbox
  scope. `policy unset` uses the same scope prefix without a value.
- Global edits rewrite the configuration file atomically; account and mailbox
  edits update the account record. `policy reset` removes all overrides for a
  scope.
- All mutations validate before writing and deliver the change through the
  control socket when the server is running.
- `policy validate` checks without writing.
- `policy set -h` lists every option with its scope and description.
- `config show` prints an aligned table of resolved startup settings and
  accounts. `config show OPTION` prints one value; `--json` keeps the
  machine-readable form.
- `config set OPTION VALUE` and `config unset OPTION` edit the global
  configuration file. They cover non-secret startup settings such as
  `local-addr`, `max-fetch-bytes`, `max-concurrent-fetches`, polling and
  reconciliation intervals, `cached-only-serving`, `log-level`,
  `control-socket`, and `secret-ttl`. Most settings apply after restart;
  `secret-ttl` reloads the running server immediately. Policy changes reload
  through the control socket.
- `config set -h` lists every startup option with its value type and
  description. The editor validates the whole configuration file before
  replacing it and preserves unrelated keys and comments.
- `policy gui` opens the policy dashboard.
- The GUI dashboard supports listing global, account, and mailbox policy,
  showing inherited versus overridden values, editing fields, resetting
  overrides, and reporting validation errors.

Policy changes must never carry credentials, message content, or other secrets.
The control protocol returns policy values only; it does not return message
data.

**Decision references:** D091, D092, D093, D094, D095, D096, D097.

---

# 4. Data Flow

## 4.1 Client Reads a Cached Message

```mermaid
sequenceDiagram
    participant C as IMAP Client
    participant S as Front-facing IMAP Server
    participant B as Mailbox Backend
    participant DB as Database
    participant MS as Message Storage

    C->>S: FETCH message
    S->>B: fetch_message()
    B->>DB: Lookup message and availability
    DB-->>B: Complete message available
    B->>MS: Read message
    MS-->>B: Message content
    B-->>S: Message result
    S-->>C: IMAP FETCH response
```

This path must not require an upstream connection.

## 4.2 Client Requests an Uncached Message

```mermaid
sequenceDiagram
    participant C as IMAP Client
    participant S as IMAP Server
    participant B as Mailbox Backend
    participant MS as Message Storage
    participant SY as Sync/Fetch Service
    participant U as Upstream IMAP

    C->>S: FETCH message
    S->>B: fetch_message()
    B->>MS: Check content
    MS-->>B: Content unavailable
    B->>SY: Request missing content
    SY->>U: UID FETCH
    U-->>SY: Message content
    SY->>MS: Store content
    SY-->>B: Content available
    B->>MS: Read content
    MS-->>B: Message content
    B-->>S: Message result
    S-->>C: IMAP FETCH response
```

The request path may wait for the fetch when online, subject to the effective
interactive policy. It requests a priority lease, may preempt background work at
a safe boundary, and is bounded by `interactive_max_wait_seconds`. If the wait
expires, the server returns `NO [UNAVAILABLE]` instead of leaving the client to
time out.

An alternative asynchronous scheduling policy may be introduced later.

## 4.3 Background Synchronization

```mermaid
sequenceDiagram
    participant SCH as Scheduler
    participant SY as Synchronization Engine
    participant U as Upstream IMAP
    participant DB as Database
    participant MS as Message Storage

    SCH->>SY: Synchronize mailbox
    SY->>U: Discover changes
    U-->>SY: Mailbox and message state
    SY->>DB: Update metadata
    SY->>U: Fetch headers
    U-->>SY: Headers
    SY->>DB: Store header metadata
    SY->>U: Fetch recent message bodies
    U-->>SY: Message content
    SY->>MS: Store messages
    SY->>DB: Update content availability
    SY-->>SCH: Synchronization complete
```

## 4.4 Offline Operation

```mermaid
flowchart TD
    C[Client Request]
    B[Mailbox Backend]
    L{Requested data available locally?}
    U{Upstream available?}
    S[Serve local content]
    F[Fetch missing content]
    E[Return unavailable response]

    C --> B
    B --> L
    L -->|Yes| S
    L -->|No| U
    U -->|Yes| F
    U -->|No| E
```

The local mailbox service must continue operating when the upstream server is unavailable.

---

# 5. IMAP Session and Mailbox Semantics

The front-facing IMAP server must maintain protocol-correct client sessions.

The mailbox backend must provide the state needed to implement IMAP semantics.

## 5.1 UID and Sequence Numbers

The upstream UID must be persisted.

The local server must maintain its own correct mapping between:

- Mailbox message order.
- IMAP sequence numbers.
- Message UIDs.
- Internal message identifiers.

Sequence numbers must be calculated according to the current selected mailbox state.

They must not be persisted as permanent message identities because they can change when messages are added or removed.

Sequence sets are parsed into ordered ranges instead of expanded value sets.
Open ranges such as `UID FETCH 1:*` and `FETCH 1:*` therefore stay bounded when
UIDs are large, and legitimate mailboxes are not rejected because their UID
space exceeds an implementation limit. `UIDNEXT` is derived as at least one
greater than the highest stored UID for the mailbox generation, even when
persisted metadata is stale.

**Decision references:** D059, D071.

## 5.2 UIDVALIDITY

Each mailbox must maintain its current UIDVALIDITY.

A changed UIDVALIDITY means the previous UID mapping is no longer valid.

The system must reconcile the mailbox before exposing incorrect UID mappings to clients.

## 5.3 IDLE

The local server must be able to notify clients about locally discovered mailbox changes.

The synchronization engine should update the local mailbox first.

The front-facing server should then notify relevant connected sessions.

Client notification must not depend on the client having an upstream IMAP connection.

## 5.4 Capabilities

The local server must advertise only extensions it can implement correctly.

Upstream capabilities must not automatically be forwarded to local clients.

For example, if the upstream server supports QRESYNC but the local server does not, the local server must not advertise QRESYNC merely because upstream supports it.

The server advertises `SPECIAL-USE` and returns `\Sent`, `\Drafts`, `\Trash`,
and `\Junk` for recognized mailboxes. The mailbox record stores the upstream
RFC 6154 designation when the server reports it; this takes precedence over
name-based recognition. When the upstream omits the attribute, the local
server recognizes common localized names, including Exchange variants such as
`Sent Items`, `Gesendete Elemente`, `Éléments envoyés`, and
`Elementos enviados`. Special-use recognition is a presentation concern; it
does not change mailbox identity or synchronization state.

Local-only mailboxes are a client-compatibility mechanism. APPEND, DELETE,
RENAME, and local COPY/MOVE operate on them without an upstream identity. When
an operation would require an upstream identity that does not exist, the
M1-service rejects it rather than queueing an invalid operation.

---

**Decision references:** D039, D040, D054.

# 6. Concurrency and Consistency

The system must support concurrent client sessions and background synchronization.

The following operations may happen simultaneously:

- A client fetches a message.
- Another client changes message flags.
- The synchronization engine discovers new messages.
- Another synchronization task updates mailbox metadata.
- A background downloader stores a message.

The mailbox backend must provide consistent access to this state.

## 6.1 Concurrency Rules

1. Multiple clients may read the same message concurrently.
2. Message content must not be exposed before a download is complete.
3. Mailbox metadata updates must not invalidate active operations unexpectedly.
4. Synchronization must not create duplicate message records.
5. Pending local modifications must not be silently overwritten by remote synchronization.
6. Database transactions must protect related metadata updates.
7. Storage publication and metadata updates must have crash-recovery rules.

## 6.2 Synchronization Ownership

The synchronization engine owns upstream synchronization.

The local mailbox backend owns local state consistency.

The front-facing server owns client IMAP sessions.

These responsibilities must not overlap unnecessarily.

---

# 7. Process Architecture

The architecture should be modular, but separate operating-system processes are not mandatory.

The initial implementation may run all components inside one Rust application.

Logical separation must be maintained so that components can later be separated into services if needed.

Possible deployment:

```text
imapcacheproxy
    |
    +-- Front-facing IMAP server (M1-front)
    |
    +-- M1-service (owns mailbox data and the typed internal API)
    |       |
    |       +-- Database
    |       +-- Message storage
    |       +-- Search engine
    |       +-- Operation queue
    |
    +-- Synchronization engine (S1)
    |
    +-- Scheduler
```

The internal interfaces should avoid unnecessary coupling.

Each account has an independent synchronization task and connection pool. A failure in one account's task must not terminate the process or stop other accounts.

If S1 is later moved into a separate process, it must use a dedicated typed internal RPC or Unix-socket API with the same ownership rules. The client-facing IMAP port is not the internal synchronization API.

This is a future deployment decision, not a requirement for the initial implementation.

---

**Decision references:** D013, D014.

# 8. Suggested Rust Module Boundaries

The following is a proposed logical module structure.

```text
src/
├── main.rs
├── config/
│   ├── mod.rs
│   └── settings.rs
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
│   └── session.rs
│
├── database/
│   ├── mod.rs
│   ├── mailbox.rs
│   ├── message.rs
│   └── migrations/
│
├── storage/
│   ├── mod.rs
│   └── message_store.rs
│
├── upstream/
│   ├── mod.rs
│   ├── connection.rs
│   └── account.rs
│
├── sync/
│   ├── mod.rs
│   ├── engine.rs
│   ├── mailbox_sync.rs
│   ├── message_sync.rs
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
└── auth/
    └── mod.rs
```

This is a suggested organization, not a mandatory file layout.

The module boundaries should follow responsibilities and dependency direction rather than simply maximizing the number of modules.

## 8.1 Dependency Direction

The dependency direction should generally be:

```text
IMAP Server Integration
          |
          v
     Mailbox Backend
          |
          +------ Database
          |
          +------ Message Storage
          |
          +------ Search
          |
          +------ Operation Queue

Synchronization Engine
          |
          +------ Upstream IMAP
          |
          +------ Mailbox Backend
          |
          +------ Scheduler
```

The internal mailbox model must not import IMAP-server-specific types.

The synchronization engine must not depend on front-facing client sessions.

The storage layer must not depend on IMAP protocol parsing.

---

# 9. Error Handling and Recovery

Each subsystem must report errors through well-defined internal error types.

Errors should distinguish:

- Upstream connection failure.
- Upstream authentication failure.
- Upstream protocol failure.
- Database failure.
- Message storage failure.
- Message not found.
- Message content not cached.
- Mailbox identity change.
- Synchronization conflict.
- Client protocol error.

An upstream connectivity failure must not cause the local IMAP service to terminate.

## 9.1 Startup Recovery

After listeners and the control socket are ready, startup emits a general
notification describing the local IMAP address. Notification delivery remains
best effort and never blocks serving mail.

At startup:

1. Load and validate configuration.
2. Open the database.
3. Recover incomplete storage operations.
4. Validate mailbox metadata.
5. Restore pending operation states.
6. Initialize local IMAP service.
7. Start synchronization scheduling.
8. Resume pending downloads and synchronization.

The local service should become available without waiting for a complete upstream synchronization.

## 9.2 Shutdown

During graceful shutdown:

- Stop accepting new client connections.
- Allow or terminate active requests safely.
- Stop scheduling new synchronization work.
- Persist synchronization checkpoints.
- Preserve pending operations.
- Complete or safely abandon temporary storage operations.

---

# 10. Security Boundaries

The application handles credentials and private email content.

The architecture must enforce the following boundaries:

- Upstream credentials are handled by the authentication subsystem.
- The IMAP server must authenticate local clients according to configured policy.
- The local endpoint binds to loopback by default.
- Upstream TLS certificate verification is mandatory.
- Message storage permissions must prevent access by unauthorized local users.
- Logs must not contain passwords, authentication tokens, or full message bodies.
- Database and storage access must be restricted to the application account.

Credential storage and encryption details are implementation decisions.
Milestone 4 uses environment variables keyed by `auth_reference`; secrets are
not written to the account record, database, logs, or test fixtures.

## 10.1 Security problem: plaintext local listener and SMTP/Outbox trust boundary

The current implementation has one material residual security problem: the
local IMAP listener is plaintext. A client sends its local password and the
full message content without transport encryption. Loopback binding reduces
exposure but does not remove it. Another local process, a local user, malware,
a port forward, or a misconfigured reverse proxy can observe or relay the
traffic. `--allow-external-listener` makes that exposure remote.

The SMTP and Outbox path adds related risks:

- `AUTH PLAIN` and `AUTH LOGIN` send reusable credentials. With
  `allow_plaintext = true`, those credentials and the message cross the network
  in clear text.
- Outbox messages, envelope recipients, and submission errors are stored
  unencrypted. Filesystem and database permissions are the only access control.
  Backups, copies, and full-disk images inherit the same exposure.
- The QRESYNC path writes a tagged command directly to the `async-imap`
  underlying stream. If that connection were shared or had outstanding
  commands, response ordering could desynchronize and mix protocol state.

Required handling:

1. Keep the local listener on loopback. Do not use `--allow-external-listener`
   unless the listener has local TLS or a trusted TLS terminator or SSH tunnel
   protects the connection. Local TLS is implemented by G109.
2. Use `tls` or `starttls` for SMTP. Set `allow_plaintext = true` only for an
   isolated test network. Never send real credentials over plaintext SMTP.
3. Keep credentials in environment variables through the credential provider.
   Do not put passwords in the accounts file, database, logs, or Outbox rows.
4. Restrict the database, message store, and backup permissions to the service
   account. Use full-disk encryption where the threat model includes disk
   theft. Apply retention and eviction to limit the data at rest.
5. Run QRESYNC only on a dedicated short-lived connection, with one command at
   a time and a tagged completion check. Treat unexpected responses as a
   protocol error and fall back to UID/CONDSTORE synchronization.
6. Accept the residual risk that a compromised service account or root can read
   cached mail and queued Outbox messages. The application does not defend
   against a compromised host.
7. The SMTP submission multiplexer (§11.1.6) adds an inbound SMTP trust
   boundary. It must not be enabled as an unauthenticated relay. Its
   client authentication, fallback authorization, bind defaults, and recipient
   restrictions must be resolved under D105 before implementation.

**Decision references:** D012, D023, D033, D034, D105.

## 10.2 Local TLS security review (G109)

**Existing model.** The local listener bound to loopback by default and spoke
plain IMAP. Local authentication used a password from the environment, and the
whole session, including the password and message bodies, was unencrypted.

**Trust boundaries and data affected.** The boundary is between the local IMAP
client and the proxy process. Data crossing it includes the local password,
mailbox metadata, message content, and queued modifications.

**Change.** An optional PEM certificate and private key enable implicit TLS on
the local listener through the existing rustls and tokio-rustls stack. Both
files must be configured together. TLS is established before the IMAP greeting,
so a plaintext client never receives a greeting. Certificate and key parsing
failures stop startup. No client certificate is requested; local authentication
still uses the configured password over the encrypted channel. No on-disk
format, credential store, or authentication model changes.

**Attack surface and failure handling.** New inputs are the certificate and key
paths and their contents. Files are opened at startup, parsed with
`rustls-pemfile`, and validated by rustls before the listener accepts clients.
A failed handshake is logged without certificate or key material and the
connection is dropped. A missing or mismatched file is a startup error, not a
silent fallback to plaintext. Operators remain responsible for key file
permissions and certificate validity.

**Alternatives considered.** A TLS terminator or SSH tunnel avoids new code but
requires external operational components and is easy to misconfigure. STARTTLS
on the local listener would add a downgrade window and protocol state changes.
Implicit TLS is simpler, fails closed, and matches the existing upstream TLS
model.

**Decision.** Implement optional implicit TLS with rustls. Keep plaintext as the
explicit default for loopback-only development. Do not claim that TLS protects a
compromised host, a stolen private key, or a client that ignores certificate
validation.

---

**Decision references:** D012, D048.

## 10.3 Control socket security problem and handling

The local control socket is a privileged local interface. It can add, disable,
enable, remove, and purge accounts, and it changes the account set used for
local IMAP authorization and synchronization. If another local user or process
can connect to it, that process can take over account lifecycle management,
remove access, or purge cached data.

The socket also exposes account metadata in `server status`: local names, UUIDs,
lifecycle, synchronization status, and whether a runtime credential is
available. It never returns passwords, tokens, or message content.

Required handling:

1. The control socket is Unix-domain only. It must not be replaced by a TCP
   listener or exposed through a network interface.
2. The default path is `$XDG_RUNTIME_DIR/imapcacheproxy/control.sock`, falling
   back to the database directory. The path is configurable for containers and
   tests.
3. The socket is created with mode `0600`. The parent directory must be owned
   and writable by the service account.
4. The server checks the connecting peer's user ID with Unix peer credentials
   and rejects connections from other users before reading a request.
5. Requests are newline-delimited JSON with a bounded line size. Malformed
   requests receive an error response and do not change state.
6. Account mutations are written to the database first and then applied to the
   running scheduler and authorization set. A failed reload is reported; the
   database remains the authoritative record and the next successful reload
   repairs runtime state.
7. `account purge` requires explicit CLI confirmation and is the only operation
   that deletes cached content. Removal retains data as `cached_only`.
8. Control logs record lifecycle changes and failures but never credentials,
   tokens, or message content.

Residual risk: the service account and root can control the socket. A local
process running as the service account can also replace the socket while the
server is stopped. The design does not defend against a compromised service
account or host; filesystem and runtime isolation remain the outer boundary.

**Decision references:** D008, D021, D022.

## 10.4 Runtime Upstream Authentication

Upstream credentials are supplied like a standard IMAP client: the operator
enters a username and password (or another supported secret) while the server
runs. Secrets live only in process memory.

```text
server run
  -> account definitions from SQLite (non-secret)
  -> activate accounts with environment credentials
  -> print auth commands for accounts still missing credentials
  -> in-memory CredentialStore
  -> upstream connection authenticates
```

There is no vault, no passphrase, and no encrypted credential column. Local
multi-user support is also removed: one local IMAP login grants access to the
account namespace.

Secret sources:

- `auth start <account> --secret-prompt`, `--secret-file`, or `--secret-fd`
  against a running server's control socket. `server run` prints the applicable
  command at startup but does not prompt.
- The GUI, which sends the secret to the loopback listener and passes it to the
  CLI subprocess through an inherited file descriptor on Unix.
- `IMAPCACHEPROXY_PASSWORD_<NORMALIZED_REFERENCE>` as a non-interactive
  compatibility fallback.

Implementation details:

- `src/auth.rs` defines `AuthMethod`, `AuthState`, `CredentialKind`,
  `StoredCredential`, and `CredentialStore`. The store is keyed by credential
  reference and is wrapped in `Arc`; it is never serialized.
- `src/upstream/credentials.rs` provides `PromptCredentialProvider`, which
  resolves from the in-memory store and then the environment fallback.
  `EnvironmentCredentialProvider` remains available for tests and simple
  deployments.
- `account_auth` stores only the authentication method and state. A new server
  process resets previously authenticated rows to pending because the secret no
  longer exists.
- The control socket handles `SetCredential` and `ClearCredential`. Supplying a
  credential marks the account authenticated, activates it, and registers it
  with the scheduler. Clearing it returns the account to pending and unregisters
  the scheduler job without deleting cached data.
- `auth status`, `auth list`, `auth start`, and `auth revoke` are the operator
  interface. `account add` defers authentication by default; use `auth start`
  after the server is running.
- Password credentials use IMAP `LOGIN`. OAuth refresh tokens use
  `AUTHENTICATE XOAUTH2`. Client certificates use mutual TLS plus
  `AUTHENTICATE EXTERNAL`. Kerberos uses the system credential cache.
- `--method auto` stores `auto` in `account_auth` and resolves the mechanism per
  connection. After TLS, the unauthenticated client issues `CAPABILITY` and
  selects in this order: supplied client certificate -> `EXTERNAL`; OAuth token
  and `AUTH=XOAUTH2` or `AUTH=OAUTHBEARER` -> `XOAUTH2`; password and no
  `LOGINDISABLED` -> `LOGIN`. If OAuth is supplied but not advertised, a
  password is used when available. Missing candidates fail with an
  authentication error. Explicit methods bypass this selection.
- Password auto selection uses `LOGIN`; password SASL mechanisms (`SCRAM`,
  `CRAM-MD5`, `PLAIN`) are not implemented. OAuth auto selection sends
  `XOAUTH2` even when the server advertises only `OAUTHBEARER`.
- The OAuth device flow remains a CLI operation. The refresh token and
  non-secret endpoint metadata are held in memory for the current server run.
  Before an upstream login, the refresh token is exchanged for a short-lived
  access token. Endpoint schemes are validated, redirects and environment
  proxies are disabled, and token lifetimes and poll intervals are clamped.
- Secret files may be read-only mounted with group read access, as Kubernetes
  and Docker do by default, but must not be group- or world-writable.

Account export contains metadata only. It never contains secrets.

Cached message content and account metadata are not encrypted. Encrypting
message content is out of scope.

**Decision references:** D023, D032, D039, D040, D045, D046, D057, D066, D067.

### 10.4.1 Dynamic authentication attention and notifications

General notifications and authentication prompts are separate subsystems.

`src/notifications.rs` owns the generic notification contract. It accepts a
title, body, severity, and optional deduplication key. The desktop backend uses
the freedesktop D-Bus notification service through `notify-rust`; failure to
reach a session bus or notification daemon falls back to structured logging.
A failed delivery does not consume the deduplication cooldown, and startup
notification attempts retry briefly so a notification daemon that is still
starting can receive the notice. Notification content never includes
credentials. `server notify-test` sends one notice synchronously and reports
the exact backend error, including whether `DBUS_SESSION_BUS_ADDRESS` is unset.
Lifetime notifications include newly discovered messages and synchronization
failures. New-mail notices are not deduplicated; failure notices use a
per-account cooldown. Accounts with the `silent` policy emit no notifications.

`src/auth_attention.rs` decides how to ask for an account credential after an
authentication failure, after startup finds an active or pending account
without a runtime credential, and when a local IMAP client logs in to an
accessible account without a credential:

```text
authentication failure, missing startup credential, or client login without a credential
  -> read per-account auth_prompt policy
  -> ask:    native prompt when DISPLAY or WAYLAND_DISPLAY exists
             otherwise generic notification
  -> notify: generic notification
  -> silent: log the auth start command
  -> pause the account's scheduler entry until a new credential is supplied
```

The per-account policy is `ask`, `notify`, or `silent`; its default is `ask`.
It is persisted in the account's non-secret settings JSON and exposed through
`account add --auth-prompt` and `account auth-prompt`. Startup never prompts on
the terminal. After the control socket and local listener are ready, startup
applies the policy to accounts still missing credentials, then prints the same
`auth start` directions. A successful start also emits a general D-Bus notice
with the local listener address.

The native prompt is a borderless, fixed-size eframe window centered on the
active monitor through `ViewportCommand::center_on_screen`. It omits window
manager decorations, uses a compact 440x300 window, requests viewport focus,
places keyboard focus in the secret field, submits on Enter, and provides Close
and Escape actions so it remains dismissible outside a window manager. Focus
requests are retried for up to 120 frames because the window manager may grant
viewport focus several frames after the window appears. A successful
submission closes the window; a failed submission keeps it open and shows the
error. The prompt is a focused authentication surface, not the full operator
GUI.

The one-shot prompt renders only the requested account. It shows the account
name and configured method as read-only labels, renders only the fields that
method needs, and has no account or method selector. `ensure_selections` must
not replace the requested account when the first snapshot arrives; it only
adopts the account's authentication method. The account selector and method
selector belong to the multi-account operator GUI.

The native prompt is launched as the current executable:

```text
imapcacheproxy auth prompt <account>
  --database-path <path>
  --storage-path <path>
  --control-socket <path>
```

The command opens the native eframe authentication view with the account
preselected. It submits through the existing control socket and
`CredentialStore`, exactly like `auth gui`. Secrets are not placed in the
spawned process arguments or environment; inherited
`IMAPCACHEPROXY_PASSWORD_*` variables are removed from the prompt child.

Attention is rate-limited per account. Authentication failures and startup
checks use a ten-minute window; client-login checks use a one-minute window so
a user action can prompt again after a missed or dismissed startup prompt. A
failed authentication also removes the account from the scheduler.

Credential submission currently reports storage and verification separately
only in the sense that the runtime logs and notifies that a credential was
stored, then the first successful synchronization for that account logs and
notifies upstream acceptance. An upstream rejection logs and notifies the
failure and removes the account from the scheduler.

Implemented behavior (G143, G152): password and auto-password submission
performs a real login before activating the account. `auth start` reports
`authenticated` only after acceptance. With zero retention the password is not
placed in the runtime credential store; with a positive
`secret_memory_ttl_seconds` it is sealed there until expiry. The accepted
connection is adopted into the shared pool. Rejection leaves the account
pending and reports the failure. OAuth, client-certificate, Kerberos, and
environment behavior remain unchanged apart from the in-memory sealing of the
credential map.

**Decision references:** D068, D071, D075, D076, D098.

### 10.4.2 Password retention and Secret Service (G143, G152, D089, D098)

By default, passwords are not cached in the runtime credential store. An
upstream password may exist transiently while supplied to a connection attempt
and, on success, in the client that asked for it while the operator answers the
save offer (D090). Secret Service owns any explicitly saved password; the proxy
does not copy it into SQLite or TOML. A connection that is already authenticated
never requires the password again.

The operator may set `secret_memory_ttl_seconds` to a positive value. The
verified password is then sealed with AES-256-GCM under a random process-local
key and kept in the credential map until submission time plus the TTL. New
connections may reuse it without unlocking Secret Service. A periodic reaper
removes expired entries, and lookups also reject them. The TTL is fixed, not
sliding. Zero is the default and preserves the one-use path.

The setting is managed through the global configuration CLI:
`config set secret-ttl SECONDS --yes` and
`config unset secret-ttl --yes`. `secret-ttl`, `secret_ttl`, `sttl`, `ttl`,
and `secret_memory_ttl_seconds` are accepted aliases. The command edits the
top-level TOML key in the configuration file, and the running control plane
reloads it immediately. Reloading to zero also removes every finite-lifetime
credential entry. The reaper runs even when the startup value is zero so a
reload from zero to positive is honored. This is a global configuration
setting, not a policy field, so `policy set` rejects `secret-ttl`.

The sealing construction is defined in `src/auth/secret_memory.rs`. A
256-bit key is generated from `rand::rngs::OsRng` once per process and held in
`Zeroizing<[u8; 32]>`. Each value gets a fresh 96-bit nonce from `OsRng` and is
encrypted with `ring::aead::LessSafeKey` using AES-256-GCM and empty additional
authenticated data. The ciphertext and GCM tag are stored in
`Zeroizing<Vec<u8>>`; decryption returns another zeroizing buffer. The key is
never written to disk, never serialized, and never exposed through the public
API. A second process cannot open a sealed value because it has a different
random key.

The random key lives in the same process memory as the ciphertext. Sealing and
`Zeroizing` reduce exposure of the credential map and plaintext buffers, but a
full process-memory compromise recovers the key too. This feature is not a
boundary against that attacker.

The save offer is resolved after verification:

```text
auth start <account>            (CLI: prompt on a terminal)
GUI authentication form         (native window or web dialog)
  -> control SetCredential { ... }
  -> one real upstream login, session adopted
  -> status: saved_password = null, save_password_offer = true
  -> client asks "save this password in the system keyring?"
  -> on approval: control SavePassword { name, secret } -> keyring write
```

With zero retention the server keeps no password after the login, so the client
that still holds the submitted value asks the question and, if the operator
approves, sends it once more for the keyring write. With a positive retention
period the server may already hold the verified password, but the save choice
still belongs to the client that submitted it. `SavePassword` refuses an account whose
method does not use a password and an account without a verified login.
`--save-password` saves without asking; `--no-save-password` suppresses the
offer; JSON output never prompts and reports `save_password_offer` instead.

The implementation must reuse an authenticated session across synchronization
jobs while respecting the per-account connection limit (D086). Revoke,
account removal, configuration changes, shutdown, and uncertain protocol state
must invalidate the relevant session. Credential availability checks must not
consume a one-use password or prompt the operator. Do not save or replace a
password before upstream acceptance. A new connection can require another
prompt if Secret Service cannot provide the password.

**Implementation status (2026-12-28, G143 achieved).**

- `src/upstream/session_pool.rs` implements the per-account pool, connection
  accounting, endpoint binding, authenticated-session adoption,
  `retain_if_current`/`retain_accounts` invalidation, `clear`, and
  authenticated-lease cancellation/check-in. Idle, leased, and auxiliary
  QRESYNC connections all count against the account limit.
- `src/upstream/sync.rs` runs scheduled, client-demanded, and lazy content work
  through `sync_account_with_pool`, `sync_configured_accounts_with_pool`, and
  `sync_demanded_mailbox_with_pool`. The demanded path uses only unreserved
  capacity, observes the interactive waiter counter between metadata batches,
  and returns a yielded demand to the queue. QRESYNC auxiliary selection takes a
  counted pool slot when one is free and falls back to complete UID
  reconciliation otherwise. A session remains usable after its one-use password
  is gone.
- `src/control.rs` verifies password and auto-password submissions with one
  `connect_with_credential` login, adopts the authenticated connection, and
  either removes the password or stores it with the configured TTL.
  `save_password` is threaded through `ControlRequest::SetCredential`; Secret
  Service is written only after successful login. Revocation, method changes, reconfiguration, account
  removal, limit changes, shutdown, cancellation, timeout, and uncertain state
  invalidate pooled sessions. Revocation reports a failed keyring deletion.
- `src/auth.rs` encrypts every credential-map entry with a process-local
  AES-256-GCM key and supports fixed TTLs for password entries.
- `src/upstream/credentials.rs` removes non-retained one-use password entries
  on first lookup, reuses retained entries until expiry, does not consume or
  prompt during availability checks, and withholds a rejected saved credential
  until new credentials are supplied.
- `src/keyring.rs` provides the Secret Service read, consent-gated write, and
  deletion paths; `NoPasswordVault` is used when no system keyring is
  configured.
- `src/main.rs` shares one `Arc<SessionPool>` across scheduled sync, the demand
  worker, and lazy content fetch, and clears it on shutdown. `auth start`
  reports `saved_password` and warnings after the login, in text and JSON
  output, and `auth revoke` surfaces deletion warnings. Status remains free of
  secret material.
- `src/gui/native.rs` and `src/gui/assets/app.js` read the `auth start` result
  and report verification, whether the password was saved, and any save
  warning, instead of assuming the password was stored (D089). Both ask the
  save question after success: the native window shows an inline decision and
  the web GUI a confirmation dialog, then call `auth save-password` (D090).
- `src/control.rs` adds `ControlRequest::SavePassword`, `save_password_offer`,
  and `AccountStatus::password_stored`. Saving after the fact keeps the adopted
  session, because the stored password is the one just verified.
- `src/cli.rs`/`src/main.rs` add `auth save-password` and the interactive
  `[y/N]` offer on `auth start`, with `--save-password` for an unprompted save
  and `--no-save-password` to suppress the offer.

**Verification:** loopback tests cover acceptance, rejection, one-use
consumption, session adoption, scheduler registration, revocation, endpoint
invalidation, and auxiliary connection accounting. `cargo fmt --check`,
`cargo check --all-targets`, strict Clippy, and `cargo test` passed
(438 passed; one opt-in real-client test ignored), including the
post-verification save offer. A live desktop Secret Service instance was not
available; loopback provider and consent/failure tests supplement that
environment verification.

## 10.5 Operator GUI

The operator GUI is a second presentation layer over the existing CLI command
surface. It does not own account, authentication, or storage state.

```text
account gui / auth gui
  -> loopback web server (default) or native eframe window (--native)
  -> GUI backend
  -> existing CLI subprocess
  -> existing database, control socket, and storage
```

The web GUI binds to a loopback address only. At launch it generates a random
session token, prints a URL containing the token, and validates the token at
`/`. A successful launch sets an `HttpOnly`, `SameSite=Strict` session cookie.
The operator opens the printed URL; the browser is not auto-opened, so the
token does not enter another process's argv. Reloads authenticate with the
session cookie. API requests require that cookie and an `X-GUI-Request: 1`
header.
Responses use a strict content security policy, `Cache-Control: no-store`,
`Referrer-Policy: no-referrer`, and embedded first-party assets only.

The backend invokes the project binary with the documented account and auth
subcommands and parses their JSON output. This preserves one account and
authentication implementation and the existing control-socket notifications. Secrets are
passed to the child through inherited file descriptors on Unix
(`--secret-fd` and related flags). Secrets are never
placed in argv, URLs, HTML, JavaScript, browser storage, logs, or persistent GUI
state. On non-Unix platforms, secret-bearing GUI actions report that
file-descriptor transport is unavailable.

The native GUI uses the same backend in-process. It runs long operations on a
worker thread and refreshes account and authentication snapshots through a
channel, so the window remains responsive. It provides the same account
lifecycle and runtime authentication operations as the web GUI.

OAuth device-code enrollment remains a CLI operation because it requires an
interactive provider flow. The GUI can store an existing refresh token or a
client certificate. Purge requires explicit confirmation in both GUI modes.

**Packaging boundary (G144):** The native prompt and operator window share the
eframe/winit/glutin graphics stack, which loads its X11, Wayland, keyboard, and
GL libraries with `dlopen` instead of through the linker: winit opens `Xlib`,
`Xcursor`, `Xlib_xcb`, and `XInput2`; x11rb opens `libxcb`; xkbcommon-dl opens
`libxkbcommon` and `libxkbcommon-x11`; glutin opens `libGL` and `libEGL`; and
wayland-sys opens `libwayland-client`, `libwayland-egl`, and `libwayland-cursor`.
`dlopen` searches the calling object's runtime path and the system cache, never
the linker's input paths, so a package store path is unreachable unless it is
recorded in the executable.

`build.rs` therefore implements the packaging configuration: on a Linux target
it resolves the full set of pkg-config modules above, links them with
`--no-as-needed` so each one becomes a `DT_NEEDED` entry, and emits the
build-time library directories as `RUNPATH` entries. The loader maps those exact
libraries before `main`, and the later `dlopen` calls resolve to the
already-mapped objects, so no runtime search path is required. A missing module
fails the build instead of deferring the failure to the first window. This is
the default, so a package definition only declares the inputs. Setting
`IMAPCACHEPROXY_GUI_SYSTEM_LIBS=1` restores runtime loading for builds that
cannot supply the development packages, such as cross-compilation, and has no
effect on other targets. Removing `dlopen` itself is ruled out in D088 because
the upstream crates expose no build-time linking option. The web GUI and
authentication security boundaries are unchanged.

**Decision references:** D065, D087, D088.

# 11. Future Extensions

The architecture should accommodate the following without major redesign.

## 11.1 SMTP and Outbox

The SMTP submission interface and persistent Outbox are implemented.

- The Outbox is an account-scoped local-only mailbox named `Outbox`. Clients
  submit messages with `APPEND`.
- The metadata database stores the envelope sender, recipient list, status,
  attempts, next attempt time, and last error.
- `src/smtp/client.rs` performs SMTP submission with implicit TLS, STARTTLS, or
  explicitly allowed plaintext, plus `AUTH PLAIN`/`AUTH LOGIN`.
- `src/smtp/worker.rs` independently submits queued messages, retries with
  exponential backoff, and marks permanent failures after the configured
  attempt limit.
- Submission status is available in the database and in `--health` output.

The worker does not share mailbox state ownership with the IMAP server. It
loads content through the mailbox service and updates only Outbox status.

**Decision references:** D020, D034, D063.

## 11.1.1 Policy hot reload

`MailboxService` stores the `PolicyRegistry` behind a shared read-write lock.
Readers take a short read lock and copy the effective policy; a reload builds a
complete new registry and swaps it under the write lock. Synchronization and
client operations therefore see either the old or the new snapshot, never a
partial one. In-flight work finishes with the snapshot it already read.

The G110 file-watch reload remains available for imported accounts. Once G115
makes accounts database-authoritative, policy changes are delivered through the
local control socket and the registry is replaced in the same way. A parse or
validation failure leaves the previous registry in place. Listener, storage,
database, and credential settings require a restart.

**Decision references:** D017.

## 11.1.2 Per-mailbox storage limits

Each mailbox policy may set `storage_limit_bytes`. The effective policy carries
the limit independently of the global limit. Eviction first applies age-based
retention, then each mailbox limit, then the global limit. Mailbox groups are
evicted oldest-access first, and already-selected content is not counted twice.
A zero or omitted mailbox limit disables only that mailbox limit; the global
limit still applies. Health output reports the configured limit and the current
complete-content usage for each configured mailbox.

**Decision references:** D064.

## 11.1.3 Local-destination move policy

An account sets `local_move_policy`. `reject` is the default and preserves the
previous refusal. `copy_only` copies the message to the local-only destination
and keeps both the local source and upstream state. `move_after_copy` copies,
removes the local source, and queues a `delete` operation for the upstream
source. Replay marks the upstream messages `\Deleted` and expunges them. If
that replay fails, the existing conflict path records the failure and the local
copy is untouched. The policy is part of the effective account policy, so
`policy show` and `--health` report it.

**Decision references:** D018.

## 11.1.4 Policy editing

Policy editing supports global, account, and mailbox scopes.

- Global defaults live in the configuration file, alongside `user`, `data`,
  `database-path`, and `storage-path`.
- Account and mailbox overrides are stored with the account record in the
  metadata database.
- `policy show` reports effective values and their source.
- `policy get` reports one scope.
- `policy set` uses one positional grammar: `-g OPTION VALUE`,
  `ACCOUNT -a OPTION VALUE`, or `ACCOUNT MAILBOX OPTION VALUE`.
- `policy unset` removes one option with `-g OPTION`, `ACCOUNT -a OPTION`, or
  `ACCOUNT MAILBOX OPTION`.
- `policy reset` removes all overrides for a scope.
- `policy validate` checks without writing.
- Option names use hyphens in the CLI; underscore spelling remains accepted
  for compatibility. Global edits preserve unrelated keys and comments in the
  configuration file.

Every mutation is validated by the same policy loader used at startup before it
is applied. Account and mailbox edits use the database transaction path. A
running server receives the change through the control socket and replaces the
`PolicyRegistry` atomically. A validation failure leaves the previous policy in
place and returns the error to the CLI or GUI.

The TOML path remains available for declarative import and for global defaults.
It uses `toml_edit`, preserving comments and formatting, writes a temporary file
in the same directory, parses it with the startup loader, and renames it over
the original only after validation succeeds. A lock file serializes editors.

The native and web GUI dashboards call the same policy service. They do not
write the database or TOML directly, and they do not implement a second
validation path.

**Decision references:** D017, D019, D091, D096, D101.

## 11.1.5 Command-line interface architecture

The CLI is a thin operator adapter over the same services used by the server.
It must not duplicate mailbox, policy, Outbox, or storage logic.

- `src/cli.rs` owns the command tree, parsing, help text, compatibility
  aliases, and JSON rendering.
- Command handlers call `MailboxService`, `Database`, `PolicyRegistry`, the
  storage layer, or the existing internal listeners.
- The server startup path remains available through `server run` and the legacy
  bare invocation.
- Destructive commands require explicit confirmation or an explicit `--yes`
  flag.
- Read-only commands never open a listener and never mutate state.
- Command output must be safe for logs: no credentials, tokens, or message
  bodies.

**Decision references:** D019, D055.

### Shared CLI configuration resolution

`src/cli.rs` resolves application configuration for server and operator
commands. It reads the selected TOML file, applies explicit CLI overrides,
resolves missing paths, and validates the resulting configuration. The TOML
loader expands home-relative paths and derives missing TOML paths from `data`.
The legacy
pair is selected by the metadata database, not by the presence of a standalone
message directory. GUI subprocesses use the same resolution and receive the
same explicit overrides. `user` configures the local listener username;
existing local login environment variables take precedence, and the password
still comes from `IMAPCACHEPROXY_LOCAL_PASSWORD`. Upstream credential handling
is unchanged.

**Decision reference:** D084.

### Policy dashboard

The operator GUI adds a policy dashboard to both the native and web interfaces.
It is a read/write view over the same control-plane policy operations used by
the CLI:

- list global, account, and mailbox scopes,
- show effective values and whether each value is inherited or overridden,
- edit `headers_recent_days`, `download_recent_days`, `download_on_demand`,
  `interactive_priority`, `interactive_max_wait_seconds`,
  `interactive_max_bytes`, and `interactive_reserve_connections`,
- reset an override and restore inheritance,
- validate and report field-level errors,
- refresh after a successful change.

The dashboard receives policy values as data. It must not receive message
content or credentials. The web dashboard keeps the existing loopback,
session-token, CSRF-header, and content-security-policy protections.

**Decision references:** D091, D096.

## 11.1.6 SMTP submission multiplexer listener

This component is implemented by G159 in `src/smtp/server.rs`, with the global
queue in `src/database/global_outbox.rs` and the M1-service operations in
`src/service.rs`. D105 is decided.

The listener is a separate inbound SMTP submission endpoint. It
accepts SMTP envelopes, parses the message headers, selects an outbound route,
and durably queues the message through the M1-service. It must not write
mailbox tables or message files directly, and it must not share mutable mailbox
state with the IMAP server.

Routing order:

1. Normalize the `From` mailbox.
2. Match it against the account SMTP identity (`[accounts.smtp].from`).
3. Queue a match into that account's local-only `Outbox` and submit through the
   existing account SMTP profile.
4. If no account matches and a global fallback profile exists, queue for the
   global profile and raise a warning notification.
5. Otherwise reject the message.

The account SMTP profile keeps the existing credential fallback: an explicit
SMTP `auth_reference` wins, otherwise the account IMAP reference is used. The
SMTP username falls back to the IMAP username when the SMTP username is empty.

The listener is disabled unless `[smtp_listener].enabled = true`. It binds to
loopback only and selects exactly one transport mode: plaintext, STARTTLS, or
implicit TLS with a configured certificate and key. It requires `AUTH PLAIN` or
`AUTH LOGIN` using the same local credentials as the IMAP listener
(`IMAPCACHEPROXY_LOCAL_USER` and `IMAPCACHEPROXY_LOCAL_PASSWORD`) and rejects
anonymous submission.

Account SMTP identities are parsed and normalized at configuration load. Each
`[accounts.smtp].from` must contain exactly one mailbox, and normalized
identities must be unique across accounts. Runtime matching strips the display
name, trims, ASCII-lowercases the address, and requires exactly one `From`
mailbox. `MAIL FROM` must normalize to the same mailbox for account routing.
Alias, plus-address, domain-wildcard, and fuzzy matching are not supported.

The global fallback preserves the `From` header and sets the envelope sender to
the fallback profile's `from` address. The authenticated local user may send to
any recipient through the fallback in the first version; recipient-count and
rate limits still apply. No recipient allowlist is required initially.

The existing `append_local_message` path derives recipients from message
headers. The listener needs a distinct M1-service operation that accepts the
SMTP envelope recipients, the account or global route, and the complete content,
and atomically stores the message plus its queue record. The global fallback
queue is a dedicated M1-owned global Outbox; it must not be represented as an
arbitrary account's Outbox.

The listener introduces an inbound SMTP trust boundary. It must not be an open
relay. D105 is decided: explicit activation, local-credential authentication,
loopback binding, one selected transport mode, a dedicated global Outbox,
exact normalized `From` matching, and global fallback envelope rewriting are
recorded and implemented by G159. The requirement is in
`REQUIREMENTS.md` §9.1.

**Decision references:** D020, D034, D063, D105.

## 11.2 Multiple Accounts

Multiple upstream IMAP accounts are a required capability.

Accounts are stored in the metadata database and managed through the `account`
CLI. Import and export files are declarative inputs, not the runtime source of
truth. Each account has its own:

- Immutable UUID and mutable local namespace name.
- Lifecycle state and runtime authentication state.
- Connection, authentication, and TLS settings.
- Synchronization policy overrides.
- Connection limits and backoff state.
- Health and synchronization status.

Mailbox and message identities must be scoped to an account. Local clients access account mailboxes through an account-scoped namespace; the initial proposed form is `<account>/<remote-mailbox>`. Account prefixes remain the default multi-account model. Per-account listeners are deferred backlog and are not assigned to Milestones 22–25. Hostname-based routing is not supported because IMAP has no host header; only distinct listener addresses or TLS SNI could provide it.

Cached-only accounts remain visible in health and policy reports, marked as
`cached_only`, but are not synchronized. Their content is subject to an explicit
retention policy, not an automatic exemption.

The local authentication policy must map a client session to the accounts it may access. A failure or misconfiguration in one account must not expose another account's data or stop synchronization of other accounts.

Per-account and per-mailbox download, header, interactive, and retention
overrides are part of the same policy model. Unspecified mailbox fields inherit
from the account policy; account fields inherit from global defaults. A zero
retention value disables age-based retention for that scope. A zero header or
body window means all messages; a zero interactive byte limit means unlimited.

## 11.3 Multiple Local Clients

The system should allow multiple clients to connect simultaneously.

They must observe consistent mailbox state.

## 11.4 Additional IMAP Extensions

The local IMAP server may support additional extensions over time.

Each extension must be evaluated against the local mailbox semantics before being advertised.

## 11.5 Separate Services

The mailbox backend, synchronization engine, or storage service may eventually become separate processes.

Their logical interfaces should make this possible without requiring it initially.

---

# 12. Architectural Decisions and Deferred Decisions

## 12.1 Decisions Established

| Area | Decision | Decision IDs |
|---|---|---|
| Overall architecture | Persistent synchronized local mailbox | D001 |
| Client interface | Local IMAP server | D001, D003 |
| Front-facing protocol implementation | Project-owned session layer in `src/server`; no suitable embeddable server was found. `imap-codec` is dev-only for protocol smoke tests. | D003, D051 |
| Local storage | Persistent metadata database and message storage | D004, D005 |
| Storage limits | Global and per-mailbox limits; zero disables the mailbox limit | D064 |
| Synchronization | Independent background synchronization engine | D006 |
| Caching | Metadata-first, recent-message body download, lazy older content | D028, D043 |
| Offline operation | Serve locally available mailbox data | D001, D028 |
| Search | Local search index | D016 |
| Message identity | Account + Mailbox + UIDVALIDITY + UID | D059 |
| Client independence | No dependency on a specific mail client | D001 |
| Account identity and lifecycle | Immutable UUID, mutable local alias, explicit lifecycle | D007, D024, D025 |
| Security boundary | Verified upstream TLS, loopback default, local control socket | D011, D012, D021, D022 |
| Future sending | Persistent Outbox and SMTP support | D020, D034, D063 |
| Process architecture | Logical modularity; process separation optional | D013, D014 |

## 12.2 Decisions Recorded in IMPLEMENTATION_PLAN.md and DECISIONS.md

The following are recorded in `IMPLEMENTATION_PLAN.md` and tracked in
`DECISIONS.md` rather than duplicated here:

- Front-facing protocol implementation details: D003, D051.
- Database technology and multi-database scope: D004, D035, D049.
- Message storage format and directory layout: D005.
- Search engine technology: D016.
- Exact Rust traits and function signatures: D026.
- Async runtime and task organization: D006.
- Internal communication protocol and adapter ownership: D013, D014, D058.
- Configuration file format and account import/export: D007, D010.
- Credential encryption mechanism and unlock policy: D030, D031, D041, D047.
- Exact crate dependencies and versions: D026.
- Per-mailbox storage limits: D064.
- Policy scopes, defaults, tiered sync, interactive priority, planner boundary,
  and policy control surfaces: D091, D092, D093, D094, D095, D096.

`DECISIONS.md` is the authoritative status register for these choices. Its §11
maps this document's sections back to decision IDs.

---

# 13. Design Acceptance Criteria

The architecture is considered adequately defined when:

1. The front-facing IMAP server can be replaced without redesigning mailbox storage.
2. The synchronization engine can run without client connections.
3. The mailbox backend can serve data independently of upstream connectivity.
4. Metadata and message content have separate persistence responsibilities.
5. Cache availability is distinguishable from remote message existence.
6. UID and UIDVALIDITY semantics are explicitly maintained.
7. Concurrent client access and background synchronization are supported.
8. Incomplete downloads cannot appear as complete cached messages.
9. Synchronization can recover after process restarts.
10. SMTP and Outbox support reuses the mailbox, storage, and credential architecture.

---

# 14. Final Architectural Direction

The project will be developed as a persistent local IMAP mailbox backed by an independent upstream synchronization engine.

A project-owned IMAP session layer will provide the client-facing protocol
implementation. No embeddable Rust IMAP server with a compatible license and a
pluggable mailbox backend was found.

The project's own mailbox backend (`MailboxService`) will provide the local
data model and operations, backed by persistent metadata storage and message
storage.

The synchronization engine will independently maintain consistency with the remote IMAP server.

The system must serve cached content locally, retrieve missing content when online, and continue providing access to locally available mail when offline.

Technology choices and their decision records are maintained in `IMPLEMENTATION_PLAN.md`.

**The fundamental design decision is to synchronize mail into a local mailbox and serve that mailbox through IMAP, rather than intercepting and caching individual upstream IMAP commands.**

