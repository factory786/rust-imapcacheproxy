# imapcacheproxy

A persistent, synchronization-based local IMAP mailbox cache written in Rust.

Existing IMAP clients connect to a local IMAP endpoint. The proxy keeps a
persistent local representation of one or more upstream IMAP accounts and their
mailboxes so that previously synchronized mail remains available, including
while the upstream server is unreachable.

This is **not** a transparent TCP proxy that intercepts and caches individual
IMAP command responses. See [`REQUIREMENTS.md`](REQUIREMENTS.md) and
[`DESIGN.md`](DESIGN.md) for the authoritative architecture.

## Project status

The repository now provides configuration, project-owned domain models,
persistent metadata and message storage, upstream synchronization and caching,
and a front-facing IMAP server. M1-service owns mailbox data and exposes the
typed internal API used by the front-facing server and S1. A local client can
authenticate, list and select account-scoped mailboxes, search local metadata,
fetch cached headers and message content, use UID operations, request IDLE
notifications, and retrieve selected header fields. Local flag changes, copy,
move, and expunge are applied immediately and queued for upstream replay. A
runtime scheduler drives periodic upstream synchronization when credentials
are available; without credentials the listener runs in cache-only mode.
Mailbox synchronization is isolated per mailbox: a failure in one folder is
recorded and the pass continues with later mailboxes. Mailboxes are attempted by
least-recent attempt, INBOX runs after other folders in the same bucket, and each
mailbox gets a 60-second time slice so a large INBOX cannot starve Sent Items.
A folder a client just opened (`SELECT`/`EXAMINE`/`STATUS`) jumps that queue:
it syncs in parallel when a connection slot is free, or preempts the running
folder at the next safe boundary otherwise. If the parallel worker finds no
free slot, the demand stays pending so the running pass can preempt for it.
`SELECT`/`EXAMINE` of a never-synchronized, locally empty mailbox waits up to
ten seconds for that synchronization; if it still fails, the command returns
an explicit unavailable error instead of a misleading `0 EXISTS`. A mailbox
that completed an empty synchronization still reports zero messages. A demanded mailbox uses a ten-minute slice and fetches newest messages first;
background rotation keeps the 60-second slice. SQLite uses a 60-second busy
timeout so concurrent demand and pass writes do not abort the account.
Authentication, TLS, and network failures still stop the account pass.
`CREATE` creates a local-only mailbox for client compatibility. Local-only
mailboxes are visible to clients but are not synchronized upstream. `APPEND`,
`DELETE`, and `RENAME` operate on local-only mailboxes, and `COPY` or `MOVE`
into a local-only mailbox stays local. `LIST` exposes a non-selectable
`<account>` hierarchy root followed by account-scoped mailboxes such as
`<account>/INBOX`, so clients can discover each account as a folder tree.
`NAMESPACE` reports each account's `<account>/` personal prefix, and `LSUB`
uses `* LSUB` responses so clients that discover folders through subscriptions
see the same account tree. The local hierarchy delimiter is always `/`; upstream delimiters such as `.`
are translated to local `/`, and literal `/` or `%` in upstream names is
percent-encoded as `%2F` or `%25` when needed. Translated names are canonical:
a remote `dir1.subdir2` with delimiter `.` and the local path
`dir1/subdir2` denote the same client-visible mailbox, so only one mailbox may
occupy that local path. During upstream discovery, a mailbox whose canonical
local path is already claimed is skipped and reported as a conflict; the
existing mailbox and cached content are preserved. Missing intermediate
hierarchy nodes are synthesized as `\Noselect \HasChildren` entries.
`SPECIAL-USE` marks Sent, Drafts, Trash, and Junk mailboxes in LIST responses,
preferring upstream RFC 6154 attributes and falling back to common localized
folder names such as Exchange's `Sent Items` or `Gesendete Elemente`. Header sections are served
from cached metadata, and are synthesized from the stored envelope when raw
headers are unavailable. APPEND to an upstream mailbox and deletion or renaming
of an upstream mailbox remain unsupported and must be performed upstream.

The M1-service contract is transport-neutral. The current implementation is an
in-process typed Rust API plus a dedicated internal IMAP synchronization
listener (G99), a dedicated Unix-domain RPC adapter (G100), and a durable
per-mailbox event log (G101). Each adapter is built on the G98 contract and
requires an external synchronizer that owns upstream connections and
scheduling.

| Capability | Status |
|---|---|
| Central configuration with validation | ✅ Implemented (CLI flags, TOML global settings, database-authoritative accounts, account and mailbox policy validation, defaults) |
| Account / mailbox / message models | ✅ Implemented (account auth/TLS/status, MIME structure, identity rules, persistence, repositories) |
| Content availability model | ✅ Implemented (states, predicates, complete-content persistence, and content-status transitions) |
| Protocol-independent mailbox backend interface | ✅ Implemented (listing, status, selection, search, fetch, flag changes, copy, move, expunge, and content publication) |
| Filesystem message storage | ✅ Implemented (atomic write/read/remove, content status, header/body/MIME sections, byte ranges, startup recovery, IMAP literal serving) |
| Storage usage reporting | ✅ Implemented (totals, availability counts, orphan counts, growth snapshot) |
| Retention and eviction | ✅ Implemented (global, account, and per-mailbox age retention; global storage limit; metadata preserved) |
| Multiple upstream accounts | ✅ Implemented (database-authoritative accounts, immutable UUID identity, lifecycle and cached-only retention, runtime control socket, versioned TOML import/export, single local IMAP account, failure-isolated synchronization) |
| Upstream and synchronization interfaces | ✅ Implemented (connection, authentication, capabilities, discovery, metadata/content fetch, retry, checkpoints, scheduler primitives) |
| IMAP protocol foundation | ✅ Implemented (project-owned session layer; tagged/untagged responses, response literals, incoming command literals including multiple literals, UID operations, partial FETCH, IDLE) |
| Large-message handling | ✅ Implemented (full, header, and body FETCH sections stream in chunks; buffered MIME and filtered headers are bounded; concurrent FETCH commands are limited) |
| Metadata database | ✅ Implemented (SQLite via SeaORM 2.0.4, core schema, migrations, startup health check) |
| M1-service ownership boundary | ✅ Implemented (`MailboxService` owns the metadata database and message store; front-facing server and S1 use the typed service) |
| Internal synchronization adapters | ✅ Implemented (loopback-only, token-authenticated `X-IMAPCACHE-SYNC` listener and Unix-domain RPC socket with versioning, batch requests, streaming content, idempotency keys, timeouts, and shared contract execution) |
| Durable event log | ✅ Implemented (per-mailbox ordered events, at-least-once reads, in-order acknowledgement, duplicate suppression, checkpoints, and replay) |
| Front-facing IMAP server | 🟡 Partial (LOGIN, LIST, SELECT, EXAMINE, STATUS, SEARCH, FETCH, HEADER.FIELDS, UID FETCH/SEARCH, STORE, COPY, MOVE, EXPUNGE, IDLE, CREATE/DELETE/RENAME with queued upstream replay, APPEND with queued upstream replay, SPECIAL-USE, lazy body retrieval; verified with Mutt, Alpine, and Gnus; optional local TLS) |
| Upstream connectivity and synchronization | ✅ Implemented (connection, authentication, discovery, sync, checkpoints, retries, body caching, runtime scheduler, persisted status transitions, and per-account connection limits) |
| Search and indexing | ✅ Implemented (SQLite FTS5 trigram index for metadata and cached body text; IMAP SEARCH reports incomplete local results) |
| Per-mailbox download and retention policies | ✅ Implemented (account defaults, mailbox overrides, inheritance, validation, health reporting) |
| Offline modification queue | ✅ Implemented for STORE, COPY, MOVE, EXPUNGE, APPEND, DELETE, and RENAME (persistent queue, replay, retry, permanent failures, conflict handling, UID reconciliation for appended messages, and rename rollback) |
| Operational health and shutdown | ✅ Implemented (per-account health report, storage usage, graceful Ctrl-C shutdown, startup recovery) |
| Backup and restore | ✅ Documented (database, message storage, optional metadata-only account export, and post-restore health check) |
| Security controls | ✅ Implemented (verified upstream TLS, runtime-only upstream credentials supplied by prompt/file/descriptor/environment and never persisted, password/OAuth/client-certificate/Kerberos authentication, CAPABILITY-based `auto` selection, private storage/database permissions, loopback-only default listener, authenticated local access, `0600` same-user control socket, safe logging) |
| Operator GUI | ✅ Implemented (loopback web GUI and native desktop GUI for account and authentication management, token-protected web API, inherited-FD secret transport on Unix) |

Milestone 1 evaluated the named Rust IMAP server candidates and found none that
can be embedded with a custom mailbox backend under a compatible license. The
project therefore implements a project-owned front-facing session layer.
`imap-codec` remains a development dependency for protocol smoke tests. See
[`IMPLEMENTATION_PLAN.md`](IMPLEMENTATION_PLAN.md) §3.5 and `DECISIONS.md` D003, D051.

Milestone 2 defined the project-owned core models and interfaces: account
authentication/TLS/status, message MIME structure, the full mailbox backend
operation surface, storage section and content-status access, and read-only
upstream and synchronization boundaries. All are unit-tested; persistence and
implementations remain future milestones.

Multi-account support is database-authoritative. Account identity is an
immutable UUID, the local name is a mutable alias, and re-adding an account
reattaches its cached data. The `account` command group manages lifecycle
without restart through the local control socket. Removed accounts retain data
as `cached_only`; `account purge` is the only destructive operation.

The goal register in [`GOALS.md`](GOALS.md) is the single source of truth for
detailed status and implementation evidence.

## Documentation

| Document | Responsibility |
|---|---|
| [`AGENTS.md`](AGENTS.md) | Engineering principles, architectural constraints, security, and agent responsibilities |
| [`WORKFLOW.md`](WORKFLOW.md) | Development modes (Interactive and Bulk Goal Stack), workflow, and Git procedures |
| [`REQUIREMENTS.md`](REQUIREMENTS.md) | Required behavior |
| [`DESIGN.md`](DESIGN.md) | System architecture and component interactions |
| [`IMPLEMENTATION_PLAN.md`](IMPLEMENTATION_PLAN.md) | Implementation strategy, technology decisions, and milestones |
| [`GOALS.md`](GOALS.md) | Goal register, progress, and implementation evidence |
| [`DECISIONS.md`](DECISIONS.md) | Decision register: decided, partial, undecided, blocked, and ruled-out decisions |
| [`CHANGELOG.md`](CHANGELOG.md) | Release history in Keep a Changelog format |

## Decisions

Material architecture, security, data, interface, and delivery decisions are
tracked in [`DECISIONS.md`](DECISIONS.md) with stable `D<n>` IDs. The register
records decided, partially decided, undecided, blocked, and ruled-out options.
Its §11 cross-reference maps each project document section to the decisions that
constrain it.

Milestones 10–25 are complete. G122 (capability-based auto authentication) and
G123 (operator web and native GUI) are achieved. G124 removed local multi-user
support and encrypted credential storage; upstream credentials now behave like a
runtime authentication and live only in server memory. G121 (vault-unlock
throttling and audit) was retired because the vault was removed. The final
required milestones were governed by these decisions:

| Milestone | Goal | Decision IDs |
|---|---|---|
| 23 — Cached-only account access | G117 | D036, D037, D038, D043, D044 |
| 24 — Credential vault (removed by G124) | G118 | D030, D031, D041, D047 |
| 24 — Dynamic authentication | G119 | D032, D039, D040, D045, D046 |
| 25 — Multi-user vault (removed by G124) | G120 | D042 |
| 26 — Post-release hardening and operator GUI | G122, G123 ✅ | D039, D065 |

Ruled-out options (D050, D051, D052, D053, D054, D056, D057) include the
transparent proxy, embedding an existing IMAP server, plaintext credential
storage, TLS downgrade, CAPABILITY-only TLS selection, secrets in command-line
arguments, and custom cryptography.

## Building

The project uses stable Rust (edition 2021). The server, CLI, and web GUI build
without system libraries. A Linux build also pins the native GUI's X11, Wayland,
keyboard, and GL libraries at build time by default (see
[Packaging the native GUI](#packaging-the-native-gui)), so it needs
`pkg-config` and the development packages of those libraries:

- `pkg-config`
- X11: `libx11-dev`, `libxcursor-dev`, `libxi-dev`, `libxcb1-dev`
- keyboard: `libxkbcommon-dev` (built with X11 support)
- graphics: `libgl-dev` and `libegl-dev` (Mesa)
- Wayland: `libwayland-dev`

```sh
cargo build
```

Set `IMAPCACHEPROXY_GUI_SYSTEM_LIBS=1` to build without those packages, for
example when cross-compiling: the GUI libraries are then resolved with `dlopen`
at runtime, as before, and the native window needs them in the system library
path.

Run the validation checks required by `WORKFLOW.md`:

```sh
cargo fmt --check
cargo check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

### Packaging the native GUI

`account gui --native` and `auth gui --native` need X11 or Wayland plus GL/EGL.
The windowing stack loads them with `dlopen`, which searches the calling
executable's runtime path and the system library cache — not the linker's input
paths. A package store appears in neither, so a Linux build links the libraries
and embeds the build-time directories:

| Backend | pkg-config modules |
|---|---|
| X11 | `x11`, `xcursor`, `xi`, `xcb`, `x11-xcb`, `xkbcommon-x11` |
| Wayland | `wayland-client`, `wayland-egl`, `wayland-cursor` |
| Shared | `xkbcommon`, `egl`, `gl` |

`build.rs` resolves those modules, links them with `--no-as-needed`, and emits
their directories as `RUNPATH`. The resulting binary maps the pinned libraries
at startup, so the stack's `dlopen` calls resolve to those exact objects and no
`LD_LIBRARY_PATH` is needed. A missing module fails the build instead of failing
when the first window opens. Non-Linux targets never pin.

For Guix, add `pkg-config` and the library packages as inputs; no build phase is
needed because pinning is the default. This outline was confirmed with a real
package build; adapt the package names to your definition:

```scheme
(native-inputs (list pkg-config))
(inputs (list libx11 libxcursor libxi libxcb libxkbcommon mesa wayland))
```

Both backends stay compiled in, so both library sets are linked. A Wayland-only
or X11-only session still works; the unused backend's libraries are mapped but
never opened.

## Usage

The binary validates configuration, opens the SQLite metadata database, applies
migrations, prepares message storage, and starts the local IMAP listener. There
is one local IMAP account. Set its name with `user` in TOML or override it with
`IMAPCACHEPROXY_LOCAL_USER`. Supply its password with
`IMAPCACHEPROXY_LOCAL_PASSWORD`.

Upstream credentials are not stored in the database. Add an account, start the
server, and supply its upstream password while the server runs:

```sh
export IMAPCACHEPROXY_LOCAL_PASSWORD='change-me'
export IMAPCACHEPROXY_LOCAL_USER='alice'

cargo run -- account add work \
  --host imap.example.com \
  --username alice@example.com \
  --auth later
cargo run -- server run
```

`server run` does not prompt for upstream credentials. For every active or
pending account without a runtime credential, saved system-keyring password, or environment fallback, it prints
the command needed to authenticate. Supply credentials from another terminal:

```sh
cargo run -- server run
# The server prints, for example:
# imapcacheproxy: authentication required for:
#   work: imapcacheproxy auth start work --secret-prompt
cargo run -- auth start work --secret-prompt
cargo run -- auth start work --secret-file ./upstream.pass
cargo run -- auth list
cargo run -- auth save-password work --secret-prompt
cargo run -- auth revoke work
```

Secrets passed with `--secret-file` must come from a file that is not
group/world writable. `--secret-fd` supplies a secret through an inherited file
descriptor. The environment variable
`IMAPCACHEPROXY_PASSWORD_<NORMALIZED_REFERENCE>` remains a non-interactive
fallback.

G143 is achieved. Password submissions through `auth start` or the GUI perform
one real upstream login and adopt that authenticated session into the shared
pool. By default the password is not retained in the runtime `CredentialStore`.
Set `secret_memory_ttl_seconds` to a positive value to keep the verified
password in encrypted process memory for that many seconds from submission, so
a later new connection can avoid another Secret Service unlock. `0` preserves
the one-use behavior. Set it through the global configuration CLI:

```sh
imapcacheproxy config set secret-ttl 3600 --yes
imapcacheproxy config unset secret-ttl --yes
```

`secret-ttl`, `secret_ttl`, `sttl`, `ttl`, and
`secret_memory_ttl_seconds` are accepted names. The running server reloads the
value immediately. Setting it to zero also removes any password currently
retained under a finite TTL. The TTL is fixed, not sliding. Scheduled sync, client-demanded sync, and lazy
content fetches reuse the session. New
connections consult the system Secret Service through
`PromptCredentialProvider`. Secret Service is written only after successful
login: `auth start` asks `Save this password in the system keyring for account
<name>? [y/N]` on a terminal and both GUIs ask in a dialog, while
`--save-password` saves without asking and `--no-save-password` suppresses the
offer. `auth save-password <account>` stores a verified password later without
another login. `auth revoke` invalidates the pooled session, removes any
runtime credential, and requests Secret Service deletion. Cached mail remains
readable without upstream access.

#### Credential memory sealing

The encrypted memory cache uses AES-256-GCM with a random key generated at
process start. The key is not written to disk. This protects against incidental
disclosure of the credential map, but it is not a boundary against an attacker
who can read the whole process memory, because the key is there too.

The construction is implemented in `src/auth/secret_memory.rs`:

| Property | Value |
|---|---|
| Algorithm | AES-256-GCM through `ring::aead::LessSafeKey` |
| Key | 256 random bits from `rand::rngs::OsRng`, one key per process |
| Nonce | 96 random bits from `OsRng`, generated separately for every sealed value |
| Additional authenticated data | Empty |
| Ciphertext storage | Ciphertext plus GCM tag in `Zeroizing<Vec<u8>>` |
| Key storage | `Zeroizing<[u8; 32]>` |
| Persistence | None; the key and sealed entries exist only in process memory |
| Lifetime | Until the entry expires, is replaced, is revoked, or the process exits |

The key is not exposed through the public API. A different process cannot open
a sealed value because it has a different random key. Expiry removes an entry
from the credential map, and the periodic reaper also removes expired entries.
The TTL is measured from submission and is not extended by later use.

### Dynamic authentication attention

Startup never prompts on the terminal. After the control socket and local IMAP
listener are ready, missing credentials and later upstream authentication
rejections trigger the account's prompt policy. A successful local IMAP client
login for an account that still has no runtime credential applies the same
policy, so a mail client can open the authentication window when it starts
using an account. Supplying a password verifies it with an immediate upstream
login and adopts the authenticated session without retaining the password. The
server prints the `auth start` command and keeps serving
cached data. A successful start also sends a best-effort desktop notification
with the local listener address. Local message listing uses UID ranges, so
`UID FETCH 1:*` works for mailboxes with large UIDs, including Sent and archive
folders:

```sh
cargo run -- account add work \
  --host imap.example.com \
  --username alice@example.com \
  --auth later \
  --auth-prompt ask

# Change the policy later.
cargo run -- account auth-prompt work --mode ask
cargo run -- account auth-prompt work --mode notify
cargo run -- account auth-prompt work --mode silent
```

The policies are:

| Policy | Behavior |
|---|---|
| `ask` (default) | Open the native authentication window when `DISPLAY` or `WAYLAND_DISPLAY` is available; otherwise send a desktop notification. The prompt is single-account: it shows the requested account and method as read-only labels, renders only the fields that method needs, and has no account or method selector. It is borderless, centered, compact, retries focus until the secret field is active, submits with Enter, closes after success, and also closes with its Close button or Escape. The multi-account authentication page is available only in the operator GUI. |
| `notify` | Never open the window; send a desktop notification. |
| `silent` | Log the required `auth start` command only. |

Desktop notifications use the freedesktop D-Bus notification service through
`notify-rust`. They are best effort: if no session bus or notification daemon is
available, the server logs the same message and the exact command. Notifications
never contain credentials. Check delivery from the same environment as the
server with:

```sh
cargo run -- server notify-test
```

During normal operation, notifications report newly discovered messages and
synchronization failures; repeated failure notices are deduplicated per
account, while new-mail notices are not.

`sync status` also prints each mailbox's synchronization status, UID state,
known and cached message counts, and last error. It reports whether the server
has an upstream credential and whether the synchronization scheduler is running.
Use `sync status --json` for machine-readable output when a client shows an
empty folder. If a pass is idle, queue one immediately with `sync run` or
`sync run --account NAME`. If one mailbox loses the upstream connection, the
proxy reconnects, retries that mailbox once, and then continues with later
mailboxes on a fresh connection.

The server emits at most one authentication-failure or startup prompt per
account during a ten-minute window. A client-login retry prompts at most once
per minute. An authentication failure also pauses that account's
synchronization schedule until a credential is supplied with `auth start` or
the GUI. A synchronization job is abandoned after ten minutes
without completion so it cannot block later mailboxes. A transient upstream
close such as `Broken pipe` is retried once with a fresh connection;
authentication and TLS failures are not retried. A manual
native prompt can be opened at any time:

```sh
cargo run -- auth prompt work
```

The one-shot prompt is a native eframe window and requires a graphical session.
A Linux build pins its X11, Wayland, keyboard, and GL libraries at build time,
so no runtime library search path is needed; see
[Packaging the native GUI](#packaging-the-native-gui). A Guix package build was
confirmed; a Wayland desktop session was not independently verified.

To let the proxy choose the upstream mechanism from `CAPABILITY`, use
`--method auto`:

```sh
cargo run -- auth start work --method auto --secret-prompt
```

Auto selects mutual-TLS `EXTERNAL` for a supplied client certificate, `XOAUTH2`
for an OAuth refresh token when the server advertises `AUTH=XOAUTH2` or
`AUTH=OAUTHBEARER`, and `LOGIN` for a password when `LOGINDISABLED` is absent.
Explicit `--method password`, `oauth`, `client-certificate`, or `kerberos`
overrides auto. Auto never downgrades TLS.

OAuth device-code enrollment is available through
`auth start --method oauth --oauth-device-endpoint ...`. Existing refresh tokens
can also be supplied directly. Client-certificate private keys are read from a
protected PEM file and kept in memory only.

### Secret Service password persistence

Saved Secret Service passwords are read on demand for new connections through
`PromptCredentialProvider::with_vault`. After a verified login, `auth start
ACCOUNT --secret-prompt` asks whether to save the password, and the native and
web GUIs ask the same question in a dialog; `--save-password` saves without
asking, `--no-save-password` suppresses the offer, and `auth save-password
ACCOUNT --secret-prompt` stores a verified password without another login.
`auth revoke` requests keyring deletion. Save or deletion failures are reported
as warnings without exposing the password. A locked, unavailable, or missing
keyring leaves cached-mail access intact; the next new upstream connection may
require authentication again unless a retained password is still within its
TTL. No live desktop Secret Service verification has
been performed; loopback provider and consent/failure tests supplement it.

### Operator GUI

The `account` and `auth` command groups provide a loopback web GUI and a native
desktop GUI. Both use the existing CLI operations and do not create a second
account or authentication model.

```sh
# Web GUI; open the printed URL in a browser.
cargo run -- account gui
cargo run -- auth gui

# Native desktop GUI; requires a graphical session.
cargo run -- account gui --native
cargo run -- auth gui --native
```

The web GUI binds to `127.0.0.1` only. It prints a URL containing a random
per-launch token, then sets an `HttpOnly`, `SameSite=Strict` session cookie.
After the first load the token is removed from the address bar; reloads use the
cookie. API requests require that cookie and an `X-GUI-Request: 1` header. The
page has a strict content security policy and loads only embedded first-party
assets.

Secrets are submitted only to the loopback listener. The backend passes them to
operator subprocesses through inherited file descriptors on Unix; they are never
placed in process arguments, URLs, HTML, JavaScript, browser storage, or logs.
On non-Unix platforms, secret-bearing GUI actions report that file-descriptor
transport is unavailable.

The GUI covers account lifecycle and runtime authentication. The server must be
running for authentication start or revoke, because credentials are held in
server memory. OAuth device-code enrollment remains a CLI operation; the GUI
accepts an existing refresh token or client certificate. Purge requires explicit
confirmation.

The listener binds to `127.0.0.1:1143` by default. Connect a client to that
address with the configured local username and password.
The account database is authoritative; a server with zero accounts starts and
exposes its control socket.

### Command tree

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
├── auth
│   ├── init
│   ├── status
│   ├── verify
│   ├── list
│   ├── start
│   ├── unlock
│   ├── lock
│   ├── revoke
│   ├── import
│   ├── gui
│   └── user
│       ├── add
│       ├── list
│       ├── remove
│       ├── passwd
│       ├── grant
│       └── revoke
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

Examples:

```sh
cargo run -- server check-config
cargo run -- server status --json
cargo run -- server health
cargo run -- config show
cargo run -- config show --json
cargo run -- config show max-fetch-bytes
cargo run -- account list --json
cargo run -- account show work --json
cargo run -- policy show
cargo run -- policy show work
cargo run -- policy show work INBOX
cargo run -- policy show work INBOX headers-recent-days
cargo run -- policy show --json
cargo run -- sync status --json
cargo run -- outbox list --json
cargo run -- cache stats --json
cargo run -- account gui
cargo run -- auth gui --native
```

`--health` remains a compatibility alias for `server health`. Read-only
commands do not open listeners. `internal sync` and `internal rpc` start the
service with only the selected internal listener.

The default suite includes protocol integration tests that start a local server
with a temporary database and cached message:

```sh
cargo test --test imap_integration
```

External-client compatibility is covered by an ignored integration test that
runs Mutt, Alpine, and GNU Emacs Gnus against a temporary local server:

```sh
cargo test --test real_clients -- --ignored --nocapture
```

Accounts are managed through the `account` command group. `account add` writes
the account to the metadata database. `account import` accepts a versioned TOML
file for Docker, Kubernetes, and recovery workflows. The import/export format
contains metadata only and never includes passwords, tokens, wrapped keys, or
ciphertext.

```sh
cargo run -- account add work \
  --host imap.example.com \
  --username alice@example.com \
  --auth later
cargo run -- account export --file accounts.toml
cargo run -- account import --file accounts.toml --yes
```

### Per-user configuration

Create `~/.config/imapcacheproxy/config.toml` to share settings between
`server run`, `account list`, `sync status`, and other commands:

```toml
user = "alice"
database_path = "/home/alice/.cache/imapcacheproxy/imapcacheproxy.db"
storage_path = "/home/alice/.cache/imapcacheproxy/messages"
```

`database-path` and `storage-path` are also accepted in TOML. Use absolute
paths if you run commands from different directories. Relative paths are
resolved from the working directory. Do not put passwords in TOML. Supply the
local IMAP password through `IMAPCACHEPROXY_LOCAL_PASSWORD` as before; an
explicit `IMAPCACHEPROXY_LOCAL_USER` overrides `user`.

To keep both paths together, use `data = "~/.cache/imapcacheproxy/"` in TOML
instead. A leading `~/` expands to your home directory in TOML path values.

Paths are resolved in this order:

1. Explicit `--database-path` and `--storage-path` options.
2. `--data DIR` supplies `DIR/imapcacheproxy.db` and `DIR/messages` for paths
   not set by an individual CLI flag.
3. Values in `--config-file`, or in the per-user file if no file was specified.
   Individual TOML paths override the TOML `data` directory.
4. The `./data/` database and message store if `./data/imapcacheproxy.db` exists.
5. `~/.cache/imapcacheproxy/imapcacheproxy.db` and
   `~/.cache/imapcacheproxy/messages`. Without a home directory, use `./data/`.

Use `imapcacheproxy config show` to check which paths a command will use. The
default output is an aligned table; `--json` keeps the machine-readable form.
`config show OPTION` prints one value.

### Editing global configuration

`config set` and `config unset` edit the global configuration file. Run
`config set -h` for the option table.

```sh
imapcacheproxy config set polling-interval-seconds 120 --yes
imapcacheproxy config set max-fetch-bytes 134217728 --yes
imapcacheproxy config set log-level debug --yes
imapcacheproxy config set secret-ttl 3600 --yes
imapcacheproxy config unset polling-interval-seconds --yes
```

Most of these are startup settings, so restart the server after changing them.
`secret-ttl` reloads the running server immediately. The editor validates the
whole configuration file before replacing it, preserving unrelated keys and
comments.

### Configuration options

| Option | Default | Description |
|---|---|---|
| `--local-addr` | `127.0.0.1:1143` | Address for the local IMAP listener |
| `--allow-external-listener` | disabled | Permit binding the listener to a non-loopback address |
| `--max-fetch-bytes` | `67108864` | Largest FETCH section that may be buffered in memory |
| `--max-concurrent-fetches` | `8` | Maximum concurrent FETCH commands across client sessions |
| `--polling-interval-seconds` | `300` | Background synchronization poll interval |
| `--full-reconciliation-interval-seconds` | `86400` | Full reconciliation interval |
| `reload_interval_seconds` (TOML) | `30` | Interval for checking the configuration file for policy changes |
| `--log-level` | `info` | Default logging filter when `RUST_LOG` is unset |
| `secret_memory_ttl_seconds` (TOML) | `0` | Retain a submitted password in encrypted process memory for this many seconds; `0` never retains it. Set with `config set secret-ttl SECONDS` |
| `--config-file` | `~/.config/imapcacheproxy/config.toml` if present | TOML file defining global application settings |
| `--control-socket` | XDG runtime directory, then database directory | Unix-domain socket for runtime account management |
| `--database-path` | See path precedence above | Path to the metadata database |
| `--storage-path` | See path precedence above | Directory for stored message content |
| `--content-retention-days` | disabled | Evict complete content older than this many days |
| `--storage-limit-bytes` | unlimited | Evict oldest content above this storage limit |
| `--sync-listen` | disabled | Dedicated internal synchronization listener address; must be loopback |
| `--sync-token` | `IMAPCACHEPROXY_SYNC_TOKEN` | Token for the internal synchronization listener |
| `--sync-max-literal-bytes` | `67108864` | Largest literal accepted by the internal synchronization listener |
| `--rpc-socket` | disabled | Unix-domain socket for the internal RPC adapter |
| `--rpc-token` | `IMAPCACHEPROXY_RPC_TOKEN` | Token for the internal RPC adapter |
| `--rpc-max-frame-bytes` | `67108864` | Largest frame accepted by the internal RPC adapter |

When the server runs from `--config-file`, it checks the file every
`reload_interval_seconds` (default 30) and reloads global policy when the
modification time changes. Account and mailbox policies live in the account
database and are updated through the control socket. An invalid reload logs a
warning and keeps the previous policy. Listener, database, storage, and
credential settings require a restart.

`--config-file` also accepts `local_tls_cert` and `local_tls_key` paths. Set
both to enable implicit TLS on the local listener. The listener completes the
TLS handshake before sending the IMAP greeting, and a plaintext client is
rejected. Invalid or unreadable certificate material stops startup.

```toml
local_addr = "127.0.0.1:1143"
local_tls_cert = "certs/local-cert.pem"
local_tls_key = "certs/local-key.pem"
```

TOML is the selected configuration file format. `--config-file` accepts global
settings. An `[[accounts]]` array in the file is imported once for backward
compatibility; the account database is authoritative afterwards. See
`REQUIREMENTS.md` §4.3.

### Multiple accounts

Use `account add` for one account, or `account import` for a versioned TOML
file. The exported/imported format uses an `[[accounts]]` array:

```toml
version = 1

[[accounts]]
name = "work"
host = "imap.work.example"
port = 993
security = "tls"
username = "alice@work.example"
auth_reference = "work-credentials"
# reject (default), copy_only, or move_after_copy
local_move_policy = "reject"
connection_limit = 2
backoff_seconds = 30

[accounts.sync_policy]
headers_recent_days = 365
download_recent_days = 30
download_on_demand = true
interactive_priority = true
interactive_max_wait_seconds = 20
interactive_max_bytes = 0
interactive_reserve_connections = 1

[accounts.retention]
content_retention_days = 90

[[accounts.mailboxes]]
name = "INBOX"
headers_recent_days = 30
download_recent_days = 7
download_on_demand = true

[[accounts.mailboxes]]
name = "Archive"
headers_recent_days = 0
download_recent_days = 0
content_retention_days = 0
storage_limit_bytes = 1073741824

[accounts.smtp]
host = "smtp.work.example"
port = 587
security = "starttls"
username = "alice@work.example"
from = "alice@work.example"
max_attempts = 10
retry_backoff_seconds = 60

[[accounts]]
name = "personal"
host = "imap.personal.example"
security = "starttls"
username = "alice@personal.example"
auth_reference = "personal-credentials"
```

Global policy defaults live in the configuration file, the same file that holds
`user`, `data`, `database-path`, and `storage-path`. Account and mailbox policy
overrides live in the account record in the metadata database, next to the
account's lifecycle and local-access settings. The `[accounts.sync_policy]`,
`[accounts.retention]`, and `[[accounts.mailboxes]]` sections above are part of
the import/export format; they seed the account record when it is created.
After that, `policy set -g` edits the global defaults in the configuration file,
`policy set ACCOUNT ...` edits the account record, and editing the configuration
file directly does not replace account or mailbox overrides.

Each account has independent host, port, username, credential reference, TLS
settings, connection limit, backoff, and sync-policy overrides. `[[accounts.mailboxes]]` adds per-mailbox download, header, interactive, and retention
overrides. Unspecified mailbox fields inherit from the account policy, and
account fields inherit from global defaults. `headers_recent_days` controls the
raw-header window and defaults to 365 days; `download_recent_days` controls the
complete-body window and defaults to 30 days. A zero window means all messages,
not none; there is no value that disables proactive body download. Use a short
window to limit background body work. `download_on_demand = false` disables
upstream retrieval of uncached bodies when a client asks for them.
`interactive_priority` gives client content fetches priority over background
sync; `interactive_max_wait_seconds` bounds the wait and
`interactive_max_bytes` bounds the size. `content_retention_days = 0` disables
age-based retention for that scope. `storage_limit_bytes` sets a per-mailbox
complete-content limit (D064); zero or omitted disables it. Eviction enforces
both the mailbox limit and the global
`--storage-limit-bytes`. `server health` reports each configured mailbox limit
and its current complete-content usage. Local mailboxes use the
`<account>/<remote-mailbox>` namespace.
Configuration, persistence, namespace routing, local authentication, and
failure-isolated synchronization are implemented. The runtime scheduler starts
one independent synchronization loop for accounts whose credential environment
variable is present; otherwise the listener stays in cache-only mode. Persisted
per-account status transitions and connection-limit enforcement are implemented.

### Moving to a local-only mailbox

`local_move_policy` on an account controls a MOVE from an upstream mailbox to
a local-only mailbox:

| Value | Behavior |
|---|---|
| `reject` (default) | Return `NO [CANNOT]`; nothing changes. |
| `copy_only` | Copy locally, keep the local source, and leave upstream unchanged. |
| `move_after_copy` | Copy locally, remove the local source, and queue an upstream delete. |

With `move_after_copy`, an upstream delete failure is recorded as a conflict.
The local copy remains available. The policy is validated at startup and shown
by `--health` and `policy show`.

### Policy overrides

`policy show` prints the effective global, account, and mailbox download,
header, interactive, retention, and credential-memory policy, including
inheritance. `policy set` and `policy unset` use one positional grammar:

```text
policy set -g OPTION VALUE
policy set ACCOUNT -a OPTION VALUE
policy set ACCOUNT MAILBOX OPTION VALUE
policy unset -g OPTION
policy unset ACCOUNT -a OPTION
policy unset ACCOUNT MAILBOX OPTION
```

`-g` selects the global scope and writes to the configuration file selected by
`--config-file`, or to `~/.config/imapcacheproxy/config.toml` when that file
exists. `ACCOUNT -a` selects the account scope; all mailboxes inherit the
account value unless they have their own override. `ACCOUNT MAILBOX` selects
one mailbox override. Option names use hyphens; underscore spelling remains
accepted for compatibility. Run `imapcacheproxy policy set -h` for the full
option table, scope rules, and examples. `policy validate` checks a
configuration file without writing. `policy get`, `policy reset`, and
`policy gui` are milestone 40 additions. `policy show` prints aligned tables;
`--json` keeps the machine-readable form.

| Option | Global | Account | Mailbox |
|---|---|---|---|
| `headers-recent-days` | yes | yes | yes |
| `download-recent-days` | yes | yes | yes |
| `download-on-demand` | yes | yes | yes |
| `interactive-priority` | yes | yes | yes |
| `interactive-max-wait-seconds` | yes | yes | yes |
| `interactive-max-bytes` | yes | yes | yes |
| `interactive-reserve-connections` | yes | yes | no |
| `connection-limit` | no | yes | no |
| `content-retention-days` | yes | yes | yes |
| `storage-limit-bytes` | yes | no | yes |

Global edits preserve the other keys in the configuration file, including
`user`, `data`, `database-path`, and `storage-path`. The editor writes a
temporary file, validates it with the startup loader, and replaces the original
only after validation succeeds. Account and mailbox edits validate before
updating the account record in the database. `policy unset` removes one option
override; account `connection-limit` resets to its default of one, and a
mailbox override is removed entirely when its last option is unset. The running
server reloads the policy through the control socket. The policy command never
reads credentials or message content. The credential retention window is a
global configuration setting, not a policy field; manage it with
`config set secret-ttl SECONDS`.

`policy show` accepts positional scope arguments. With no arguments it shows
global policy plus every account and configured mailbox. `ACCOUNT` shows the
effective account policy and its configured mailboxes. `ACCOUNT MAILBOX` shows
one mailbox. `ACCOUNT MAILBOX OPTION` prints one value. Add `--json` for the
machine-readable form.

```sh
imapcacheproxy policy show
imapcacheproxy policy show work
imapcacheproxy policy show work INBOX
imapcacheproxy policy show work INBOX headers-recent-days
imapcacheproxy policy show --json
imapcacheproxy policy set -g headers-recent-days 365 --yes
imapcacheproxy policy set work -a connection-limit 3 --yes
imapcacheproxy policy set work -a download-recent-days 14 --yes
imapcacheproxy policy set work INBOX download-on-demand false --yes
imapcacheproxy policy set work INBOX interactive-max-wait-seconds 20 --yes
imapcacheproxy policy unset work INBOX storage-limit-bytes --yes
imapcacheproxy policy unset work -a download-on-demand --yes
imapcacheproxy policy unset -g content-retention-days --yes
imapcacheproxy policy validate --config-file config.toml
```

### SMTP and Outbox

An optional `[accounts.smtp]` block enables sending for that account. When it
is present, the service creates a local-only `<account>/Outbox` mailbox and
starts a background submission worker. Append a complete message to that
mailbox to queue it:

```sh
# Any IMAP client can APPEND; this is the protocol shape, not a shell command.
# APPEND "work/Outbox" (\Seen) {size}
# From: alice@work.example
# To: bob@example.com
# Subject: queued offline
#
# body
```

The worker submits through SMTP using TLS by default. `security` accepts
`tls`, `starttls`, or `plaintext`; plaintext also requires
`allow_plaintext = true`. `auth_reference` is optional and defaults to the
account's IMAP credential reference. The same environment variable mechanism
supplies the password.

Queued messages remain in the Outbox while SMTP is unavailable. Retries use
exponential backoff capped at one hour. After `max_attempts`, the message is
marked `failed` with the last error. `--health` includes Outbox status counts.
Submitted messages stay in the Outbox mailbox with status `submitted`; they are
not moved to a Sent mailbox automatically.

### SMTP submission multiplexer

An optional inbound SMTP submission listener lets a mail client submit messages
through the same local credentials used for IMAP. It is disabled unless the
global block explicitly enables it:

```toml
[smtp_listener]
enabled = true
listen = "127.0.0.1:2525"
# Exactly one of: "plaintext", "starttls", "tls".
security = "starttls"
tls_cert = "/path/to/cert.pem"
tls_key = "/path/to/key.pem"
max_message_bytes = 67108864
max_recipients = 100
rate_limit_per_minute = 60
```

The listener binds only to a loopback address and rejects non-loopback
addresses. It requires SMTP AUTH with `IMAPCACHEPROXY_LOCAL_USER` and
`IMAPCACHEPROXY_LOCAL_PASSWORD`; loopback binding alone is not authorization.
TLS modes require `tls_cert` and `tls_key`.

Each account that has `[accounts.smtp]` also contributes its normalized
`from` address as a routing identity. A message with one `From` mailbox that
matches one account is queued in that account's `<account>/Outbox` and submitted
with that account's SMTP profile. `MAIL FROM` must normalize to the same mailbox
for account routing. Display names are stripped and addresses are
ASCII-lowercased; aliases, plus-addresses, wildcards, and fuzzy matching are not
used.

If no account matches, an explicitly enabled global fallback can queue the
message in a dedicated global Outbox and emits a warning containing only the
sender address:

```toml
[smtp_fallback]
enabled = true
host = "smtp.example.com"
port = 587
security = "starttls"
username = "fallback@example.com"
auth_reference = "FALLBACK_PASSWORD"
from = "fallback@example.com"
```

The fallback preserves the message `From` header and uses its `from` address as
the envelope sender. Without a matching account or enabled fallback, the
listener rejects the message with a permanent SMTP error. The listener enforces
message size, recipient count, submission rate, and loop limits, and returns
success only after the message and queue record are stored.

### Internal synchronization listener

The G99 adapter is a control plane for an external synchronizer. It is disabled
by default and must not be exposed to clients:

```sh
export IMAPCACHEPROXY_SYNC_TOKEN='separate-control-plane-token'
cargo run -- server run --sync-listen 127.0.0.1:1144
```

The listener rejects non-loopback addresses, requires its own token, and never
opens upstream connections. It exposes `CAPABILITY` with
`X-IMAPCACHE-SYNC=1`, `AUTHENTICATE XSYNC`, `XSYNC VERSION`,
`XSYNC REQUEST <json>`, `XSYNC BATCH <json-array>`, and literal
`XSYNC CONTENT-PUT` / `XSYNC CONTENT-GET` commands. Requests and responses use
the owned DTOs in `src/internal/protocol.rs`; they never expose database or
message-store handles.

The adapter is a transport for the M1-service contract, not a second
synchronization engine. The external synchronizer process owns upstream
connections, scheduling, retries, and policy decisions. Remote-state requests
never enqueue outbound client operations. Mutations accept an optional
`request_id` so retries are idempotent. See `DESIGN.md` for the protocol
boundary and `GOALS.md` G99 for implementation evidence.

### Internal RPC listener

The G100 adapter exposes the same contract over a Unix-domain socket with
length-prefixed JSON control frames and binary content frames. It is disabled
by default, requires its own token, and creates the socket with mode `0600`:

```sh
export IMAPCACHEPROXY_RPC_TOKEN='separate-rpc-token'
cargo run -- server run --rpc-socket /run/imapcacheproxy/rpc.sock
```

The first frame is a version-and-token handshake. Subsequent frames are
`request`, `batch`, `content-put`, `content-get`, or `ping` calls. Responses use
the shared `SyncOutcome` and `SyncErrorKind` types. Content is carried in a
binary frame after a declared length. The adapter applies per-request timeouts,
enforces a maximum frame size, and aborts active connections on shutdown. It is
only available on Unix platforms.

### Durable event log

The G101 adapter is a durable remote-state log inside the metadata database.
Events are ordered per mailbox, read without advancing the consumer
checkpoint, and acknowledged in order:

- `event-append` records a remote-state event and assigns the next mailbox
  sequence.
- `events-read` returns events after the consumer checkpoint or an explicit
  sequence. Reading does not acknowledge.
- `event-ack` advances the checkpoint. Re-acknowledging the same event is a
  no-op; acknowledging a later event first returns a conflict.
- `event-checkpoint-reset` deletes the consumer checkpoint so the log can be
  replayed.

The log stores event metadata and a JSON payload, not message content. Remote
events are recorded through the M1-service and never enqueue client operations.
The external synchronizer owns event production and consumption decisions; the
service owns ordering, durability, checkpoints, and replay state.

## Backup and restore

The authoritative state is the metadata database (`--database-path`) and the
message content directory (`--storage-path`). Account definitions and policy
overrides live in the database. `account export` produces a metadata-only TOML
file for declarative redeployment. Upstream credentials are not stored in the
database or the backup. Supply them again after a restore through `auth start`, a
protected file/descriptor, or an environment credential reference.

1. Stop the service cleanly so SQLite checkpoints its WAL and queued operations
   are no longer being written. Do not copy a live SQLite database file alone.
2. Copy the database and the entire message storage directory to the backup
   location. Optionally run `account export` and store the metadata-only file.
3. Restore both to the same paths, or pass the restored paths on the next
   start. Preserve file permissions.
4. Start the service normally. Startup runs migrations, storage recovery,
   search-index recovery, and retention eviction.
5. Run `imapcacheproxy server health --database-path <db> --storage-path
   <messages>` and check that missing and orphaned file counts are zero.
   Missing references are cleared automatically; orphaned files are reported
   and can be removed manually.

SQLite backups created with the SQLite backup API or `VACUUM INTO` are also
safe while the service is stopped. A restored database whose message files are
missing remains usable for metadata-only access; affected messages are reported
as unavailable until their content is downloaded again.

## Security notes

- The local listener binds to loopback by default. Binding elsewhere requires
  the explicit `--allow-external-listener` flag.
- Upstream TLS is the default transport security mode.
- The control socket is Unix-domain only, uses mode `0600`, and checks the
  connecting peer's user ID. It can change account lifecycle and authorization;
  do not expose it through a network proxy. See `DESIGN.md` §10.3.
- Upstream credentials are referenced opaquely and are never logged. Upstream
  password material is read from the environment through the credential
  provider (D023).
- Local client authentication uses `IMAPCACHEPROXY_LOCAL_PASSWORD` and maps the
  authenticated user to allowed accounts. The local listener is plaintext and
  loopback-only by default. Optional local TLS is implemented through a
  configured certificate chain and private key. Do not expose a plaintext
  listener with `--allow-external-listener` without a trusted TLS terminator or
  SSH tunnel. A local process or user can otherwise read the local password and
  message content. See `DESIGN.md` §10.1, §10.2, D033, D048, and G109.
- SMTP uses TLS by default. `allow_plaintext = true` sends AUTH credentials and
  mail in clear text and must be limited to isolated test networks.
- Outbox messages and envelope metadata are stored unencrypted. Protect the
  database, message store, and backups with service-account permissions and
  full-disk encryption where disk theft is in scope.
- The target design uses independent credentials and TLS settings per upstream
  account; local client access is authorized per account.
- The internal synchronization listener is disabled by default, binds only to
  loopback, and requires `IMAPCACHEPROXY_SYNC_TOKEN` or `--sync-token`. Its token
  is distinct from client passwords, compared in constant time, and redacted
  from debug output.
- The internal RPC adapter uses a Unix-domain socket with mode `0600`, a
  separate `IMAPCACHEPROXY_RPC_TOKEN`, and the same loopback-only control-plane
  assumptions. It is not a network listener.
- The durable event log stores remote-state metadata only. Message content
  remains in the message store and is fetched through the existing content
  operations.
- Message content is stored under `--storage-path` and written atomically
  (temporary file, flush, rename) so interrupted downloads are not published as
  complete messages.

## Repository layout

```text
src/
├── main.rs              # CLI entry point and configuration validation
├── lib.rs               # Crate root
├── error.rs             # Project-owned error type
├── config/
│   ├── mod.rs
│   └── settings.rs      # Configuration, defaults, and validation
├── database/
│   ├── events.rs        # Durable per-mailbox event log and checkpoints
│   └── migrations/      # Schema, including sync_events and checkpoints
├── internal/
│   ├── mod.rs
│   ├── protocol.rs      # Owned synchronization request/response DTOs
│   ├── contract.rs      # Shared contract execution and idempotency
│   ├── imap_sync.rs     # Internal X-IMAPCACHE-SYNC listener
│   └── rpc.rs           # Internal Unix-domain RPC adapter
├── mailbox/
│   ├── mod.rs
│   ├── model.rs         # Account, mailbox, message, identity, availability
│   └── backend.rs       # Protocol-independent MailboxBackend trait
└── storage/
    ├── mod.rs           # MessageStore trait and StorageReference
    └── filesystem.rs    # Atomic filesystem message store
```

## Contributing

Follow [`WORKFLOW.md`](WORKFLOW.md) and the engineering rules in
[`AGENTS.md`](AGENTS.md). Do not implement feature work directly on
`agent/master`.
