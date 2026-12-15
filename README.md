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

The repository is at the **core models and interfaces stage**. It compiles, is
tested, and provides configuration, project-owned domain models, a complete
mailbox backend interface, atomic filesystem message storage, a storage section
interface, read-only upstream/synchronization boundaries, and a verified IMAP
protocol foundation. It does **not** yet serve IMAP to clients or synchronize
with an upstream server.

| Capability | Status |
|---|---|
| Central configuration with validation | 🟡 Partial (CLI flags, TOML accounts file, defaults, validation; full setting set pending) |
| Account / mailbox / message models | 🟡 Partial (account auth/TLS/status, MIME structure, identity rules; repositories pending) |
| Content availability model | 🟡 Partial (states, predicates, complete-content persistence; partial/uncached transitions pending) |
| Protocol-independent mailbox backend interface | 🟡 Partial (full operation surface defined; no implementation) |
| Filesystem message storage | 🟡 Partial (atomic write/read/remove, content status, header/body/MIME sections, byte ranges, startup recovery; IMAP wiring pending) |
| Storage usage reporting | ✅ Implemented (totals, availability counts, orphan counts, growth snapshot) |
| Retention and eviction | ✅ Implemented (opt-in content retention and storage limit; metadata preserved) |
| Multiple upstream accounts | 🟡 Partial (TOML config, persistence, account namespace, failure-isolated scheduler; sync/auth wiring pending) |
| Upstream and synchronization interfaces | ✅ Defined and unit-tested; implementations pending |
| IMAP protocol foundation | 🟡 Partial (`imap-codec` 2.0.0-alpha.10 selected and verified; session layer not implemented) |
| Metadata database | 🟡 Partial (SQLite via SeaORM 2.0.4, core schema, migrations, startup health check; repositories pending) |
| Front-facing IMAP server | ⬜ Not implemented |
| Upstream connectivity and synchronization | ⬜ Not implemented |
| Search and indexing | ⬜ Not implemented |
| Offline modification queue | ⬜ Not implemented |

Milestone 1 evaluated the named Rust IMAP server candidates and found none that
can be embedded with a custom mailbox backend under a compatible license. The
project therefore builds the front-facing session layer on `imap-codec`,
`imap-types`, and `imap-next` (all MIT OR Apache-2.0). See
[`IMPLEMENTATION_PLAN.md`](IMPLEMENTATION_PLAN.md) §3.5 and decision D1.

Milestone 2 defined the project-owned core models and interfaces: account
authentication/TLS/status, message MIME structure, the full mailbox backend
operation surface, storage section and content-status access, and read-only
upstream and synchronization boundaries. All are unit-tested; persistence and
implementations remain future milestones.

Multi-account support is not implemented yet: the account model is
account-scoped, but configuration, persistence, namespace routing, and
per-account synchronization are pending.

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
| [`CHANGELOG.md`](CHANGELOG.md) | Release history in Keep a Changelog format |

## Building

The project uses stable Rust (edition 2021). No system libraries are required for
the current dependency set.

```sh
cargo build
```

Run the validation checks required by `WORKFLOW.md`:

```sh
cargo fmt --check
cargo check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

## Usage

The current binary validates configuration, opens the SQLite metadata database,
applies migrations, and prepares the message storage directory. It then reports
that the runtime subsystems are not implemented yet.

The CLI flags below configure one upstream account. To configure multiple
accounts, pass a TOML file with an `[[accounts]]` array via `--accounts-file`.

```sh
cargo run -- \
  --upstream-host imap.example.com \
  --username user@example.com
```

```sh
cargo run -- --accounts-file accounts.toml
```

### Configuration options

| Option | Default | Description |
|---|---|---|
| `--local-addr` | `127.0.0.1:1143` | Address for the local IMAP listener |
| `--allow-external-listener` | disabled | Permit binding the listener to a non-loopback address |
| `--accounts-file` | none | TOML file defining multiple upstream accounts |
| `--account-name` | `default` | Local name for the single CLI-configured account |
| `--upstream-host` | required without `--accounts-file` | Upstream IMAP host |
| `--upstream-port` | `993` | Upstream IMAP port |
| `--security` | `tls` | Upstream transport security: `tls`, `start-tls`, or `plaintext` |
| `--username` | required without `--accounts-file` | Upstream IMAP username |
| `--auth-reference` | `default-credentials` | Opaque credential reference for the single account |
| `--tls-server-name` | none | TLS server name override for the single account |
| `--allow-plaintext` | disabled | Permit plaintext upstream security |
| `--connection-limit` | `1` | Maximum upstream connections for the single account |
| `--backoff-seconds` | `30` | Backoff after upstream failures |
| `--local-user` | all users | Local user allowed to access the single account; repeatable |
| `--database-path` | `data/imapcacheproxy.db` | Path to the metadata database |
| `--storage-path` | `data/messages` | Directory for stored message content |
| `--content-retention-days` | disabled | Evict complete content older than this many days |
| `--storage-limit-bytes` | unlimited | Evict oldest content above this storage limit |

TOML is the selected configuration file format. The current file schema covers
upstream accounts; other settings remain CLI flags. See `REQUIREMENTS.md` §4.3.

### Multiple accounts

Multiple upstream IMAP accounts are configured with a TOML `[[accounts]]`
array:

```toml
[[accounts]]
name = "work"
host = "imap.work.example"
port = 993
security = "tls"
username = "alice@work.example"
auth_reference = "work-credentials"
connection_limit = 2
backoff_seconds = 30
local_users = ["alice"]

[accounts.sync_policy]
download_recent_days = 30
download_on_demand = true

[[accounts]]
name = "personal"
host = "imap.personal.example"
security = "starttls"
username = "alice@personal.example"
auth_reference = "personal-credentials"
local_users = ["alice", "bob"]
```

Each account has independent host, port, username, credential reference, TLS
settings, connection limit, backoff, local-user mapping, and sync-policy
overrides. Local mailboxes use the `<account>/<remote-mailbox>` namespace.
Configuration, persistence, and failure-isolated account scheduling are
implemented; runtime synchronization and client authentication remain pending.

## Security notes

- The local listener binds to loopback by default. Binding elsewhere requires
  the explicit `--allow-external-listener` flag.
- Upstream TLS is the default transport security mode.
- Credentials are not part of the current configuration and are never logged.
  Credential storage is a separate, not-yet-decided security boundary.
- The target design uses independent credentials and TLS settings per upstream
  account; local client access will be authorized per account.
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
