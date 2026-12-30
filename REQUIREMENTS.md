# IMAP Caching Proxy — Requirements

**Status:** Initial authoritative requirements  
**Document:** `REQUIREMENTS.md`

Material decisions that constrain these requirements are tracked in
`DECISIONS.md`; the reverse index is `DECISIONS.md` §11.1.

---

## 1. Project Objective

Develop an IMAP caching proxy that makes remote IMAP mailboxes behave as though they are available locally on the user's computer.

The proxy must provide a persistent local representation of one or more remote IMAP accounts, their mailboxes, messages, metadata, and synchronization state.

It must allow existing IMAP clients, including lightweight clients such as Emacs Gnus, Mutt, and Wanderlust, to access mail through a local IMAP endpoint.

The system must provide:

- Fast access to previously synchronized messages.
- Offline access to locally available mail.
- Support for multiple independently configured upstream IMAP accounts.
- Background synchronization with each upstream IMAP account.
- Configurable caching and synchronization policies.
- Graceful operation during slow, intermittent, or unavailable network connections.
- A foundation for future offline email composition and sending.

The implementation must not depend on any particular email client.

## 2. Core Architectural Decision

The project shall implement a **persistent, synchronization-based local mailbox**, rather than a simple IMAP command-response cache.

The architecture consists of four major subsystems:

1. IMAP Proxy / Local IMAP Interface
2. Persistent Mailbox Database and Message Storage
3. Upstream Synchronization Engine
4. Local Search and Indexing Engine

These subsystems must have clearly separated responsibilities.

### Reuse of an Existing IMAP Server Implementation

The project should prefer reusing an existing, mature Rust IMAP server
implementation for its client-facing IMAP interface rather than implementing the
entire IMAP server protocol from scratch.

The selected implementation must be capable of serving as the front-facing IMAP
server for the caching proxy.

It must be possible to integrate or extend it so that mailbox and message
operations are backed by the project's local persistent mailbox and storage
subsystems rather than requiring a conventional remote mailbox backend.

The selected implementation must support the protocol functionality required by
this project, including correct IMAP session handling, message retrieval,
mailbox operations, UID semantics, and offline access.

The choice of a specific Rust IMAP server, its integration strategy, and any
required modifications are implementation decisions and must be documented
separately in `IMPLEMENTATION_PLAN.md`.

Reusing an existing server must not constrain the project's core mailbox,
synchronization, and storage architecture unnecessarily.

If evaluation finds no existing server that can be embedded with a custom
mailbox backend under a compatible license, the project may instead build the
front-facing session layer on a Rust IMAP codec. The evaluation and decision
must be documented in `IMPLEMENTATION_PLAN.md`.


**Decision references:** D001, D002, D003, D004, D005, D006, D013, D014, D050, D051.

### 2.1 IMAP Proxy / Local IMAP Interface

The proxy exposes a local IMAP endpoint to email clients.

Clients connect to the local endpoint instead of connecting directly to the upstream IMAP server.

The local interface must provide standard IMAP functionality and serve locally stored information whenever possible.

It must:

- Accept multiple IMAP client connections.
- Maintain independent client sessions.
- Support standard IMAP commands and responses.
- Expose locally synchronized mailboxes and messages.
- Serve cached messages without requiring an upstream connection.
- Retrieve missing content from upstream when online and permitted by configuration.
- Handle IMAP session state correctly.
- Support unsolicited responses and IDLE.
- Maintain correct UID, UIDVALIDITY, sequence number, and mailbox state semantics.

The local interface must not assume that every client connection corresponds to a single upstream connection.

**Decision references:** D003, D011, D012, D028, D033, D048, D059.

### 2.2 Persistent Mailbox Database

The database maintains the local representation of each configured remote IMAP account and its mailboxes.

It must store:

- Account identities and per-account settings.
- Account-scoped mailbox and message identity.
- Mailbox names and attributes.
- Mailbox hierarchy and delimiters.
- UIDVALIDITY and UIDNEXT.
- Message UIDs.
- Message flags.
- Internal dates.
- Message sizes.
- Message envelope information.
- Header metadata.
- MIME structure.
- MODSEQ information when supported.
- Synchronization checkpoints.
- Local message availability state.

The database must distinguish between:

- A message known to exist upstream.
- A message whose metadata has been downloaded.
- A message whose complete content is locally available.
- A message whose content is partially available.
- A message awaiting synchronization.
- A message whose upstream state has changed.

The database must survive process restarts and system reboots.

The database must maintain account isolation. Data from one account must not be visible through another account's namespace.

**Decision references:** D004, D005, D007, D024, D025, D035, D049.

### 2.3 Persistent Message Storage

Actual message content must be stored locally.

The storage system must support:

- Complete RFC 5322 messages.
- Message headers.
- Message bodies.
- MIME structures.
- Attachments.
- Partial message content where supported.
- Efficient retrieval of individual messages and MIME sections.

The storage implementation should be independent of the IMAP protocol implementation.

Messages should be stored in a form that allows efficient retrieval without requiring the upstream server.

The system must avoid unnecessary duplication of message content.

Message content must be associated with the account that owns the message. Storage references must not allow cross-account access.

**Decision references:** D005.

### 2.4 Upstream Synchronization Engine

The synchronization engine is responsible for maintaining consistency between the local mailbox and each configured upstream IMAP account.

It must operate independently of individual client requests.

Responsibilities include:

- Connecting and authenticating with each upstream account independently.
- Isolating per-account failures so one account cannot stop another.
- Discovering mailboxes.
- Detecting new messages.
- Detecting deleted messages.
- Detecting changes to flags and other metadata.
- Downloading message headers and metadata.
- Downloading complete messages according to configured policy.
- Updating the local mailbox database.
- Handling connection failures.
- Resuming synchronization after connectivity returns.
- Maintaining per-account synchronization checkpoints.

The synchronization engine should use IMAP capabilities such as:

- UID SEARCH
- UID FETCH
- UID STORE
- UID COPY
- UID MOVE
- UID EXPUNGE
- IDLE
- CONDSTORE
- QRESYNC

Use CONDSTORE and QRESYNC when supported by the upstream server. Provide compatible fallback synchronization strategies when they are unavailable.

UID-based synchronization must be preferred over message sequence numbers.

Each account has its own connection lifecycle, credentials, TLS settings, synchronization state, and error status. One account's authentication or network failure must not terminate the local service or stop synchronization of other accounts.

Mailbox synchronization within an account must be fair. A single large or slow
mailbox must not consume the entire account job before later mailboxes run.
Mailboxes are ordered by least-recent attempt, INBOX is attempted after other
mailboxes in the same attempt bucket, and each mailbox has a bounded time slice.
When a mailbox exceeds its slice, its partial metadata is retained, the
connection is reset before the next mailbox, and the mailbox failure does not
hide successful work in other mailboxes.

Client demand takes precedence over that fair rotation. When a local client
selects, examines, or stats a mailbox, the requested mailbox (newest demand
first) must be synchronized before mailboxes chosen only by rotation. If a free
upstream connection slot exists for the account, within its configured
connection limit, the demanded mailbox is synchronized in parallel on its own
connection and the running pass is not disturbed. If no slot is free, the
running pass abandons the current mailbox at the next safe boundary: partial
metadata is retained, the mailbox is not recorded as failed, and it is retried
on a later pass. Repeated demand for the same mailbox coalesces into one
synchronization. `STATUS` never blocks. `SELECT`/`EXAMINE` may wait up to a
bounded interval when the mailbox has never completed a synchronization and has
no local messages, so the first view is not a misleading empty mailbox. If the
mailbox is still unsynchronized when the interval expires, the command must
return an explicit unavailable response with the last synchronization error
rather than `0 EXISTS`. A mailbox with a completed empty synchronization must
still be reported as empty.
When the parallel worker cannot obtain a connection slot, the demand must stay
pending for the running pass rather than being discarded. The running pass
claims the demanded mailbox when it starts it, and the worker must not run the
same demand again. A demanded mailbox gets a longer synchronization slice than
background rotation and fetches its newest UIDs first, so a large backlog shows
recent messages before older ones when a slice expires. A mailbox already
claimed by the demand worker must not be synchronized concurrently by the
account pass.

**Decision references:** D006, D013, D014, D015, D080.

### 2.5 Local Search and Indexing Engine

The system should maintain local indexes for efficient message searches.

The index should support searchable fields such as:

- Subject
- From
- To
- Cc
- Date
- Message-ID
- Message body text
- Mailbox
- Flags

Searches should use local indexes whenever possible.

The implementation must distinguish between:

- Results known to be complete from local data.
- Results that may be incomplete because some message content has not yet been downloaded.

When online, the system may retrieve missing information to complete a search, subject to configuration.

**Decision references:** D016.

## 3. Caching Strategy

The caching strategy must resemble the persistent local synchronization model used by desktop email clients.

It must not be limited to a fixed-duration in-memory cache.

The system must use multiple levels of caching.

### 3.1 Mailbox Metadata

Mailbox information should be synchronized proactively.

Cache:

- Mailbox names.
- Mailbox hierarchy.
- Mailbox attributes.
- UIDVALIDITY.
- UIDNEXT.
- Message counts.
- Mailbox synchronization state.

### 3.2 Message Metadata

Message-list metadata should be downloaded proactively for every discovered
message.

At minimum, cache:

- UID.
- Flags.
- Internal date.
- Message size.
- Envelope.
- Subject.
- Sender and recipients.
- Message-ID.
- MIME structure, where available.

Message-list metadata is required to answer mailbox listing, sequence-number,
flag, and summary requests without upstream access. The proxy must not force a
client to fetch this metadata on demand merely because the message is old.

This should allow clients to display mailbox listings and message summaries
without downloading every message body.

### 3.3 Message Headers

Raw RFC822 headers are downloaded proactively for messages inside the
configured header window.

- The header window is `headers_recent_days`. The default is 365 days; `0`
  means all messages.
- Messages outside the header window are not proactively downloaded. Their
  headers may be synthesized from cached envelope metadata, or fetched on
  demand when interactive fetching is enabled.
- A metadata-only refresh must never erase headers that are already cached.
- Downloaded headers remain available offline until retention or eviction
  removes them.
- Header download policy may be overridden per account and per mailbox. A
  per-mailbox override inherits unspecified fields from the account default.

The client controls which headers it requests. The proxy controls whether it
pre-fetches them and how a cache miss is satisfied.

### 3.4 Message Bodies

Message bodies should follow a configurable download policy.

The system should support:

1. **Lazy download:** Download the body when requested by a client.
2. **Background download:** Download bodies asynchronously after discovering messages.
3. **Full synchronization:** Download all message bodies for selected mailboxes.
4. **Recent-message synchronization:** Download complete messages within a configurable recent period.
5. **Hybrid synchronization:** Download recent messages completely and older messages lazily.

The default policy should prioritize recent messages while retaining metadata for older messages.

The default proactive body window is the most recent 30 days. The window is
configurable globally, per account, and per mailbox through
`download_recent_days`; `0` means all bodies.

Background body downloads are durable work. When the policy queues a body, the
runtime must execute the queue, survive restarts, and record per-message
failures. Queuing a body without executing it is not sufficient.

Download policy may be overridden per account and per mailbox. A per-mailbox
override inherits unspecified fields from the account default. Setting
`download_on_demand = false` disables upstream retrieval of uncached bodies;
only proactively downloaded content is served.

#### 3.4.1 Interactive content fetching

A client `FETCH` for uncached body, header, or MIME-section content is an
interactive request.

The system must:

1. Serve a cache hit without upstream access.
2. Fetch a cache miss when `download_on_demand` is enabled and upstream is
   available.
3. Give interactive content fetching priority over background synchronization.
4. Reserve connection capacity for interactive work when the account connection
   limit allows it. With a single connection, background work must yield at a
   safe command or mailbox boundary so the interactive request can reuse the
   authenticated session. Client-demanded mailbox synchronization is background
   work for this rule; when it yields, its demand must be requeued rather than
   dropped.
5. Bound the interactive wait. If content cannot be obtained within
   `interactive_max_wait_seconds`, return a tagged temporary failure such as
   `NO [UNAVAILABLE]` instead of leaving the client to time out.
6. Respect `interactive_max_bytes`; zero means unlimited.
7. Never report an existing message as nonexistent merely because its content
   is not cached.

Uncached body content must not be returned as `NIL` while on-demand retrieval is
enabled and upstream is reachable. When retrieval is disabled by policy, the
proxy may return `NIL` and must document that behavior.

### 3.5 Attachments

Attachments should follow a configurable policy.

By default:

- Store attachments as part of a complete downloaded message.
- Do not independently download missing attachments before they are requested.
- Support fetching missing content when online.
- Preserve downloaded attachments for offline use.

### 3.6 Local Retention

The system should support configurable retention policies.

Possible policies include:

- Keep all downloaded messages indefinitely.
- Keep messages within a configured age.
- Keep messages within a configured storage limit.
- Preserve metadata while evicting older message bodies.
- Exclude selected mailboxes from full-body synchronization.

Eviction must never silently remove mailbox metadata or incorrectly mark a remotely existing message as deleted.

Content retention may be overridden per account and per mailbox. A value of
`0` disables age-based retention for that scope. The global storage limit
remains global.

The system must distinguish between an uncached message and a nonexistent message.

**Decision references:** D028, D038, D043, D060, D064.

## 4. Configuration and Default Behaviour

The system must be configurable through a configuration file.

The configuration must support one or more upstream IMAP accounts. Each account has its own connection, authentication, TLS, and synchronization settings.

Configuration should support sensible defaults so that a new installation can work without extensive tuning.

All important synchronization and caching policies must be configurable.

The following values are initial proposed defaults. They should be adjustable without recompiling the application.

| Configuration | Default | Description |
|---|---:|---|
| Local IMAP address | `127.0.0.1:1143` | Client-facing IMAP endpoint |
| Upstream IMAP TLS | Enabled | Secure upstream connection |
| Upstream connection timeout | 30 seconds | Connection establishment timeout |
| Reconnect interval | 30 seconds | Initial retry interval |
| Maximum reconnect interval | 15 minutes | Exponential backoff limit |
| Background synchronization | Enabled | Synchronize independently of clients |
| IDLE | Enabled when supported | Detect remote changes |
| Mailbox discovery | Enabled | Discover remote mailboxes |
| Header synchronization | Enabled | Download message headers proactively |
| Recent-message body sync | Enabled | Download recent messages |
| Recent-message period | 90 days | Default complete-message synchronization window |
| Older-message body sync | Lazy | Download when requested |
| Attachment handling | On demand for missing content | Avoid unnecessary downloads |
| Background sync interval | 5 minutes | Fallback polling interval |
| Full reconciliation interval | 24 hours | Periodic consistency check |
| Local metadata retention | Indefinite | Preserve known message metadata |
| Local message retention | Indefinite | Do not evict downloaded messages by default |
| Maximum simultaneous upstream connections | 3 | Limit upstream resource usage |
| Maximum buffered FETCH section | 64 MiB | Bound MIME-part and filtered-header extraction |
| Maximum concurrent FETCH commands | 8 | Bound local client FETCH concurrency |
| Offline operation | Enabled | Serve locally available content |
| Automatic reconnect | Enabled | Resume synchronization |
| Local search index | Enabled | Index available message content |

### Configuration discovery and path precedence

Commands that use application settings must resolve database and message-store
paths consistently: explicit `--database-path` and `--storage-path` override
TOML values. `--data DIR` supplies `DIR/imapcacheproxy.db` and `DIR/messages`
for paths not specified individually on the CLI, ahead of TOML. `--config-file` selects a file explicitly; otherwise use
`~/.config/imapcacheproxy/config.toml` when present. If the file does not specify
paths, use the `./data/imapcacheproxy.db` and `./data/messages` pair when the
legacy database exists, otherwise the equivalent pair under
`~/.cache/imapcacheproxy/`. Without a home directory, retain the `./data` defaults.
TOML path values may begin with `~/` to refer to the user’s home directory.
The TOML `data` directory supplies both paths unless a more specific TOML
path or CLI option overrides them.
An invalid or unreadable configuration file must not silently select a different
cache. TOML may set the local IMAP `user`; passwords are not read from TOML.

### 4.1 Default Synchronization Policy

The default policy must:

1. Discover all accessible mailboxes.
2. Synchronize message-list metadata for every discovered message, including
   UID, flags, internal date, size, envelope, and MIME structure.
3. Download raw RFC822 headers for messages from the most recent 365 days.
4. Download complete messages from the most recent 30 days.
5. Download older headers and message bodies on demand.
6. Download missing attachments on demand.
7. Continue synchronizing changes in the background.
8. Execute queued background body downloads and survive restarts.
9. Give interactive content fetching priority over background synchronization.
10. Preserve all downloaded messages unless the user configures a retention limit.

The header and body periods must be configurable globally, per account, and per
mailbox.

#### 4.1.1 Policy scope and precedence

The system must support a single policy model with three scopes:

1. **Global defaults.**
2. **Per-account overrides.**
3. **Per-mailbox overrides.**

Effective policy is resolved from global defaults, then account defaults, then
mailbox overrides. An unspecified field inherits from the next broader scope.

The policy fields must cover:

- `headers_recent_days`: raw-header window; `0` means all.
- `download_recent_days`: complete-body window; `0` means all.
- `download_on_demand`: whether a cache miss may fetch interactive content.
- `interactive_priority`: whether interactive content fetching outranks
  background synchronization.
- `interactive_max_wait_seconds`: maximum time a client FETCH may wait for
  on-demand content.
- `interactive_max_bytes`: maximum content size fetched interactively; `0`
  means unlimited.
- `interactive_reserve_connections`: connection capacity kept available for
  interactive work.

`connection_limit` and `interactive_reserve_connections` are account-level
connection settings.

Policy values must be validated before they are applied. Invalid values must
leave the previous policy in place and must be reported to the operator.

#### 4.1.2 Policy control surfaces

The operator must be able to inspect and change policy through:

1. The configuration file for global defaults.
2. The account record for account and mailbox overrides.
3. CLI commands for global, account, and mailbox scopes.
4. A GUI policy dashboard in both the native and web operator interfaces.

The account import/export format may carry account and mailbox overrides when
creating accounts. Once an account exists, the account record is the runtime
source; the configuration file does not override it. Global defaults remain in
the configuration file because they apply before any account exists.

The CLI and GUI must use the same policy service and validation as the running
server. They must not implement a second policy model. Policy changes must not
expose credentials, message content, or other secrets.

The CLI must select the policy scope with one positional grammar:

- `policy set -g OPTION VALUE` and `policy unset -g OPTION` edit global
  defaults in the configuration file that also holds `user`, `data`,
  `database-path`, and `storage-path`.
- `policy set ACCOUNT -a OPTION VALUE` and `policy unset ACCOUNT -a OPTION`
  edit the account scope; mailboxes inherit the account value unless they have
  a mailbox override.
- `policy set ACCOUNT MAILBOX OPTION VALUE` and
  `policy unset ACCOUNT MAILBOX OPTION` edit one mailbox override.

`policy set` changes one option at a time. `policy unset` removes one option
override; an empty mailbox override is removed. CLI option names use hyphens;
underscore spelling remains accepted for compatibility. `policy set -h` must
list every option with its scope and description. `policy show` must present
the effective policy as readable tables unless `--json` is requested, and it
must accept `ACCOUNT`, `ACCOUNT MAILBOX`, or `ACCOUNT MAILBOX OPTION` to narrow
the output. Global edits must preserve unrelated configuration keys and
comments and must be validated before the file is replaced. `secret-ttl` is a
global configuration setting, not a policy field, and `policy set` must reject
it; manage it through `config set` as described in §11.2.

The CLI must also inspect and edit non-secret global startup settings:

- `config show` prints the resolved settings as a readable table and accounts
  as a table; `config show OPTION` prints one value; `--json` keeps the
  machine-readable form.
- `config set OPTION VALUE` and `config unset OPTION` edit the global
  configuration file atomically. They must cover `local-addr`,
  `allow-external-listener`, `max-fetch-bytes`, `max-concurrent-fetches`,
  `polling-interval-seconds`, `full-reconciliation-interval-seconds`,
  `reload-interval-seconds`, `cached-only-serving`, `log-level`,
  `control-socket`, and `secret-ttl`.
- `config set -h` must list every editable option with its value type and
  description.
- Most startup settings apply after a server restart. `secret-ttl` reloads the
  running server immediately. `config set` must not manage credentials, tokens,
  message content, database paths, or storage paths.

#### 4.1.3 Future content-based policy

The policy engine must leave a clean extension point for content-based
decisions, without implementing speculative rules now.

Examples of future rules include:

- Sync the body of an individually addressed message before bulk or automated
  mail.
- Prioritize or skip messages from configured sender domains.
- Skip or deprioritize mailing-list, notification, update, and
  auto-submitted messages.
- Apply rules based on `List-Id`, `List-Unsubscribe`, `Precedence`,
  `Auto-Submitted`, subject, size, or attachment presence.

The extension point must be separate from the IMAP protocol handler and the
metadata database. Rules must receive message metadata and, when available,
cached headers, and return a sync decision. The absence of a rule must fall
back to the date-window policy.

**Decision references:** D091, D092, D093, D094, D095.

### 4.2 Storage Limits

Storage limits must be optional.

When a limit is configured, the system should use an eviction policy that prioritizes:

1. Preserving mailbox metadata.
2. Preserving message headers and envelope information.
3. Preserving recently accessed messages.
4. Preserving recently received messages.
5. Evicting eligible older message bodies first.

The default must not impose an arbitrary storage limit.

**Decision references:** D064.

### 4.3 Multiple Upstream Accounts

The system must support multiple upstream IMAP accounts concurrently.

Requirements:

1. Each account has a stable local name and an immutable account UUID. The local name is unique within the installation and may be changed without orphaning cached data.
2. Each account has independent host, port, username, authentication reference, TLS settings, connection limits, and synchronization policy overrides.
3. Account names must not contain the local mailbox hierarchy separator.
4. Local clients must be able to distinguish mailboxes belonging to different accounts. The initial proposed namespace is `<account>/<remote-mailbox>`. The local hierarchy delimiter is always `/`. Upstream delimiters such as `.` must be translated to `/`; literal `/` and `%` in upstream mailbox names must be encoded reversibly. `LIST` must also return synthetic non-selectable ancestor nodes, including the `<account>` root, with `\Noselect` and `\HasChildren` so clients that discover hierarchy with `%` can render the account folder and nested mailboxes. `LSUB` must use `* LSUB` untagged responses rather than `* LIST` responses, because clients that discover folders with `LSUB` ignore the wrong response name.
5. There is one local IMAP login. It authenticates a client session and grants access to every account that is active or cached-only serving.
6. Mailbox and message identity must remain scoped to the account.
7. Synchronization, status, and failures must be tracked per account.
8. A failure in one account must not stop other accounts or the local listener.
9. Account management must reject duplicate account names and incomplete account definitions.
10. Per-mailbox download and retention policy overrides are supported (G94).
11. The metadata database is the authoritative source of account definitions. A configuration file may import or export account metadata for declarative deployment, but it is not required at runtime.
12. The server must start with zero accounts and accept account additions through the management interface.

The account import/export format may represent accounts as an array of tables. The following example is illustrative; the exact schema, including credential-reference syntax, is defined in `IMPLEMENTATION_PLAN.md`.

```toml
[[accounts]]
name = "work"
host = "imap.work.example"
port = 993
username = "alice@work.example"
auth = "work-credentials"
tls = "implicit"

[[accounts]]
name = "personal"
host = "imap.personal.example"
port = 993
username = "alice@personal.example"
auth = "personal-credentials"
tls = "implicit"
```

**Decision references:** D007, D009, D010, D019, D024, D025.

### 4.4 Account Management and Lifecycle

Account management must be available through the operator interface and must
work against a running instance without a restart.

Requirements:

1. The metadata database is authoritative for account identity, lifecycle,
   authentication method, and non-secret authentication references.
2. The operator interface supports adding, listing, showing, disabling,
   enabling, removing, and purging accounts.
3. Adding an account may defer authentication. Authenticating immediately
   requires a running server because credentials are held in memory.
4. Removing an account retains its cache by default and marks it
   `cached_only`. Purging is an explicit, confirmed operation that deletes the
   account, its mailboxes, messages, content, and authentication material.
5. Disabling an account retains its data but denies client access and
   synchronization.
6. Account identity is an immutable UUID. The local account name is a mutable
   alias. Re-adding the same account must reattach existing cached data instead
   of creating a duplicate.
7. Existing account rows receive a UUID migration. Matching prefers the local
   name and then falls back to `(upstream_host, upstream_port, username)`.
8. Account import is idempotent and may be used for Docker, Kubernetes, or
   other declarative deployments. The import/export format is versioned TOML
   using the account metadata schema.
9. Account export includes metadata only. Passwords, tokens, private keys, and
   wrapped encryption keys are never exported.
10. Runtime account changes must be delivered to the running server through a
    local Unix-domain control socket. A restart must not be required for
    account add, disable, enable, remove, or purge.
11. The control socket defaults to
    `$XDG_RUNTIME_DIR/imapcacheproxy/control.sock`, falling back to the database
    directory. It uses mode `0600`, same-user peer checks, and a configurable
    override.
12. Account and mailbox policy overrides must be persisted with the account
    record, not only in a configuration file. Existing TOML overrides are
    imported once during migration.
13. A server with zero active accounts must start, expose its control socket,
    and report that no account is authenticated.

**Decision references:** D007, D008, D009, D010, D021, D022, D025.

### 4.5 Cached-Only Account Access

An account that is removed from active management may retain cached data. It
must not be served automatically.

Requirements:

1. Omission or removal from active management transitions the account to
   `cached_only`; it does not delete data.
2. Serving cached-only accounts is disabled by default.
3. Enabling cached-only serving requires a global permission and a per-account
   opt-in.
4. A cached-only account is read-only. LIST, LSUB, STATUS, SELECT, EXAMINE,
   SEARCH, and FETCH are allowed when serving is enabled. STORE, APPEND, COPY,
   MOVE, EXPUNGE, CREATE, DELETE, and RENAME are rejected.
5. A cached-only account must never contact upstream.
6. A cache miss must be reported as not cached or temporarily unavailable, never
   as a nonexistent mailbox or message.
7. Local access uses the single configured local IMAP login. Account records do
   not carry per-account local user lists.
8. Cached-only data remains subject to an explicit retention policy. It must not
   be exempt from storage limits by default.
9. Cached-only accounts and their storage usage must be visible in account,
   health, policy, and cache reports.
10. Purging a cached-only account must remove its data permanently.

**Decision references:** D029, D036, D037, D038, D043, D044, D060.

### 4.6 Operator GUI

The operator interface must provide graphical access to account management and
authentication in addition to the CLI.

Requirements:

1. `account gui` opens the account-management view and `auth gui` opens the
   authentication view. Both start a local web GUI by default.
2. `--native` on either command starts a native desktop GUI instead of the web
   GUI.
3. The web GUI binds to a loopback address only. It must reject non-loopback
   bind addresses.
4. The web GUI uses a random per-launch session token, an `HttpOnly`
   `SameSite=Strict` cookie, a required custom request header, a strict content
   security policy, and no external assets or network requests.
5. Secrets and passphrases must never appear in URLs, HTML, JavaScript,
   browser storage, process arguments, logs, diagnostics, or persistent GUI
   state. Web forms submit them only to the loopback listener; the backend
   passes them to operator commands through inherited file descriptors on Unix.
6. The GUI must use the existing account, authentication, and policy
   operations. It must not implement a second account, authentication, policy,
   or storage model.
7. The account GUI supports list, show, add, enable, disable, remove,
   cached-only serving, and confirmed purge.
8. The authentication GUI supports account authentication list, runtime
   authentication start, and credential revoke. Authentication start and revoke
   require a running server.
9. The policy GUI dashboard supports listing global, account, and mailbox
   policy; showing effective values and inheritance; editing the supported
   fields; resetting overrides; and validating before applying. It uses the same
   policy service and validation as the CLI and the running server.
10. OAuth device-code enrollment remains a CLI operation. The GUI may accept an
    existing OAuth refresh token or client certificate.
11. The native GUI provides the same account, authentication, and policy
    operations and uses the same backend. It does not expose secrets through
    process arguments or persistent state.
12. GUI errors must not disclose secret material. Destructive purge requires
    explicit confirmation.
13. Provide a build-time native GUI library configuration for package builds.
    A Linux build must resolve every native GUI library that the
    eframe/winit/glutin stack loads at runtime from the build-time library
    directories, and must not need a runtime library search path. The
    configuration must name the libraries it pins and fail the build when one
    is missing. Setting `IMAPCACHEPROXY_GUI_SYSTEM_LIBS=1` must select runtime
    loading instead, so a build without the GUI development packages remains
    possible. Other platforms, the web GUI, and authentication handling must be
    unaffected. Cover the native authentication prompt and operator GUI, retain
    supported graphical backends, and document any
    backend-specific limitation. Do not claim a backend is supported until
    verified in a representative environment.

**Decision references:** D065, D087, D088, D091, D096.

## 5. Online, Offline and Degraded Operation

The system must support three operating conditions.

### 5.1 Online

When upstream connectivity is available:

- Serve locally cached data.
- Retrieve missing content when necessary.
- Synchronize remote changes for each account.
- Update local metadata and message storage.
- Maintain consistency with the upstream mailbox.

A cache hit should not require an upstream round trip.

### 5.2 Offline

When upstream connectivity is unavailable:

- Continue accepting local IMAP client connections.
- Expose locally known account-scoped mailboxes.
- Return locally available message metadata.
- Serve complete cached messages.
- Support local searches over indexed content.
- Preserve local mailbox state.
- Avoid falsely reporting cached content as unavailable merely because the upstream server is unreachable.

For content that is not locally available, return an appropriate IMAP error or unavailable response. Never fabricate message content or report an uncached message as nonexistent.

Offline operations that modify mailbox state must be handled according to the synchronization and operation-queue requirements.

### 5.3 Degraded Connectivity

When upstream connectivity is slow or intermittent:

- Prefer local cached responses.
- Avoid blocking local clients unnecessarily on upstream operations.
- Apply configurable upstream timeouts.
- Retry failed synchronization operations per account.
- Avoid repeatedly downloading content already stored locally.
- Maintain per-account synchronization progress.
- Resume incomplete operations safely.

**Decision references:** D028, D060.

## 6. IMAP Protocol Requirements

The local endpoint must implement sufficient IMAP semantics to serve existing IMAP clients reliably.

It must support the relevant commands and response types, including:

- CAPABILITY
- LOGIN / AUTHENTICATE
- LIST / LSUB
- SELECT / EXAMINE
- STATUS
- SEARCH
- FETCH
- STORE
- COPY
- MOVE
- APPEND
- DELETE
- RENAME
- EXPUNGE
- UID variants of applicable commands
- IDLE
- CLOSE
- LOGOUT

The implementation must correctly handle:

- Tagged responses.
- Untagged responses.
- Continuation responses.
- Literal data.
- Literal-plus extensions where supported.
- Multiple commands in a session.
- Unsolicited mailbox updates.
- Message sequence numbers.
- UID mapping.
- Mailbox selection state.
- Client session state.

The implementation must not rely on line-based parsing alone because IMAP
literals can contain arbitrary message data, including CRLF sequences.

The server must accept synchronizing and non-synchronizing literals in command
arguments, including multiple literals in one command. A literal must be read
by its declared octet count, not by line boundaries, and must not be silently
truncated or interpreted as a quoted string. Invalid or oversized command
literals must produce a clear tagged error without terminating the session.

The proxy must correctly handle message bodies, partial FETCH requests, MIME sections, and binary-safe message content.

Sequence sets and UID ranges must be handled without expanding every value into
a bounded in-memory set. Open ranges such as `UID FETCH 1:*` must work for
mailboxes whose UIDs exceed 100,000. Message visibility must not depend on a
mailbox having unread messages. `SELECT` and `STATUS` must report a `UIDNEXT`
greater than the highest locally stored UID in the selected mailbox generation.

Mailbox names exposed to local clients must be account-scoped so that mailboxes from different upstream accounts cannot collide. The initial proposed namespace is `<account>/<remote-mailbox>`. The local server must route LIST, STATUS, SELECT, EXAMINE, SEARCH, FETCH, STORE, COPY, MOVE, and EXPUNGE operations to the account identified by the namespace.

Mailboxes created locally with `CREATE` are local-only. `APPEND`, `DELETE`, and
`RENAME` must operate on local-only mailboxes without contacting upstream or
queuing an invalid upstream operation. `COPY` and `MOVE` whose destination is
local-only must remain local. Operations that require an upstream mailbox
identity must be rejected when only a local identity exists.

The server must advertise `SPECIAL-USE` only when it returns the corresponding
LIST attributes. Sent, Drafts, Trash, and Junk mailboxes must be marked with the
standard special-use attributes so clients can reuse them instead of creating
duplicates. Upstream RFC 6154 special-use attributes take precedence. When the
upstream server omits them, the local server recognizes common localized folder
names, including Exchange names such as `Sent Items`, `Gesendete Elemente`,
`Éléments envoyés`, and `Elementos enviados`.

The implementation must advertise only capabilities that it actually supports.

The upstream server's capabilities must not be blindly exposed if the local endpoint cannot implement the corresponding semantics.

**Decision references:** D003, D028, D059, D071.

## 7. Message Synchronization and Consistency

The local mailbox must maintain a consistent representation of the upstream mailbox.

### 7.1 New Messages

When new messages are discovered:

- Assign and store their upstream UIDs.
- Download their metadata and headers.
- Schedule body synchronization according to policy.
- Update local mailbox state.

### 7.2 Changed Flags

Changes to flags must be synchronized in both directions where applicable.

The system must avoid losing changes made by remote clients.

### 7.3 Deleted Messages

Remote deletions must be detected and reflected locally.

Downloaded message data may be retained according to the configured retention policy, but must not be presented as an active message if it has been deleted remotely.

### 7.4 UIDVALIDITY Changes

A UIDVALIDITY change must be treated as a mailbox identity/reset event.

The system must not assume that old UIDs remain valid after such a change.

It must rebuild the affected mailbox's UID mapping safely.

### 7.5 Synchronization Recovery

Synchronization must be restartable.

After a process crash or system reboot, the engine must recover from persisted synchronization checkpoints and resume without corrupting local state.

Operations must be idempotent wherever possible.

Synchronization is isolated per mailbox. A failure while discovering,
selecting, or fetching one mailbox must be recorded for that mailbox and must
not prevent later mailboxes from synchronizing. When a mailbox operation loses
the upstream connection, the engine must reconnect, retry that mailbox once,
and then continue with later mailboxes on a fresh connection even if the retry
fails. The account-level result must report any mailbox failures. Account-wide
authentication or TLS failures may stop the pass; a network failure is
recoverable by reconnecting.

A synchronization job must have a bounded execution time. If an upstream
command stops making progress, the job must be abandoned, recorded as a
failure, and removed from the active set so queued jobs and later mailboxes can
run. A timed-out job must not leave the scheduler permanently busy. Individual
mailboxes also have a shorter time slice so a large INBOX cannot starve Sent
Items or other folders; the next pass starts with the least-recently attempted
mailbox. A mailbox timeout is reported as a mailbox failure while successful
mailboxes remain successful.

The local control interface must report whether the synchronization scheduler
is running, how many accounts are registered, and how many jobs are queued or
active. It must report whether each account has an available credential.

The operator must be able to request an immediate synchronization pass without
restarting the server. The request may target one account or all active
accounts. If the scheduler is not running or the selected account has no
credential, the request must fail with an actionable error.

**Decision references:** D015, D028, D072, D073, D074.

## 8. Client Operations and Offline Changes

The local interface should support mailbox operations and preserve their intended semantics.

Operations that modify remote mailbox state must be tracked so they can be synchronized upstream.

The implementation should support a persistent operation queue for:

- Flag changes.
- Message deletion.
- Message movement.
- Message copying.
- Other supported mailbox modifications.

Each queued operation must have a persistent state and retry strategy.

The system must handle conflicts between local pending changes and remote changes.

The initial implementation may prioritize reliable read-only offline access, but the architecture must not prevent later implementation of fully synchronized offline modifications.

**Decision references:** D001, D018.

## 9. SMTP and Outbox Support

Sending mail is part of the project scope.

The system provides an account-scoped persistent Outbox and SMTP submission.

The required behaviour is:

1. An email client submits a message by appending it to a local-only `Outbox`
   mailbox.
2. The message is stored persistently with complete content.
3. The message remains queued when SMTP connectivity is unavailable.
4. A background worker submits it when connectivity returns.
5. The system records submission status (`queued`, `retry`, `submitting`,
   `submitted`, or `failed`) and the last error.
6. Failed submissions retry with exponential backoff until a configured attempt
   limit is reached.
7. SMTP transport uses TLS by default. Plaintext requires explicit
   `allow_plaintext`.
8. Credentials are resolved through the existing credential provider and are
   never persisted or logged.

The Outbox is local-only and is skipped by upstream synchronization. Submitted
messages remain in the Outbox mailbox with status `submitted`; automatic filing
into a Sent mailbox is not required.

**Decision references:** D020, D034, D063, D105.

### 9.1 SMTP submission multiplexer listener

**Status:** Requirement recorded (D105). Not implemented; tracked by G159.

The project shall provide an optional SMTP submission listener that accepts
messages from submission clients and routes each message to a configured
outbound SMTP profile. It is a submission gateway, not an inbound mail delivery
agent: accepted messages are queued for outbound submission, not delivered to a
local mailbox.

**Activation and transport**

- The listener is configured by a global `[smtp_listener]` block and requires
  an explicit `enabled = true`. The block alone does not start the listener.
- The listen address and SMTP port must be explicit. The listener must bind to
  loopback only and must reject a non-loopback listen address.
- Plaintext and TLS are both permitted on the loopback listener. TLS uses a
  configured certificate and key. The listener selects exactly one mode:
  plaintext, STARTTLS, or implicit TLS. Multiple simultaneous modes require
  separate listener configurations.
- Clients must authenticate with SMTP AUTH before the listener accepts a
  sender. Authentication uses the same local credentials as the IMAP listener:
  `IMAPCACHEPROXY_LOCAL_USER` and `IMAPCACHEPROXY_LOCAL_PASSWORD`. Anonymous
  submission is rejected. `AUTH PLAIN` and `AUTH LOGIN` are required.

**Account routing**

Each account that can originate through the listener must have:

- an `[accounts.smtp]` outbound profile, and
- an identity email address, using the existing `from` field.

The account's SMTP username is `[accounts.smtp].username` when set; otherwise it
falls back to the account's IMAP username. The SMTP credential reference is
`[accounts.smtp].auth_reference` when set; otherwise it falls back to the
account's IMAP credential reference. Passwords are resolved through the existing
credential provider and are never persisted or logged.

**Address normalization and identity validation**

- Each `[accounts.smtp].from` must parse to exactly one mailbox. Display names
  are removed. Groups and multiple addresses are rejected at configuration
  load.
- Normalized account identities must be unique. A duplicate identity is a
  configuration error, not a runtime ambiguity.
- Inbound `From` must contain exactly one mailbox. A missing, malformed, group,
  or multi-address `From` is rejected.
- Matching uses the address without its display name, trimmed and ASCII
  lowercased. Local-part matching is therefore case-insensitive.
- `MAIL FROM` must be present and must normalize to the same mailbox as `From`.
  A mismatch is rejected for account routing.
- Plus-address, alias, domain-wildcard, and fuzzy matching are not supported in
  the first version.

For each accepted message:

1. Parse the message headers and extract the single `From` mailbox, removing
   any display name.
2. Normalize the address for comparison.
3. If exactly one account's SMTP identity email matches, durably queue the
   message in that account's Outbox and submit it through that account's SMTP
   profile. The envelope sender must match the same identity.
4. If no account matches and a global fallback SMTP profile
   (`[smtp_fallback]`) is configured, durably queue the message for submission
   through the global profile and emit a warning-level operator notification.
5. If no account matches and no global fallback is configured, reject the
   message with a permanent SMTP error.
6. If more than one account matches, reject the message as ambiguous.
7. Use the SMTP envelope recipients from `RCPT TO` for delivery. Preserve the
   message headers unchanged. Reject a message with no envelope recipient.
8. Return SMTP success only after the selected queue record and message content
   are durably stored.

The listener must not access the metadata database or message store directly.
It must use the M1-service typed API. The global fallback uses a dedicated
global Outbox owned by the M1-service; it must not reuse an arbitrary account's
Outbox.

**Global fallback**

The global fallback SMTP profile is optional and is configured separately from
per-account profiles. It has its own host, port, security mode, username,
credential reference, and envelope sender. It is used only when no account
identity matches and the operator has explicitly enabled fallback.

The global fallback preserves the message's `From` header but uses the fallback
profile's `from` address as the SMTP envelope sender. An authenticated local
user may send to any recipient through the fallback in the first version; no
recipient allowlist is required. Recipient-count and rate limits still apply.

Every fallback submission must produce an operator-visible warning
notification. The notification must identify that the global fallback was used
and the sender address; it must not include message content or credentials.

**Security requirements**

- Matching the `From` header is routing, not authentication. The listener must
  not operate as an open relay.
- The listener must authenticate every submission client with the local
  credentials before accepting `MAIL FROM`. The listener is loopback-only.
- For account routing, the SMTP envelope sender and the `From` header must
  identify the same mailbox. A mismatch is rejected.
- For global fallback, the listener preserves the `From` header and rewrites
  the envelope sender to the fallback profile's `from` address.
- Global fallback is available only to authenticated local users and may send
  to any recipient in the first version. The listener remains loopback-only.
- The listener must enforce a maximum message size, a maximum recipient count,
  and a submission rate limit.
- The listener must reject messages that would cause a submission loop back to
  itself.
- SMTP credentials, message content, and recipient lists must not be written to
  logs.

**Non-goals**

- Final delivery to a local mailbox.
- Inbound SMTP for receiving mail from the public internet.
- Spam, virus, DKIM, SPF, or DMARC filtering.
- Automatic filing into a Sent mailbox.
- Manual Outbox retry, cancellation, or deletion commands.

**Decision references:** D105.

## 10. Process and Module Architecture

The implementation should be modular.

Major responsibilities should be separated into modules or services.

Suggested logical modules:

- `imap`: IMAP protocol handling.
- `proxy`: client-facing connection management.
- `upstream`: upstream IMAP connections.
- `sync`: mailbox synchronization engine.
- `mailbox`: mailbox metadata and state.
- `message`: message metadata and content handling.
- `storage`: persistent message storage.
- `database`: persistent metadata database.
- `search`: local search and indexing.
- `config`: configuration loading and validation.
- `auth`: authentication and credential management.
- `operation`: persistent queue for pending mailbox operations.

These are logical boundaries, not mandatory Rust filenames or a requirement to create a separate process for every subsystem.

The implementation should avoid unnecessary process boundaries.

Where a subsystem benefits from independent lifecycle management, it may be implemented as a separate service behind a well-defined interface.

**Decision references:** D013, D014, D058.

### M1-service ownership boundary

The implementation must enforce a single mailbox-data ownership boundary:

- M1-service is the only component that may access the metadata database or message store.
- The front-facing IMAP server uses M1-service for mailbox queries and client mutations.
- The synchronization engine uses M1-service for remote-state application, content publication, checkpoint persistence, and operation-queue processing.
- The synchronization engine must not read or write mailbox tables or message files directly.
- Remote-state application and client mutation must be distinct operations. Applying upstream state must not enqueue an outbound operation.
- A client mutation and its outbound operation enqueue must be atomic.
- The client-facing IMAP port is for clients. If S1 is separated into another process, it uses a dedicated internal API or RPC, not the client IMAP port.
- The M1-service contract must be transport-neutral. It must use owned request and response types, not database entities or message-store handles.
- Contract operations must be versioned, idempotent for mutations, and usable through batch and streaming forms.
- Future transports must be adapters over the same contract: a custom IMAP synchronization extension, a dedicated internal RPC or Unix socket, and a durable event log or outbox.
- Every adapter must implement the G98 contract and must not access mailbox tables or message files.
- Every adapter requires an external synchronizer that owns upstream connections and scheduling. The external synchronizer is not part of M1-service.
- A custom synchronization extension must not be enabled on the public client listener by default.
- An event-log adapter must define per-mailbox ordering, at-least-once delivery, duplicate suppression, replay, and checkpoints.
- Adapters must not implement mailbox policy or bypass M1-service ownership.
- A reusable conformance suite must validate every adapter against the same semantics.
- The custom IMAP synchronization adapter must be disabled by default and bind
  only to a loopback address.
- It must advertise a versioned capability such as `X-IMAPCACHE-SYNC=1` and
  authenticate with a control-plane token that is independent of client
  passwords.
- It must accept owned, versioned request and response payloads, batch
  requests, and streaming content literals.
- Mutations must accept an idempotency key so retries do not repeat side
  effects.
- Adapter errors must use the shared taxonomy.
- The adapter must not open upstream connections or expose database or
  message-store handles.
- The dedicated internal RPC adapter must use a Unix-domain socket or an
  equivalent dedicated endpoint, never the client-facing IMAP port.
- It must create a Unix-domain socket with restrictive permissions and require
  a control-plane token that is independent of client passwords.
- It must negotiate a protocol version, carry owned request and response
  payloads, support batch calls and streaming content, and enforce frame-size
  limits and request timeouts.
- It must share the contract error taxonomy and idempotency semantics with the
  other adapters.
- The durable event log must assign a total order per mailbox and persist
  events and consumer checkpoints across restarts.
- Reads must not advance a checkpoint. Acknowledgement must advance it in
  order, tolerate duplicate acknowledgements, and reject out-of-order
  acknowledgements.
- Consumers must be able to reset a checkpoint and replay a mailbox log.
- Remote-state events must not enqueue client mutations.
- Event payloads must not duplicate message content that belongs in the
  message store.

## 11. Security Requirements

The system must:

- Support secure upstream IMAP connections using TLS.
- Verify upstream TLS certificates.
- Maintain independent credentials and TLS settings for each upstream account.
- Avoid logging passwords or authentication tokens.
- Protect locally stored credentials.
- Authorize local client access per account.
- Prevent one account's credentials or data from being exposed through another account's namespace.
- Restrict access to the local IMAP endpoint.
- Avoid exposing the proxy to external network interfaces by default.
- Protect local message storage through filesystem permissions.
- Avoid leaking message content in diagnostic logs.
- Handle authentication failures safely.

The local endpoint should bind to loopback by default.

The local IMAP transport is plaintext by default. Operators can enable implicit
TLS by configuring both a PEM certificate chain and private key; the listener
then completes TLS before sending the IMAP greeting and rejects plaintext
clients. Operators must not expose a plaintext listener to a network without a
trusted TLS terminator or SSH tunnel. SMTP must use TLS by default; plaintext
SMTP is allowed only with explicit configuration for isolated test networks. Outbox content and envelope metadata
are protected by filesystem and database permissions, not application-level
encryption.

**Decision references:** D011, D012, D021, D022, D023, D030, D031, D041, D047, D052, D053, D057.

## 11.1 Command-line interface structure

The executable must use a stable, noun-based command structure with nested
subcommands where the operation belongs to a resource. A flat flag-only
interface is not sufficient for the growing operator surface.

The required top-level groups are:

```text
imapcacheproxy
├── server
│   ├── run
│   ├── status
│   ├── health
│   └── check-config
├── config
│   ├── show
│   └── validate
├── account
│   ├── add
│   ├── list
│   ├── show
│   ├── disable
│   ├── enable
│   ├── remove
│   ├── purge
│   ├── import
│   ├── export
│   └── gui
├── auth
│   ├── list
│   ├── start
│   ├── unlock
│   ├── lock
│   ├── revoke
│   ├── import
│   └── gui
├── policy
│   ├── show
│   ├── get
│   ├── set
│   ├── unset
│   ├── reset
│   ├── validate
│   └── gui
├── sync
│   └── status
├── outbox
│   ├── list
│   └── show
├── cache
│   └── stats
└── internal
    ├── sync
    └── rpc
```

Further nested subcommands are required when a resource has more than one
operation. In particular:

- `account` manages the account lifecycle and import/export through G115 and
  G117.
- `auth` manages runtime upstream authentication through G119 and G124.
- `policy` manages global, account, and mailbox policy through `show`, `get`,
  `set`, `unset`, `reset`, `validate`, and `gui`. `show` reports effective
  values and inheritance; `get` reports one scope; `set` creates or updates an
  override; `unset` removes one override; `reset` removes all overrides for a
  scope; `validate` checks without writing; `gui` opens the policy dashboard.
- `config` gains `reload` through G110.
- `outbox` gains `retry` when retry control is implemented.
- `cache` gains `verify` when storage verification is exposed.
- `server` gains a TLS certificate check through G109 if it is useful to
  operators.

Command rules:

1. `server run` starts the service. A bare invocation remains a compatibility
   alias for `server run`. Upstream account flags are removed from the top-level
   and `server` commands; account definitions belong to `account` management.
   The `--accounts-file` option is removed in favor of `account import`.
2. `server status` reports whether a server is running by querying the local
   control socket. It reports account and synchronization state when connected.
   `server health` remains a one-shot database and configuration report that
   works when the server is stopped.
3. `--health` remains a compatibility alias for `server health`.
4. Every command and subcommand supports `--help` and prints a nonzero exit
   status for invalid commands or invalid argument combinations.
5. Read-only commands support machine-readable `--json` output where a stable
   schema is practical.
6. Commands must not print credentials, authentication tokens, or full message
   content.
7. Commands that modify configuration must validate first and write atomically.
8. Nested commands must be discoverable from the parent help output.
9. Command names and output schemas must be documented before they are
   advertised as available.
10. Account, authentication, and policy mutations against a running instance
    use the local control socket.
11. Secret values are never accepted in command-line arguments. Use a terminal
    prompt, standard input, or a secret file.

**Decision references:** D019, D055, D091, D096.

## 11.2 Runtime Upstream Authentication

The proxy must not persist secrets in its own storage.

**Password behavior target (G143, G152, G155, G158, D085, D089, D090, D098, D101, D104):**
Obtain upstream passwords from Secret Service or the existing prompt and use
them for a real login. The default `secret_memory_ttl_seconds = 0` keeps no
reusable in-memory password. A positive value may retain the submitted password
in the process credential map for that many seconds from submission, sealed
with a random process-local key, so a new connection does not have to unlock
Secret Service again. The setting is global-only and can be managed through
`config set secret-ttl SECONDS` and `config unset secret-ttl`; aliases
`secret_ttl`, `sttl`, and `ttl` are accepted. The running server reloads the
value immediately; reloading to zero removes currently retained finite-lifetime
entries. `secret-ttl` is a configuration setting, not a policy field, and
`policy set` must reject it. Expired entries must not be returned. After a
successful login
the operator must be asked whether to save the password in Secret Service; the
answer decides the keyring write. A rejected password is never saved, and an
account whose password is already saved is not asked again.

**Implementation status (2026-12-30):** Achieved. Password and auto-password
submissions through `auth start`/the GUI perform one real upstream login and
adopt the authenticated session. With zero retention they are not kept in the
runtime `CredentialStore`. With a positive retention period the verified
password is sealed in that store and reused until expiry; a periodic reaper
removes expired entries. Availability checks neither consume a one-use password
nor prompt. Scheduled sync, client-demanded sync, and lazy content fetches
reuse the session. The keyring write happens only after the login succeeds. The CLI asks
`Save this password in the system keyring ... [y/N]` after a verified login,
and both GUIs ask the same question in a dialog; approval sends the already
verified password once to `auth save-password`. `--save-password` saves without
asking and `--no-save-password` suppresses the offer. The CLI and both GUIs
report the save outcome separately from the login result (D089, D090), and
`auth revoke` invalidates copied sessions and requests keyring deletion. Status
reports credential availability, saved-password state, and warnings without
secret material. Requirement 5 and the
target paragraph above are met. A live desktop Secret Service instance was not
available in the validation environment.

Requirements:

1. Account records and configuration files contain only non-secret credential
   references and authentication mechanism metadata. They must not contain
   passwords, tokens, private keys, wrapped keys, or ciphertext.
2. Upstream secrets are supplied at runtime by an interactive terminal prompt,
   a protected secret file, an inherited file descriptor, a GUI form, or the
   documented environment fallback. Secrets must not appear in process
   arguments, logs, diagnostics, URLs, or persistent GUI state.
3. Secrets live only in the server process memory and are discarded when the
   process exits. There is no persistent encrypted credential store and no
   vault passphrase. By default a password is consumed by one login and is not
   retained afterwards. When the operator sets a positive
   `secret_memory_ttl_seconds`, a password is retained only in a sealed
   process-memory entry with a fixed expiry. A full process-memory compromise
   can recover the process key as well as the ciphertext, so this is not a
   boundary against that attacker.
4. `server run` must not prompt for upstream credentials on the terminal during
   startup. Once the control socket and local listener are ready, each active or
   pending account without a runtime credential, a saved Secret Service
   password, or an environment fallback follows
   its `auth_prompt` policy: `ask` may open the native GUI prompt when a
   graphical display is available, `notify` sends a desktop notification, and
   `silent` logs the `auth start` command. Startup always prints the command
   needed to supply authentication and continues serving cached data. A local
   IMAP client login must apply the same policy when an accessible account
   still has no runtime credential.
5. A running server accepts authentication through `auth start` and the GUI.
   Password and auto-password submissions must be verified immediately by a
   real upstream login. They activate the account and adopt the authenticated
   session. They enter the runtime credential store only when the configured
   retention period is positive; otherwise the password is removed after
   login. Other credential methods retain their established behavior.
   `auth revoke` invalidates the session, removes any runtime credential,
   including a retained password, and requests Secret Service deletion without
   deleting the account or cached data.
6. The operator interface supports listing authentication state, starting
   authentication for an account, and revoking runtime credentials. State
   reports never include secret material.
7. Authentication states include pending, authenticated, expired, and failed.
   Previously authenticated rows return to pending when a new server process
   starts, because runtime credentials do not survive a restart.
8. Supported authentication mechanisms are password, OAuth refresh token,
   client certificate with a protected private key, and Kerberos through the
   system credential cache. An `auto` method selects `EXTERNAL` for a supplied
   client certificate, `XOAUTH2` for OAuth when `AUTH=XOAUTH2` or
   `AUTH=OAUTHBEARER` is advertised, and `LOGIN` for a password only when
   `LOGINDISABLED` is absent. Explicit methods override `auto`.
9. Docker and Kubernetes deployments can supply upstream secrets through
   mounted secret files or environment variables. Environment-variable secret
   values remain a compatibility fallback.
10. Cached message content is stored in plaintext according to the storage
    design. Runtime authentication protects credential material only.
11. General user notifications are a separate subsystem from authentication.
    They use the freedesktop D-Bus notification service where available and
    fall back to structured logging. They must never carry credentials. A
    successful server start emits a general notification with the local
    listener address, independent of how the server was launched. Important
    lifetime events must also notify: newly discovered messages, synchronization
    failures, credential storage, upstream acceptance, authentication
    requirements, and authentication rejection or expiry. Repetitive failures
    may be deduplicated per account, but new-mail events must not be suppressed
    by the authentication cooldown.
12. Each account has a non-secret proactive prompt policy: `ask`, `notify`, or
    `silent`. The policy is stored with account metadata and is configurable
    through `account add --auth-prompt` and `account auth-prompt`.
13. Startup must not open a terminal credential prompt. After the server is
    ready, missing credentials, a local IMAP client login for an account without
    a credential, and rejected or expired authentication trigger the account's
    policy. `ask` opens the native prompt when a graphical display
    is available; `notify` sends a desktop notification; `silent` logs only. If
    a GUI cannot be opened, the notification or log must include the exact
    `auth start` command. The native prompt must move keyboard focus to the
    secret field, submit on Enter, keep validation errors visible, and close
    after a successful submission.
14. A failed authentication must emit at most one prompt or notification per
    account per cooldown window and must pause that account's synchronization
    schedule until a new credential is supplied. Authentication failures and
    startup checks use a ten-minute window; a client-login check uses a
    one-minute window so a deliberate user action can reopen a missed prompt.
15. `auth prompt <account>` must open the same native authentication surface
    and use the existing control socket and in-memory credential path.
16. Notifications and prompts must not expose secrets through arguments,
    environment variables, logs, diagnostics, or persistent state.
17. The local server advertises and implements RFC 2342 `NAMESPACE`. Each
    accessible account contributes a personal namespace prefix
    `<account>/` with delimiter `/`, so clients that use `NAMESPACE` can
    discover the account-scoped hierarchy directly.
18. The native authentication prompt is a borderless, non-resizable window of
    medium size, centered on the active monitor, and focused. It must place
    keyboard focus in the secret field, submit when Enter is pressed after a
    secret is entered, provide an explicit Close control, respond to Escape,
    and close automatically after a successful authentication. A failed
    submission must keep the window open and show the error.
19. The native one-shot authentication prompt targets exactly one account. It
    must not offer an account selector or a method selector, must retain the
    account name passed by the server, must show the account's configured
    method, and must focus the secret field when the method requires a secret.
    The multi-account authentication page remains available only in the
    operator GUI.

**Decision references:** D023, D032, D039, D040, D045, D046, D057, D066, D067,
D068, D070, D071, D075, D076, D078, D079.

## 12. Reliability and Performance

The system must:

- Retry one time with a fresh connection when an upstream command fails with a
  transient network error such as `Broken pipe`, `Connection reset`, or
  `Connection lost`; authentication, TLS, protocol, and configuration errors
  are not retried.

- Survive process restarts.
- Preserve downloaded messages across restarts.
- Avoid corrupting local storage after interrupted downloads.
- Handle simultaneous client connections.
- Handle upstream disconnections without terminating local service.
- Isolate upstream failures per account so one account cannot stop other accounts or the local listener.
- Avoid duplicate message downloads.
- Avoid unbounded memory usage.
- Support large messages and attachments.
- Stream full-message, header, and body sections where practical.
- Bound MIME-part and filtered-header extraction with an explicit size limit.
- Bound concurrent FETCH commands with an explicit concurrency limit.
- Keep local cache-hit responses independent of upstream latency.
- Support graceful shutdown and recovery.

**Decision references:** D013, D014, D017, D026.

## 13. Observability and Diagnostics

The application should provide useful diagnostic information.

At minimum, expose:

- Per-account upstream connection status.
- Per-account last successful synchronization time.
- Per-account last synchronization error.
- Per-account discovered mailbox, known message, cached message, metadata-only, and pending-operation counts.
- Per-mailbox synchronization status, UIDVALIDITY, UIDNEXT, known and cached
  message counts, and last synchronization error.
- Local storage usage.
- Synchronization progress per account.
- A notification-delivery check that reports whether the current session bus
  accepts a desktop notification.

Logs should distinguish between protocol errors, storage errors, synchronization errors, and upstream connectivity errors.

## 14. Implementation Priorities

Development should proceed incrementally.

### Phase 1 — Persistent Local Mailbox Foundation

- Establish configuration handling for multiple accounts.
- Establish persistent database and message storage.
- Define mailbox and message models for multiple accounts.
- Define the account-scoped local mailbox namespace.
- Implement local mailbox state.
- Define clear boundaries between protocol, storage, and synchronization.

### Phase 2 — Upstream Discovery and Metadata Synchronization

- Connect to and authenticate each configured upstream account independently.
- Discover mailboxes for each account.
- Synchronize mailbox metadata.
- Synchronize UIDs, flags, and headers.
- Persist synchronization state.

### Phase 3 — Message Body Caching

- Download recent messages.
- Implement lazy body retrieval.
- Store complete messages persistently.
- Support MIME section retrieval.
- Avoid duplicate downloads.

### Phase 4 — Local IMAP Interface

- Serve account-scoped local mailbox listings.
- Implement SELECT and EXAMINE.
- Implement SEARCH and FETCH.
- Implement UID semantics.
- Serve cached content.
- Retrieve missing content when online.

### Phase 5 — Background Synchronization

- Implement periodic synchronization per account.
- Isolate per-account failures.
- Implement IDLE where supported.
- Detect remote changes.
- Implement reconnect and recovery.
- Support degraded connectivity.

### Phase 6 — Offline Read Operations

- Support offline mailbox browsing.
- Serve cached headers and bodies.
- Provide local search.
- Handle unavailable content correctly.

### Phase 7 — Offline Modification Queue

- Persist local mailbox modifications.
- Synchronize pending operations.
- Handle remote conflicts.
- Recover safely after restarts.

### Phase 8 — SMTP and Outbox

- Implement local message submission.
- Persist outgoing messages.
- Retry submissions when connectivity returns.
- Track sending status.

## 15. Design Principles and Non-Goals

### Design Principles

1. Persistent storage is the foundation; in-memory caching alone is insufficient.
2. Synchronization must be independent of client request handling.
3. The local mailbox is the source of responses for locally available content.
4. The upstream server remains the authoritative source for remote mailbox state.
5. UID-based operations must be preferred over sequence-number-based assumptions.
6. Offline behaviour must be an architectural property, not an afterthought.
7. Cache policy must be configurable.
8. Sensible defaults must make the system useful without extensive configuration.
9. The implementation must remain independent of any particular email client.
10. SMTP and Outbox support must not compromise the mailbox or storage boundaries.

### Non-Goals for the Initial Implementation

- Implementing a complete replacement for every IMAP server feature.
- Implementing every possible IMAP extension.
- Providing a webmail interface.
- Requiring a particular desktop mail client.
- Implementing distributed mailbox synchronization across multiple proxy instances.
- Multiple upstream IMAP accounts are in scope; only distributed synchronization across multiple proxy instances is excluded.

## 16. Acceptance Criteria

The initial usable implementation should satisfy the following:

1. A user can configure one or more upstream IMAP accounts independently.
2. An existing IMAP client can connect to the local endpoint.
3. Mailbox names and message metadata are available locally.
4. Recent messages are downloaded automatically.
5. Downloaded messages remain available after restarting the application.
6. A client can retrieve a fully cached message without contacting upstream.
7. A client can browse cached mail while upstream is unavailable.
8. Missing message content can be retrieved when upstream becomes available.
9. Synchronization resumes after connectivity returns.
10. Message UIDs and mailbox identity remain consistent.
11. The application can distinguish cached, partially cached, and uncached messages.
12. Configuration controls the synchronization and caching policy.
13. Local storage does not silently discard downloaded messages under default settings.
14. Two or more upstream accounts can be synchronized concurrently without mailbox or message identity collisions.
15. A failure in one account does not stop other accounts or the local listener.
16. Local clients can distinguish mailboxes belonging to different accounts.
17. Per-account synchronization status and errors are observable.

---

**Final architectural direction:** Build a local, persistent, synchronized IMAP mailbox with a client-facing IMAP interface and an independent upstream synchronization engine. Do not build the project around temporary interception and caching of individual upstream IMAP command responses.



