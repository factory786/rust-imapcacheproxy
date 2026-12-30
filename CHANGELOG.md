# Changelog

All notable changes to this project are documented in this file. Material
decisions behind these changes are tracked in `DECISIONS.md`; relevant IDs
include D001, D003, D007, D008, D011, D012, D019, D020, D021, D064, D065, D066, D067, D068, D069, D070, D071, D072, D073, D074, D075, D076, D077, D078, D079, D080, D097, D098, D099, D100, D101, D102, D103, D104, and D105.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Added an optional inbound SMTP submission multiplexer listener configured by
  global `[smtp_listener]` and `[smtp_fallback]` blocks. It starts only with
  explicit `enabled = true`, binds to loopback only, selects exactly one of
  plaintext, STARTTLS, or implicit TLS, and requires SMTP AUTH with the local
  IMAP credentials. Messages route by normalized `From` to exactly one account
  SMTP identity and queue in that account's Outbox; unmatched messages use an
  explicitly enabled global fallback profile with a warning and a dedicated
  global Outbox. Message size, recipient count, rate, and loop limits are
  enforced, and success is returned only after durable queueing (G159; D105).
- `policy show` now accepts positional scopes: `ACCOUNT`, `ACCOUNT MAILBOX`,
  and `ACCOUNT MAILBOX OPTION`. `config show` prints startup settings and
  accounts as aligned tables, `config show OPTION` prints one value, and
  `--json` keeps machine-readable output. `config set OPTION VALUE` and
  `config unset OPTION` edit a curated set of non-secret startup settings with
  the same atomic validation as policy edits (G157; D103).
- `policy set` and `policy unset` now use one positional scope grammar:
  `-g OPTION VALUE`, `ACCOUNT -a OPTION VALUE`, and
  `ACCOUNT MAILBOX OPTION VALUE` (or the same prefixes without a value for
  `unset`). `-g` edits global defaults in the configuration file that holds
  `user`, `data`, `database-path`, and `storage-path`; account and mailbox
  forms continue to update the account record. The editor preserves unrelated
  keys and comments, validates before replacing the file, and the running
  server now re-reads global defaults from the configuration source on reload
  (G153; D099).
- Sync policy now exposes global, account, and mailbox header windows, a
  30-day body default, and interactive controls (`interactive_priority`,
  `interactive_max_wait_seconds`, `interactive_max_bytes`, and
  `interactive_reserve_connections`). `policy set`, `policy show`, JSON
  output, health output, and account serialization report the new fields
  (G145; D091, D094).
- Submitted passwords can now be retained in encrypted process memory for a
  fixed period. `secret_memory_ttl_seconds = 0` keeps the one-use behavior; a
  positive value seals the verified password with AES-256-GCM under a random
  process key and lets new connections reuse it until expiry. A periodic reaper
  removes expired entries. The key is memory-only, so this does not protect
  against a full process-memory compromise (G152; D098).
- Account and mailbox policy now live in the account record in the metadata
  database, while global defaults stay in the configuration file. `policy set`
  without `--mailbox` edits account fields, including `connection_limit` and
  `interactive_reserve_connections`; `policy unset` without `--mailbox` resets
  account overrides. The `[[accounts]]` TOML sections remain an import/export
  and legacy bootstrap format (G149; D097).
- An uncached interactive `FETCH BODY[]`/partial fetch now outranks a
  background synchronization pass. The pool reserves connection capacity for
  interactive work, the background pass yields at a mailbox boundary and
  checks its authenticated session in, and a fetch that cannot complete
  within `interactive_max_wait_seconds` returns a tagged temporary failure
  instead of waiting for the client to time out (G148; D093, D094).
- Upstream passwords submitted through `auth start` are used for one real IMAP
  login and, by default, are not added to the runtime credential store. With
  `secret_memory_ttl_seconds` they are sealed there until expiry. Scheduled sync,
  client-demanded sync, and lazy content fetches reuse the adopted authenticated
  session after the password is gone. Secret Service persistence stays opt-in
  after successful login, `auth revoke` invalidates the session and reports a
  failed keyring deletion, and a rejected saved password is not retried until
  new credentials are supplied (G143; D085, D086).
- The save question is now asked after a successful login instead of being
  answered in advance. `auth start` prompts `Save this password in the system
  keyring? [y/N]` on a terminal, both GUIs ask in a dialog, and `auth
  save-password` stores an already verified password without another login.
  `--save-password` saves without asking, `--no-save-password` suppresses the
  offer, JSON output reports `save_password_offer`, and a stored password is
  not offered again (G143; D090).
- Native GUI libraries are pinned at build time by default on Linux. A Linux
  build links every X11, Wayland, keyboard, and GL library that
  eframe/winit/glutin load with `dlopen` and embeds the build-time library
  directories as `RUNPATH` entries, so no runtime library search path is needed
  and a package store path is reachable. A missing library fails the build
  instead of the first window. `IMAPCACHEPROXY_GUI_SYSTEM_LIBS=1` restores
  runtime loading (G144; D087, D088).

### Fixed
- `policy set -h` and `policy unset -h` now list every option with its scope
  and description, using hyphenated names. `policy show` prints aligned
  option/value tables with friendly units; `--json` keeps the existing
  machine-readable output. Configuration files continue to use underscore
  keys (G156; D102).
- The credential reaper now runs even when the startup retention value is
  zero, so a reload from zero to a positive value is honored (G155; D101).
- A client-demanded mailbox synchronization now counts as background work for
  interactive priority. It uses only unreserved connection capacity, yields
  between metadata batches when an interactive body fetch is waiting, and
  requeues the demand instead of dropping it. This prevents a click on an
  uncached message from waiting behind the demand worker until Claws Mail
  reports a network failure (G154; D100).
- Clicking an uncached message in Claws Mail no longer reports a network
  failure while a background pass holds the account's only upstream
  connection. The interactive `FETCH BODY[]` now stops the pass between
  upstream commands, reuses the checked-in authenticated session, and is
  bounded by the interactive wait instead of hanging until the client
  disconnects. A transient rustls EOF (`peer closed connection without sending
  TLS close_notify`) is retried once within the same wait budget instead of
  failing the fetch immediately (G148; D093, D094).
- The native authentication prompt no longer claims that secrets are held in
  server memory. Both authentication views state that a password is used for
  the login, is not retained by default, can be retained only when
  `secret_memory_ttl_seconds` is configured, and can be saved in the system
  keyring only if the operator approves (G143, G152; D090, D098).
- An unsynchronized mailbox no longer appears as a completed empty mailbox.
  `SELECT`/`EXAMINE` waits up to ten seconds for demand, then returns
  `NO [UNAVAILABLE]` with the last synchronization error. A mailbox that
  completed an empty synchronization still returns `0 EXISTS` (G140; D082).

### Fixed

- A demanded mailbox now gets ten minutes and fetches newest UIDs first, so
  recent Sent Items messages appear even when the folder has a large backlog.
  The account pass skips mailboxes already claimed by the demand worker, and
  SQLite's busy timeout is sixty seconds instead of five, preventing
  `database is locked` from aborting the whole account pass (G141; D083).

### Added

- Commands share `~/.config/imapcacheproxy/config.toml`. Explicit CLI paths
  override TOML; unset paths use the existing `./data` cache or the home cache.
  TOML can set the local IMAP username; the password stays in the environment
  (G142; D084).
- A client-demanded mailbox is no longer dropped when the parallel worker
  cannot obtain a connection slot. The demand is requeued, the running account
  pass preempts and claims it, and the claim is cleared exactly once. This
  makes the fallback work with the default account connection limit of one
  (G139; D081).
- Client demand now drives synchronization priority: `SELECT`, `EXAMINE`, and
  `STATUS` register the requested mailbox as demand. With a free upstream
  connection slot the mailbox syncs in parallel; otherwise the running pass
  preempts the current mailbox at the next safe boundary (partial metadata
  kept, not recorded as failed) and runs the demanded mailbox next, newest
  demand first. Rotation and the 60-second slice still govern non-demanded
  mailboxes (G138; D080).
- Mailbox synchronization now rotates by least-recent attempt, keeps INBOX
  after other folders in the same bucket, and gives each mailbox a 60-second
  time slice. A slow INBOX can no longer consume the whole account job before
  Sent Items runs. Partial mailbox failures are reported without discarding
  successful mailboxes (G137; D078).
- The one-shot authentication prompt is now single-account: it preserves the
  requested account, shows the configured method read-only, omits account and
  method selectors, and uses a compact window (G137; D079).

- Supplying a credential now logs and notifies that it was stored, then reports
  upstream acceptance after the first successful synchronization or reports
  rejection. `auth start` prints `stored` with `upstream_verification: pending`
  instead of claiming authentication succeeded immediately (G136; D077).
- The native authentication prompt now retries window and secret-field focus
  until the field has focus, instead of requesting focus for a single frame
  (G136; D077).
- Synchronization jobs now have a ten-minute execution limit. A hung upstream
  read is abandoned and recorded as a failure instead of blocking every later
  mailbox (G133; D074).
- A local IMAP client login now triggers the account authentication prompt when
  its runtime credential is missing. The native prompt focuses the secret
  field, submits on Enter, and closes after success (G134; D075).
- Desktop notifications now cover newly discovered messages and synchronization
  failures during the server lifetime, not only startup (G135; D076).
- `sync run [--account NAME]` queues an immediate synchronization pass, and
  `server status` / `sync status` now report scheduler, credential, queued, and
  active-job state (G132; D073).
- `server notify-test` sends one desktop notification and reports the exact
  backend error, making dunst or session-bus delivery problems visible
  (G130; D068).
- `sync status` now reports per-mailbox synchronization status, UIDVALIDITY,
  UIDNEXT, known and cached message counts, and the persisted last error
  (G130; D072).
- Sequence sets are parsed as ranges, so `UID FETCH 1:*` and other open ranges
  work for mailboxes with large UIDs. `UIDNEXT` now always exceeds the highest
  stored UID, keeping Sent Items and other high-UID folders visible to clients
  such as Claws Mail (G128; D071).
- The native authentication prompt is borderless, centered on the monitor, and
  fixed at a medium size, with Close and Escape actions (G128; D071).
- Startup emits a best-effort desktop notification with the local IMAP listener
  address after the server is ready (G127; D070).
- The local IMAP server advertises and implements RFC 2342 `NAMESPACE` with one
  `<account>/` personal namespace per accessible account (G127; D070).
- General desktop notifications use a best-effort freedesktop D-Bus backend
  (`notify-rust`) with a structured-log fallback. Authentication notifications
  never contain credentials (G125; D068).
- Per-account `auth_prompt` policy values `ask`, `notify`, and `silent`,
  configurable with `account add --auth-prompt` and
  `account auth-prompt <name> --mode <mode>` (G125; D068).
- `auth prompt <account>` opens a one-shot native authentication window with the
  account preselected (G125; D068).

### Changed

- The password-retention documentation now describes the AES-256-GCM
  construction explicitly: a process-local 256-bit key from `OsRng`, a fresh
  96-bit nonce per value, `ring` AEAD, zeroized key and buffers, no persistence,
  and the fixed TTL. The limitation remains that a full process-memory
  compromise recovers the key as well as the ciphertext (G152; D098).
- A failed desktop notification no longer starts the deduplication cooldown,
  and startup notification attempts retry briefly while a notification daemon
  starts (G130; D068).
- Synchronization now continues with later mailboxes when one mailbox cannot be
  examined or synchronized. The failed mailbox is marked and logged, and the
  account reports the aggregated failure after the pass, so one broken folder no
  longer hides Sent Items and other later mailboxes. A failed EXAMINE no longer
  clears the mailbox's stored UID generation (G129; D072).
- Accounts without a runtime credential now follow their `auth_prompt` policy
  after the server is ready: `ask` can open the native prompt, `notify` sends a
  desktop notification, and `silent` only logs. Startup still never prompts on
  the terminal (G127; D070).
- `LSUB` now emits `* LSUB` responses instead of `* LIST`, so clients that
  discover folders through subscriptions see the account hierarchy (G127;
  D070).
- A transient upstream network close such as `Broken pipe` is retried once with
  a fresh connection; authentication and TLS failures are not retried (G127;
  D070).
- An upstream authentication rejection now triggers at most one prompt or
  desktop notification per account during a ten-minute cooldown, then pauses
  that account's synchronization schedule until a credential is supplied.
  Network and TLS failures do not trigger authentication prompts (G125; D068).

- `server run` never prompts on the terminal. It prints the applicable
  `auth start` command for each active or pending account that has no runtime
  credential or environment fallback, continues serving cached data, and then
  applies the account's prompt policy after the listeners are ready.

- Upstream authentication now behaves like a standard IMAP client. Secrets are
  held only in server memory and are supplied by `auth start --secret-prompt`,
  a protected file/descriptor, the GUI, or the environment fallback. Nothing is
  encrypted or persisted (G124; D023, D066).
- The local IMAP surface uses one login. Per-account local-user lists were
  removed from configuration, TOML import/export, database models, control
  requests, CLI, and both GUIs (G124; D067).
- The core `auth` commands are `status`, `list`, `start`, `revoke`, `gui`, and
  `prompt`. `account add` defers authentication; a running server is required
  to store the credential in memory (G124, G125).

### Fixed

- A mailbox that loses the upstream connection no longer prevents every later
  mailbox from synchronizing. The engine reconnects, retries that mailbox once,
  and continues with later mailboxes on a fresh connection (G131; D072).
- `LIST` now returns each account's non-selectable hierarchy root so clients
  discover mailboxes as `<account>/INBOX`, `<account>/Sent`, and so on instead
  of only seeing flat account-scoped names (G126).
- Upstream IMAP hierarchy delimiters such as `.` are translated to the local
  `/` delimiter. Literal `/` and `%` in upstream names are percent-encoded as
  `%2F` and `%25` so the mapping remains reversible, including flat namespaces
  (G126; D069).
- `LIST` synthesizes missing intermediate hierarchy nodes as
  `\Noselect \HasChildren` and marks real parents with `\HasChildren`, so
  `%`-style hierarchy discovery reaches nested mailboxes (G126; D069).
- Local `CREATE` and `RENAME` reject canonical-name collisions, including a
  locally created path that would match an upstream hierarchy translated from a
  different delimiter (G126; D069).
- Upstream mailbox discovery skips a mailbox whose canonical local path is
  already claimed, logs a warning, and reports it in
  `DiscoveryReport.conflicts`; the existing mailbox and cached content are
  preserved (G126; D069).
- Special-use attributes reported by upstream `LIST` are preserved and emitted
  by the local server. Exchange folders such as `Gesendete Elemente` and
  `Éléments envoyés` are now recognized as `\Sent` even when the upstream
  server does not report an RFC 6154 attribute (G126).

- Startup authentication instructions are emitted before the control socket
  and local listener are announced, so automation observes them reliably
  (G125 follow-up).
- Only active accounts are registered with the synchronization scheduler at
  startup. Disabled, pending-authentication, and cached-only accounts no longer
  contact their upstream server.

### Removed

- Encrypted credential vault, Argon2id/XChaCha20-Poly1305 key wrapping,
  locked/unlocked server states, vault passphrases, `auth init|verify|unlock|
  lock|import`, and `auth user *` management (G124).
- Vault tables via the new `m20261220_000011_drop_vault_tables` migration.
  The legacy `accounts.local_users` column remains for schema compatibility but
  is unused.
- `argon2` and `chacha20poly1305` dependencies and `src/vault.rs`.

### Added

- Local IMAP `AUTHENTICATE PLAIN` support, including SASL continuation and
  initial-response forms, so standard clients that prefer SASL PLAIN can log in
  without falling back to `LOGIN`. `IMAPCACHEPROXY_LOCAL_USERNAME` is accepted
  as a compatibility alias for `IMAPCACHEPROXY_LOCAL_USER`.

- Runtime credential store and prompt provider with control-socket
  `SetCredential`/`ClearCredential` and pending-state reset on process restart
  (G124; D066).

- Encrypted credential vault with Argon2id key derivation, per-account
  XChaCha20-Poly1305 data keys, locked/unlocked server states, protected
  file/descriptor/prompt unlock, and passphrase rotation without re-encrypting
  secrets (G118; D030, D031, D041, D047, D052, D057).
- Dynamic authentication CLI with `auth list`, `start`, `unlock`, `lock`,
  `revoke`, and `import`; password, OAuth device flow, client-certificate, and
  Kerberos methods; XOAUTH2 and mutual-TLS authentication; runtime notification
  through the control socket (G119; D032, D039, D040, D045, D046, D054, D055,
  D056).
- Multi-user credential vault with per-user Argon2id keys, per-account wrapped
  data keys, explicit grant/revoke, user removal, and per-user passphrase
  rotation; `auth user add|list|remove|passwd|grant|revoke` and `--vault-user`
  select the vault user (G120; D042).
- CAPABILITY-based `--auth-method auto` selection with `EXTERNAL`, `XOAUTH2`,
  and `LOGIN`/`LOGINDISABLED` handling, explicit-method override, and fallback
  from OAuth to a stored password (G122; D039).
- Loopback web GUI and native desktop GUI for account and authentication
  management through `account gui` and `auth gui`; token-protected web API,
  strict CSP, confirmed purge, shared CLI backend, and inherited-FD secret
  transport on Unix (G123; D065).
- OAuth refresh-token exchange with short-lived access-token caching, refresh
  token rotation, endpoint validation, and cache invalidation on vault
  lock/unlock/refresh (G119; D032, D045, D046).
- Vault authorization checks prevent a user without an account key wrap from
  reading, replacing, or deleting another user's account secrets (G120; D042).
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
