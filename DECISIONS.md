# imapcacheproxy — Decision Register

**Document type:** Decision register
**Project:** imapcacheproxy
**Status:** Living document
**Last updated:** 2026-12-30

This register records material project decisions and their current state. It is
a supporting record. `REQUIREMENTS.md`, `DESIGN.md`, `IMPLEMENTATION_PLAN.md`,
and `GOALS.md` remain authoritative for required behavior, architecture,
implementation order, and progress. Section 11 maps those documents back to the
decision IDs used here.

## 1. Purpose

The register exists so that a future agent or operator can answer:

- What has already been decided, and why.
- What is only partly decided.
- What is still open.
- What cannot be decided yet, and what information is missing.
- What has been ruled out, and for what reason.
- Which goal or milestone each decision affects.

A decision is recorded here when it changes or constrains architecture,
security, persistent data, public interfaces, dependencies, operations, or
delivery process. Routine implementation details do not need an entry.

## 2. Status vocabulary

| Status | Meaning |
|---|---|
| ✅ **Decided** | The decision is settled and implementation may rely on it. |
| 🟡 **Partially decided** | Part of the decision is settled; the remaining part is explicitly listed. |
| ⬜ **Undecided** | A decision is needed, but the available information is sufficient to make it. |
| ⛔ **Cannot decide** | A decision is blocked by missing operator input, external facts, security review, or platform information. |
| ❌ **Ruled out** | The option was considered and rejected. The reason is recorded. |

A ruled-out option may be reconsidered only with new evidence. Reopening a
settled decision follows `AGENTS.md` §2.3.

## 3. Maintenance rules

1. Add a new stable `D<n>` ID. Never renumber an existing entry.
2. Record the decision, rationale, consequences, links, and date.
3. Link the affected goal and milestone when one exists.
4. When a decision changes, update the entry and every affected authoritative
   document.
5. When an open decision is resolved, change its status and record the evidence.
6. When an option is rejected, record the reason and the condition that would
   justify reconsidering it.
7. Do not record secrets, passwords, tokens, private keys, or message content.

## 4. Pending milestone and goal map

The canonical milestone registry is `IMPLEMENTATION_PLAN.md` §16. The canonical
goal status is `GOALS.md`.

| Milestone | Goal | Status | Open decision IDs |
|---|---|---|---|
| 23 — Cached-Only Account Access | G117 | ✅ Achieved | D036, D037, D038, D043, D044 |
| 24 — Credential Vault and Dynamic Authentication | G118 | ✅ Achieved | D030, D031, D041, D047 |
| 24 — Credential Vault and Dynamic Authentication | G119 | ✅ Achieved | D032, D039, D040, D045, D046 |
| 25 — Multi-User Vault Access | G120 | ✅ Achieved | D042 |
| 26 — Post-Release Hardening and Operator GUI | G122, G123 | ✅ Achieved | D039, D065 |

All required milestones 1–25 are complete according to `GOALS.md` and
`IMPLEMENTATION_PLAN.md` §16. Milestone 26 is complete: G122 and G123
are achieved; G121 was retired after the vault was removed.

## 5. Decided

| ID | Decision | Rationale | Links |
|---|---|---|---|
| D001 | The project is a persistent, synchronization-based local mailbox, not a transparent TCP proxy. | A proxy cannot provide offline content, stable identity, local search, or independent synchronization. | G3; `AGENTS.md` §6; `DESIGN.md` |
| D002 | Use Rust with a single Cargo package and a library plus binary split. | The codebase is one deployable service; a workspace adds no current benefit. | G1, G2 |
| D003 | Implement a project-owned IMAP session layer instead of embedding an existing Rust IMAP server. | Milestone 1 found no embeddable server with a usable custom-backend boundary and compatible license. | G7, G8, G9; `IMPLEMENTATION_PLAN.md` §3.5 |
| D004 | Use SQLite through SeaORM for metadata and migrations. | SQLite matches the single-host local cache, supports transactions, FTS5, and simple backup. | G20, G21 |
| D005 | Store raw message content in the filesystem with atomic publication and database metadata. | Large message bodies do not belong in SQLite; atomic rename gives crash-safe publication. | G22, G23, G24, G25 |
| D006 | Use `async-imap`, Tokio, and rustls for upstream connectivity. | Verified APIs, async runtime compatibility, and mandatory certificate verification. | G28, G29, G81 |
| D007 | The database is authoritative for accounts. Account UUID is immutable; the local name is a mutable alias. | Stable identity survives renames and re-adding an account can reattach cached data. | G115; `DESIGN.md` §10 |
| D008 | Runtime account changes go through a local Unix-domain control socket. | Account lifecycle changes must not require a restart or a second writable database owner. | G116; `DESIGN.md` §10.3 |
| D009 | Removing an account transitions it to `cached_only` and retains data. `account purge` is the only destructive operation. | Accidental removal must not destroy cached mail; deletion must be explicit. | G115, G117 |
| D010 | Account import/export uses versioned, metadata-only TOML with no secrets. | Configuration exchange must be reviewable and must not become a credential leak. | G115 |
| D011 | Upstream TLS certificate and hostname verification is mandatory. Plaintext upstream transport requires explicit opt-in and is not implemented as a fallback. | Silent downgrade would expose credentials and mail. | G81, G84 |
| D012 | The local IMAP listener binds to loopback by default; local TLS is optional. | Local clients are the normal deployment; external exposure is an explicit operator choice. | G84, G109 |
| D013 | M1-service owns mailbox data. Protocol and synchronization adapters use the typed service contract. | A single ownership boundary prevents storage corruption and keeps adapters transport-neutral. | G98; `DESIGN.md` |
| D014 | Internal synchronization adapters are transport adapters over the M1-service contract; an external synchronizer owns upstream connections and scheduling. | Adapters must not become a second database owner or a hidden upstream client. | G99, G100, G101 |
| D015 | QRESYNC is used when available; UID/CONDSTORE reconciliation is the fallback. | QRESYNC reduces expunge scans but cannot be required of all upstreams. | G36, G102 |
| D016 | Local search uses SQLite FTS5 with the trigram tokenizer. | It supports substring search without a separate search service and can be rebuilt from authoritative data. | G65, G66, G67, G68, G69 |
| D017 | Policy changes use a validated snapshot reload; the running server swaps the policy registry atomically. | Readers must not observe a half-applied policy set. | G110 |
| D018 | Local-destination move policy is explicit: reject, copy-only, or move after copy. | Silent data loss during local moves is unacceptable. | G113 |
| D019 | The CLI uses noun-based command groups with structured subcommands. | Discoverability and stable automation interfaces. | G114 |
| D020 | SMTP submission uses a persistent, account-scoped Outbox with retry and status tracking. | Offline composition must survive restarts; a submitted message is not automatically moved to Sent. | G93 |
| D021 | The control socket uses mode `0600`, same-user peer credential checks, bounded requests, and a local-only path. | The control plane can add, disable, and purge accounts, so it must not be remotely reachable or usable by another local user. | G116; `DESIGN.md` §10.3 |
| D022 | The control socket trusts the service account and root on the same host. | Host compromise is outside the local control-plane boundary; this is a documented residual risk, not a remote trust boundary. | G116; `DESIGN.md` §10.3 |
| D023 | Upstream credentials are never persisted. Runtime prompts, protected files/descriptors, and environment variables supply them. | Avoids plaintext database columns and encrypted-secret key management at the same time. Superseded the vault approach. | G82, G118, G124, D066 |
| D024 | Account UUIDs are preserved across TOML import and re-add; missing UUIDs are generated once. | Re-import must reattach data instead of creating a new account identity. | G115 |
| D025 | Account lifecycle values are `active`, `pending_auth`, `disabled`, `cached_only`, and `error`. | The lifecycle must be explicit so synchronization, authentication, and serving can make separate decisions. | G115, G117 |
| D026 | The project does not invent crate APIs; external APIs and feature flags are verified before use. | Prevents false assumptions about libraries and keeps the build reproducible. | `AGENTS.md` §3.4, §10 |
| D027 | One goal per branch and commit is the default delivery rule. Coupled goals require an explicit documented exception. | Keeps review and rollback scoped. | `WORKFLOW.md` |
| D028 | A cache miss must never be reported as a nonexistent message. | The local cache is incomplete by design; `NO [UNAVAILABLE]` is the current response. | G61, G117; `src/server/session.rs` |
| D064 | Per-mailbox storage limits are independent of the global limit; zero disables the mailbox limit; the mailbox limit is enforced before the global limit. | Operators need bounded storage for one mailbox without changing global retention, and enforcement order must be predictable. | G112, Milestone 21; `DESIGN.md` §11.1.2 |
| D065 | The operator GUI is a local web app and a native desktop app over the existing CLI command surface. The web app binds loopback only and uses a random launch token, `HttpOnly` `SameSite=Strict` cookie, required custom header, strict CSP, and no external assets. Secrets reach CLI subprocesses through inherited file descriptors on Unix. | Reusing the CLI avoids a second account/authentication model; loopback-only token and header checks protect secret-bearing requests; file descriptors avoid argv and temporary files. Native GUI uses the same backend. | G123, G124, Milestone 26; `DESIGN.md` §10.5 |
| D066 | Upstream credentials live only in server process memory. There is no encrypted credential store, no vault passphrase, and no secret column. `server run` does not prompt; it prints the `auth start` command for accounts that need credentials. `auth start` supplies a credential to a running control socket. Previously authenticated rows reset to pending on restart. | Matches standard IMAP-client behavior, removes key-management complexity, and keeps secrets out of SQLite and TOML. | G124, Milestone 27; `DESIGN.md` §10.4 |
| D067 | Local multi-user support is removed. One local IMAP login grants access to the account namespace. Account records do not contain per-account local-user lists. | Operators found per-account local-user mapping difficult to use and it did not provide a meaningful security boundary for a single-host cache. | G124, Milestone 27; `REQUIREMENTS.md` §4.3, §4.4 |
| D068 | General desktop notifications use a generic best-effort D-Bus subsystem with logging fallback. Authentication attention is separate: a per-account `ask`/`notify`/`silent` policy controls a native prompt or notification after an upstream authentication rejection. Startup only prints `auth start` directions. Attention is rate-limited, pauses the failed account's scheduler entry, and falls back to logging the exact `auth start` command. **Startup behavior is extended by D070:** after listeners are ready, startup applies the same policy to accounts that still lack credentials. | Keeps general notifications independent of authentication; avoids repeated prompts; keeps secrets out of notifications and prompt subprocess environments. D070 supplies the operator-requested proactive startup behavior without reintroducing a terminal prompt. | G125, G127, Milestone 28–29; `REQUIREMENTS.md` §11.2, `DESIGN.md` §10.4.1 |
| D069 | The local hierarchy delimiter is always `/`. Upstream LIST delimiters (`.`, `/`, or NIL) are translated to `/` for local names; literal `/` and `%` in remote names are percent-encoded as `%2F` and `%25` when translation is needed. LIST synthesizes missing ancestor nodes with `\Noselect` and `\HasChildren`, and marks real parents with `\HasChildren` when descendants exist. Local `CREATE`/`RENAME` reject canonical-name collisions; upstream discovery skips and reports conflicting names without deleting existing data. | One stable client-facing delimiter avoids mixing server-specific separators. Percent encoding keeps the translation reversible, including flat namespaces and remote names that contain `/`. Synthetic parents let `%`-style hierarchy discovery reach nested mailboxes. A single canonical local path prevents ambiguous LIST and SELECT results. | G126; `REQUIREMENTS.md` §4.3, §5.4, `DESIGN.md` §2.1.3, §5.4, §2.5 |
| D070 | Proactive startup authentication attention, a startup D-Bus notice, RFC 2342 `NAMESPACE`, and one transient upstream retry are enabled. Startup still prints `auth start` directions and never prompts on the terminal. | The operator explicitly reported that `ask` policy must open a GUI prompt when the server starts, that startup must produce a visible notification, that `Broken pipe` synchronization failures must be handled, and that Claws Mail must discover the account namespace. `NAMESPACE` gives clients the account prefix directly; a single retry handles a transient upstream close without retrying authentication or TLS failures. | G127; `REQUIREMENTS.md` §11.2, §12; `DESIGN.md` §2.5, §3.2, §9.1, §10.4.1 |
| D071 | Sequence sets and UID ranges are represented as ranges rather than expanded value sets. The native authentication prompt is borderless, centered, fixed at a medium size, and dismissible with Close or Escape. | Claws Mail requests `UID FETCH 1:*`; expanding that range hit an implementation limit for mailboxes with large UIDs, leaving folders such as Sent Items with an empty message list. Range parsing keeps the operation bounded. A borderless prompt centered on the monitor avoids StumpWM window management while remaining dismissible. | G128; `REQUIREMENTS.md` §6, §11.2; `DESIGN.md` §5.1, §10.4.1 |
| D072 | Mailbox discovery and synchronization failures are isolated per mailbox. A mailbox that cannot be examined or synchronized is marked failed, its error is logged, and the pass continues with later mailboxes. A mailbox that loses the upstream connection is retried once on a fresh connection; if it still fails, the pass continues with later mailboxes on another fresh connection. Authentication and TLS failures still stop the account pass. The account result is an aggregated protocol error when any mailbox failed. | Claws Mail showed only folders listed before a broken mailbox. Operator `sync status --json` output showed `INBOX/data` failing with `Broken pipe` while every later mailbox stayed `NeverSynced`; the account retry restarted from the first mailbox and failed at the same point. Reconnecting lets later folders such as Sent Items synchronize without hiding the broken folder. | G129, G131; `REQUIREMENTS.md` §7.5; `DESIGN.md` §2.5 |
| D087 | A Linux build pins the native GUI runtime libraries at build time. `build.rs` resolves the X11, Wayland, keyboard, and GL libraries with `pkg-config`, links them with `--no-as-needed`, and records their build-time directories as `RUNPATH` entries. The executable therefore starts with those exact libraries mapped and the later eframe/winit/glutin `dlopen` calls resolve to them, with no runtime search path. Pinning is the default, so a package definition only declares its inputs; `IMAPCACHEPROXY_GUI_SYSTEM_LIBS=1` restores runtime loading for builds without the development packages. Other targets, the web GUI, and authentication handling are unchanged. | Verified dependency evidence: winit 0.30.13 calls `Xlib::open`, `Xcursor::open`, `Xlib_xcb::open`, and `XInput2::open`; x11rb 0.13.2 loads `libxcb.so.1`; xkbcommon-dl 0.4.2 loads `libxkbcommon.so.0` and `libxkbcommon-x11.so.0`; glutin 0.32.3 loads `libGL.so.1` and `libEGL.so.1`; wayland-sys 0.31.8 loads `libwayland-client.so.0`, `libwayland-egl.so.1`, and `libwayland-cursor.so.0`. None of these crates offers a build-time linking switch, so a package store path is unreachable for `dlopen` without a pinned lookup path. Pinning keeps the change in the build, leaves other platforms untouched, and can be verified without Guix; it is the default so a package definition needs no build-phase hook, with the environment variable as the escape hatch for cross-compilation. | G144, milestone 39; `REQUIREMENTS.md` §4.6; `DESIGN.md` §10.5; `build.rs`, `build/gui_libs.rs` |

## 6. Partially decided

| ID | Settled part | Open part | Links |
|---|---|---|---|
| D029 | Account removal retains data as `cached_only`; purge is explicit; lifecycle and per-account opt-in columns exist. | Global serving permission, read-only enforcement, upstream isolation, cache-miss behavior, and reporting. | G117, Milestone 23 |
| D030 | Vault envelope encryption (Argon2id plus XChaCha20-Poly1305). | Superseded by D066: the vault and all key wrapping were removed by G124. | G118, G124, Milestone 24 |
| D031 | Vault locked/unlocked server states and passphrase handling. | Superseded by D066: there is no vault state. Missing credentials leave the account pending while cached data remains available. | G118, G124, Milestone 24 |
| D032 | Upstream authentication selects the mechanism from the stored credential type: password uses `LOGIN`, OAuth uses `AUTHENTICATE XOAUTH2`, and client certificates use mutual TLS plus `AUTHENTICATE EXTERNAL`. | Capability-based `auto` selection remains D039. | G30, G119, Milestone 24 |
| D033 | Local listener is loopback-only by default and TLS is optional. | Whether a future deployment profile should require local TLS by default, and how to warn on plaintext local access. | G84, G109 |
| D034 | SMTP transport uses implicit TLS or STARTTLS by default; plaintext requires explicit opt-in. | At-rest protection for queued outgoing messages and whether Sent-mail movement should be automatic. | G93, Milestone 11 |
| D035 | SQLite is the selected metadata database. | Whether PostgreSQL or MySQL support is ever required; current code recognizes URLs but does not implement them. | G20, G21 |

## 7. Undecided

| ID | Decision needed | Options | Recommendation | Links |
|---|---|---|---|---|
| D036 | Cached-only serving permission model. | Global flag plus per-account opt-in; per-account only; automatic serving. | Require both global and per-account opt-in; default off. | G117, Milestone 23 |
| D037 | Cached-only command allowlist. | Session-level filter; backend-level guard; both. | Enforce at the session boundary and keep a backend defense-in-depth check. | G117, Milestone 23 |
| D038 | Cached-only cache-miss response. | `NO [UNAVAILABLE]`; `NO [NOTCACHED]`; another extension response. | Keep the existing `NO [UNAVAILABLE]` behavior and document it. | G117, Milestone 23 |
| D039 | Authentication mechanism negotiation. | `--auth-method auto` from CAPABILITY; explicit method only; keep LOGIN only. | Add `auto` with a safe preference order and explicit override; keep LOGIN fallback only when `LOGINDISABLED` is absent. | G119, Milestone 24 |
| D040 | Security-mode negotiation. | Explicit `tls`/`starttls`/`plaintext`; add `auto`; infer from port. | Add `auto` as a convenience, but never downgrade TLS and never send credentials before TLS. | G119, Milestone 24 |
| D041 | Secret input accepts a terminal prompt, inherited file descriptor, or read-only secret file. No secret is accepted in argv. | Still applies to runtime upstream credentials after the vault was removed. | G118, G124, Milestone 24 |
| D047 | Vault Argon2id parameters. | Superseded by D066: no password-based key derivation remains. | G118, G124, Milestone 24 |
| D042 | Multi-user vault key wrapping. | Removed by D067: local multi-user support and per-account local-user lists are gone. | G120, G124, Milestone 25 |
| D043 | Cached-only data retention policy. | Existing retention only; separate cached-only retention; indefinite retention until purge. | Keep existing retention and storage limits visible; do not create an unbounded hidden store. | G117, Milestone 23 |

### D036 — Cached-only serving permission model

**Context:** G115/G116 added the `cached_only` lifecycle and the
`cached_only_serving` column. No serving gate exists yet.

**Why it matters:** Cached mail can be read after an account is removed. That
may be desirable, but it must not happen silently.

**Recommendation:** Require a global permission and a per-account opt-in. Both
default to false. A removed account retains data but is not served until both
are enabled.

**Acceptance evidence:** default denial, global-only denial, per-account-only
denial, both-enabled serving, and purge tests.

### D039 — Authentication mechanism negotiation

**Context:** `src/upstream/client.rs` currently calls `client.login(...)` only.
`src/upstream/client.rs` maps `AUTH=...` capabilities only indirectly; it does
not select a SASL mechanism. `account add --auth now|later` sets lifecycle, not
authentication.

**Why it matters:** CAPABILITY advertises mechanisms, but it does not prove the
account is enrolled for one, and it does not describe implicit TLS. A careless
`auto` mode could downgrade security or send credentials too early.

**Recommendation:**

1. Keep transport security explicit or add a conservative `auto` that never
   downgrades.
2. After TLS, issue `CAPABILITY` and parse `AUTH=...` plus `LOGINDISABLED`.
3. Choose by credential type and a fixed preference order. For passwords,
   prefer SCRAM, then CRAM-MD5, then PLAIN, then LOGIN SASL, then the `LOGIN`
   command when allowed.
4. Use `--auth-method auto` for mechanism choice. Do not reuse `--auth`, which
   already means `now|later`.

**Implementation status:** G122 implements step 4 for the credential types in
scope: client certificate -> `EXTERNAL`; OAuth -> `XOAUTH2` when
`AUTH=XOAUTH2` or `AUTH=OAUTHBEARER` is advertised; password -> `LOGIN` when
`LOGINDISABLED` is absent. Explicit methods override auto. Password SASL
mechanisms (`SCRAM`, `CRAM-MD5`, `PLAIN`) remain future work. OAuth auto
selection uses `XOAUTH2`; `OAUTHBEARER` is treated as an OAuth capability
indicator, not as a separate mechanism.
5. Re-issue `CAPABILITY` after authentication.

**Do not:** treat CAPABILITY as proof that credentials are valid; send
credentials before TLS; log the password or token.

### D040 — Security-mode negotiation

**Context:** `src/upstream/connection.rs` requires an explicit `TlsMode`.

**Why it matters:** CAPABILITY can advertise `STARTTLS`, but it cannot tell a
client that a port expects implicit TLS. Port inference alone is a heuristic.

**Recommendation:** Add `--security auto` as a convenience: implicit TLS on the
conventional implicit-TLS port, otherwise plaintext greeting plus STARTTLS when
advertised. If STARTTLS is not advertised, fail unless the operator explicitly
chose plaintext with `--allow-plaintext`.

### D041 — Vault unlock channels

**Context:** G118 requires a terminal prompt, a file descriptor, and a
protected secret file for Docker and Kubernetes.

**Recommendation:** Accept all three. Read the passphrase into a `SecretString`,
zeroize on drop, and never accept it in argv. A failed unlock leaves the server
in locked mode and does not start upstream synchronization.

## 8. Cannot decide

| ID | Decision | Missing information or blocker | Who can unblock | Links |
|---|---|---|---|---|
| D044 | Whether cached-only serving is acceptable for a given deployment. | It is an operator privacy and data-retention policy, not only a technical choice. | Operator / deployment owner | G117, Milestone 23 |
| D045 | OAuth provider matrix and flow. | A provider-neutral device flow is implemented. The operator still selects endpoints, client ID, and scope; provider-specific defaults are not defined. | Operator | G119, Milestone 24 |
| D046 | Client-certificate private-key storage. | Private keys are read from a protected PEM file and held in process memory only; there is no vault. OS key-store integration is not implemented. | Operator / platform owner | G119, G124, Milestone 24 |
| D048 | Whether local TLS must become mandatory by default. | Depends on the threat model for local users and the supported deployment profiles. | Operator / security review | G84, G109, Milestone 13 |
| D049 | Whether PostgreSQL or MySQL support is required. | No deployment requirement has been stated; the current target is a single-host SQLite service. | Operator | G20, G21 |

## 9. Ruled out

| ID | Rejected option | Reason | Reconsider if | Links |
|---|---|---|---|---|
| D050 | A transparent TCP proxy that caches command responses. | It cannot provide offline content, stable message identity, local search, or independent synchronization. | Never for this product direction; a different product would be needed. | G3; `AGENTS.md` §6 |
| D051 | Embedding an existing Rust IMAP server. | No candidate met the custom-backend, license, and embedding requirements in Milestone 1. | A candidate appears with a compatible backend boundary and license. | G7, G8, G9 |
| D052 | Storing plaintext credentials or OAuth refresh tokens in the database or TOML. | Violates the credential-protection requirement and creates an immediate leak on backup or file disclosure. | Never. | G82, G118 |
| D053 | Automatic TLS downgrade or silent plaintext fallback. | Exposes credentials and mail; security failures must be visible. | Never. | G81, `AGENTS.md` §8 |
| D054 | Using CAPABILITY alone to choose implicit TLS versus STARTTLS. | CAPABILITY does not describe the transport expected by the port, and pre-TLS capabilities are not trustworthy for credential decisions. | An explicit, standard transport-discovery mechanism is adopted. | G119, D039, D040 |
| D055 | Reusing `--auth` for both authentication timing and mechanism. | `--auth now` and `--auth later` already exist; overloading the flag would be ambiguous and break automation. | A versioned CLI migration replaces the flag. | G119 |
| D056 | Passing passwords or tokens in command-line arguments. | Process arguments are visible to other local users and commonly logged. | Never. | G119 |
| D057 | Implementing cryptographic primitives or constructions in-house. | Violates `AGENTS.md` §8; established libraries and reviewed constructions are required. | Never. | G118; `AGENTS.md` §8 |
| D058 | Letting an external synchronizer access mailbox tables or message files directly. | Breaks the M1-service ownership boundary and risks corruption and policy bypass. | Never without a new architecture decision. | G98, G99, G100, G101 |
| D059 | Treating IMAP sequence numbers as persistent message identity. | Sequence numbers are session-transient and change after expunge or renumbering. | Never. | G16; `AGENTS.md` §6.1 |
| D060 | Reporting an uncached message as nonexistent. | The local cache is incomplete; a cache miss is not a deletion. | Never. | G61, G117, D038 |
| D061 | Legacy top-level account flags and `--accounts-file` as the account source of truth. | The database is authoritative; duplicate configuration sources caused ambiguity. | Never; import is the migration path. | G115 |
| D062 | Requiring a server restart for account lifecycle changes. | The control plane exists specifically to apply changes at runtime. | Never for supported account operations. | G116 |
| D063 | Automatic movement of submitted Outbox mail into Sent. | The current product contract leaves Sent placement to the client or a future explicit policy. | A Sent-mail policy is specified and tested. | G93 |
| D088 | Patching `x11-dl`, `x11rb`, `xkbcommon-dl`, `wayland-sys`, and glutin to link their GUI libraries at build time instead of calling `dlopen`. | `x11-dl` 2.21.0 declares no linking feature at all, and the other crates hardcode their loaders, so removing `dlopen` requires vendoring five patched crates and tracking each upstream. A package definition would then have to consume patched sources instead of published crates, and the GUI would diverge from the maintained stack for no behavioral gain once the libraries are pinned. | An upstream release adds a build-time linking option, or the maintained stack changes its loading model. | G144, D087 |
| D089 | One-use upstream passwords follow the operator's three rules: by default no password is kept in process memory, a password is obtained only when a connection needs it, and Secret Service storage is offered for later retrieval. The save choice is applied only after the login succeeds, and the result is reported separately from the login result. | The operator required these behaviours for G143 and milestone 38. The CLI and both GUIs report whether the password was saved. The offer mechanics were superseded by D090. The no-memory rule is superseded by D098 only when the operator sets a positive retention period. | **Partially superseded by D090 and D098**; G143, milestone 38; `REQUIREMENTS.md` §11.2; `DESIGN.md` §10.4.2 |
| D090 | The save question is asked after the login succeeds instead of being answered in advance. By default the server keeps no password once the login returns, so the client that still holds the submitted value asks `Save this password in the system keyring?` and, on approval, sends it once to `ControlRequest::SavePassword`, which performs the keyring write. `--save-password` saves without asking, `--no-save-password` suppresses the offer, JSON output never prompts and reports `save_password_offer`, and an account whose password is already stored is not asked again. | The operator reported that a checked save option did not ask after a verified login and expected the question afterwards. Asking afterwards needs the password to survive the login call, which the client already does; at the time, keeping it in the server would have broken D089 rule one. D098 now permits optional bounded retention but does not move the save decision into the server. `SavePassword` therefore refuses methods that do not use a password and accounts without a verified login, and saving keeps the adopted session because the stored password is the one just verified. | **Decided**, with the retention rationale amended by D098; G143, milestone 38; `REQUIREMENTS.md` §11.2; `DESIGN.md` §10.4.2; D089 |
| D091 | Sync policy is one model with global, account, and mailbox scopes. Defaults are `headers_recent_days = 365`, `download_recent_days = 30`, `download_on_demand = true`, `interactive_priority = true`, `interactive_max_wait_seconds = 20`, `interactive_max_bytes = 0` (unlimited), and `interactive_reserve_connections = 1`. `None` inherits; `0` means all or unlimited where documented. | The operator asked for Outlook-like, user-controllable background and interactive policy. The body default changes from 90 to 30 days by operator decision. Separating global, account, and mailbox scopes preserves existing inheritance and per-mailbox overrides. | **Decided**; G145, G149, G150, milestone 40; `REQUIREMENTS.md` §4.1.1; `DESIGN.md` §3.6 |
| D092 | Message-list metadata (UID, flags, internal date, size, envelope, MIME structure) is synchronized for every message. Raw RFC822 headers are synchronized only inside `headers_recent_days`; complete bodies only inside `download_recent_days`. A metadata-only refresh preserves cached headers. | Clients commonly fetch envelope and structure for large UID ranges to build the mailbox list; windowing those would trigger bulk on-demand work. Raw headers and bodies are fetched selectively and are safe to window. Preserving cached headers prevents a metadata refresh from erasing content. | **Decided**; G145, G147, milestone 40; `REQUIREMENTS.md` §3.2–§3.4; `DESIGN.md` §3.1–§3.3 |
| D093 | Interactive content fetch outranks background sync. The pool distinguishes background and interactive leases, reserves `interactive_reserve_connections`, and asks background work to yield at a safe command or mailbox boundary. Background checks in the authenticated session; the interactive fetch reuses it. The wait is bounded by `interactive_max_wait_seconds` and returns `NO [UNAVAILABLE]` on expiry. | The observed failure was a lazy body FETCH waiting behind a sync that held the only pooled connection until Claws Mail's 60-second timeout. Safe-boundary handoff preserves the one-use authenticated session (D086) and avoids mid-command cancellation and protocol desynchronization. | **Decided**; G148, milestone 40; `REQUIREMENTS.md` §3.4.1; `DESIGN.md` §3.5, §3.7. Implementation note (2026-12-30): handoff checks the interactive counter between upstream commands, returns a cooperative yield, checks the authenticated session in, and resumes the pass after the fetch. A transient rustls EOF is retried once within the interactive wait budget. |
| D094 | The client controls which FETCH items it requests; the proxy does not hide or rewrite requested metadata. The proxy controls background pre-fetch, whether a cache miss is fetched on demand, the priority and wait bound, and the response when content is unavailable. Uncached body content is not returned as `NIL` while on-demand is enabled and upstream is reachable. | IMAP clients request whatever items they need, so the proxy cannot dictate the client's item list. It can only decide what to pre-cache and how to satisfy a miss. Returning `NIL` for an existing message while retrieval is possible caused misleading client errors and violates the existing “do not report an uncached message as nonexistent” rule. | **Decided**; G147, G148, G151, milestone 40; `REQUIREMENTS.md` §3.3, §3.4.1; `DESIGN.md` §3.5 |
| D095 | Background header and body decisions go through a `SyncPlanner` boundary. The initial implementation is `PolicySyncPlanner` (date windows). Future `RuleBasedPlanner` implementations may use sender domain, `List-Id`, `List-Unsubscribe`, `Precedence`, `Auto-Submitted`, subject, size, and attachments. Content rules are deferred; the planner is the extension point. | The operator wants content-based syncing later without intermixing it with protocol or storage code. A small trait isolates decisions, avoids speculative rules now, and keeps the fallback deterministic. | **Decided**; G146, G147, milestone 40; `REQUIREMENTS.md` §4.1.3; `DESIGN.md` §3.8 |
| D096 | The CLI and both operator GUIs use the same policy service and validation. The CLI exposes `policy show/get/set/unset/reset/validate/gui`; the native and web dashboards list scopes, show inheritance, edit fields, reset overrides, and report validation errors. No UI writes the database or TOML directly. | The operator asked for CLI and GUI policy configuration. A single service prevents divergent policy semantics and preserves the control-socket, atomic-write, and validation rules. | **Decided**; G149, G150, milestone 40; `REQUIREMENTS.md` §4.1.2, §4.6, §11.1; `DESIGN.md` §3.9, §11.1.4, §11.1.6 |
| D097 | Global policy defaults stay in the configuration file. Account and mailbox overrides are stored in the account record in the metadata database, not in a separate policy file or cache directory. The `[[accounts]]` TOML format remains an import/export and legacy bootstrap format; once an account exists, its account and mailbox policy is read from and written to the account record. The account and mailbox forms of `policy set` and `policy unset` update that record directly, and the running server reloads the validated snapshot. | The operator asked for account policy to live where the account lives. Account records already own lifecycle, local access, and non-secret settings, so keeping policy there avoids a second source of truth. Global defaults remain declarative because they apply before any account exists. | **Decided**; G149, milestone 40; `REQUIREMENTS.md` §4.1.1, §4.1.2; `DESIGN.md` §3.6, §11.1.4 |
| D098 | Submitted password and auto-password secrets may be retained in process memory for a configured fixed lifetime. `secret_memory_ttl_seconds = 0` is the default and keeps the D089 one-use behavior. A positive value seals the password in the credential map with AES-256-GCM under a random process-local key, reuses it for new connections until the submission time plus the TTL, and removes it through access checks plus a periodic reaper. The key and plaintext buffers are zeroized. Non-password credentials keep their existing runtime storage. | The operator reported frequent Secret Service unlock prompts and asked for an optional memory window while preserving a strict no-retention choice. Encryption limits incidental exposure of the credential map, but a full process-memory compromise also exposes the process key, so this is not a boundary against that attacker. | **Decided**; G152, milestone 41; `REQUIREMENTS.md` §11.2; `DESIGN.md` §10.4.2; D089 |
| D099 | The `policy` CLI uses one positional scope grammar. `-g OPTION VALUE` edits global defaults in the configuration file that also holds `user`, `data`, `database-path`, and `storage-path`; `ACCOUNT -a OPTION VALUE` edits the account scope; `ACCOUNT MAILBOX OPTION VALUE` edits one mailbox override. `policy unset` uses the same scope prefix without a value and removes one option. Global edits preserve unrelated keys and comments, validate with the startup loader, and replace the file atomically. Control-plane and file-watcher reloads read global defaults from the configuration source. | The operator asked to abandon the old `--account/--mailbox/--option` form for a compact positional grammar and to keep global policy in the same configuration file as the other global settings. One grammar avoids ambiguous scope flags, makes `-g` and `-a` explicit, and keeps global edits declarative. Re-reading the configuration source on reload fixes the previous behavior where a running server kept the startup global policy. | **Decided**; G153, milestone 42; `REQUIREMENTS.md` §4.1.2; `DESIGN.md` §3.9, §11.1.4, §11.1.5; `README.md` policy overrides; D096, D097 |
| D100 | Client-demanded mailbox synchronization is background work for interactive priority. It uses `try_checkout_background` with the policy reserve, passes the account's interactive waiter counter into its `AccountSyncContext`, yields between metadata batches when a client is waiting for content, checks its authenticated session back into the pool, and requeues a `Yielded` or `Preempted` demand instead of clearing it. | The operator reported that clicking an uncached message produced a Claws Mail network failure. The demand worker could hold the account's only connection while the interactive `FETCH BODY[]` waited; the fetch then returned `NO [UNAVAILABLE]` after `interactive_max_wait_seconds`. G148 covered the scheduled pass but not the demand worker. Requeueing preserves the demand after the interactive fetch finishes. | **Decided**; G154, milestone 43; `REQUIREMENTS.md` §3.4.1; `DESIGN.md` §3.5, §3.7; D093, D094 |
| D101 | `secret_memory_ttl_seconds` was originally managed through the global policy CLI as `secret-ttl`. `policy set -g secret-ttl SECONDS` wrote the top-level TOML key; `policy unset -g secret-ttl` removed it. `secret_ttl`, `sttl`, `ttl`, and `secret_memory_ttl_seconds` are accepted aliases. Account and mailbox scopes reject the option. The running control plane reloads the value, a reload to zero clears currently retained finite-lifetime entries, and the credential reaper runs even when the startup value is zero. | The operator asked whether the TTL could be managed like policy and asked for a shorter option name. The value is a global security setting, not a per-account or per-mailbox sync field, so global-only scope avoids implying that retention can vary by mailbox. Reusing the policy editor keeps atomic validation and the shared configuration source. The always-running reaper is required because a zero startup value otherwise leaves no task to purge entries created after a reload. | **Decided**; retention behavior remains, but CLI placement is superseded by D104; G155, G158, milestones 44, 47; `REQUIREMENTS.md` §11.2; `DESIGN.md` §10.4.2; D098, D099 |
| D102 | Policy CLI option names use hyphens as their canonical spelling. The CLI keeps a separate TOML key mapping so configuration files continue to use underscores, and underscore option spelling remains accepted for compatibility. `policy set -h` and `policy unset -h` print a table of every option with its scope and description. `policy show` prints aligned option/value tables with friendly units; `--json` keeps the machine-readable underscore-key form. | The operator could not discover the available policy options from the short help and found the raw JSON dump difficult to read. Hyphens match normal command-line spelling, while the separate TOML mapping avoids changing the persistent configuration format. Keeping JSON unchanged protects existing automation. | **Decided**; G156, milestone 45; `REQUIREMENTS.md` §4.1.2; `DESIGN.md` §3.9, §11.1.4; D096, D099, D101 |
| D103 | `policy show` accepts positional scopes: no argument for global plus all accounts, `ACCOUNT` for the account and its configured mailboxes, `ACCOUNT MAILBOX` for one mailbox, and `ACCOUNT MAILBOX OPTION` for one value. `config show` prints startup settings and accounts as tables, with `--json` for machine output and `config show OPTION` for one value. `config set`/`config unset` manage a curated, non-secret set of startup settings in the configuration file. | Operators need the same scoped inspection that `policy set` already provides and a discoverable way to manage global settings without hand-editing TOML. Scoped output avoids dumping every account. Curating the config set avoids exposing credentials, tokens, data paths, or TLS material through a generic editor. Startup settings cannot be reloaded live without a broader control-plane change, so they apply on restart. | **Decided**; G157, milestone 46; `REQUIREMENTS.md` §4.1.2; `DESIGN.md` §3.9; D099, D101, D102 |
| D104 | `secret_memory_ttl_seconds` is managed through the global configuration CLI as `secret-ttl`. `config set secret-ttl SECONDS` writes the top-level TOML key, `config unset secret-ttl` removes it, and `config show` lists and prints it. `policy set`, `policy unset`, and `policy show` reject or omit it. The running control plane reloads the value immediately; zero clears retained finite-lifetime entries. | The operator rejected the D101 placement: the TTL is a process-global security setting, not an account or mailbox policy field, so exposing it through the policy CLI implied the wrong scope. Moving it to `config set` matches the other global configuration settings and keeps atomic validation. The live reload path is retained because the server already reloads the configuration source. | **Decided**; G158, milestone 47; `REQUIREMENTS.md` §4.1.2, §11.2; `DESIGN.md` §3.9, §10.4.2; D098, D101, D103 |
| D105 | The SMTP submission multiplexer accepts messages on an optional global listener, routes a normalized `From` mailbox to the account whose `[accounts.smtp].from` matches, and otherwise uses an explicitly enabled global fallback SMTP profile with a warning notification. The listener starts only with `enabled = true`, binds to loopback only, selects exactly one of plaintext/STARTTLS/implicit TLS, and requires SMTP AUTH using `IMAPCACHEPROXY_LOCAL_USER` and `IMAPCACHEPROXY_LOCAL_PASSWORD`. Account identities are parsed, normalized, and unique at configuration load. Inbound `From` must contain one mailbox; `MAIL FROM` must normalize to the same mailbox for account routing. Matching strips display names, trims, and ASCII-lowercases; alias, plus-address, wildcard, and fuzzy matching are excluded. Global fallback uses a dedicated M1-owned Outbox, preserves the `From` header, sets the envelope sender to the fallback `from`, and may send to any recipient for the authenticated local user. | The operator confirmed explicit activation, local-credential authentication, loopback binding, one transport mode, a global Outbox, allow-all recipients for the authenticated local user, and the normalization scheme. The From match is routing, not authentication; SMTP AUTH and loopback binding provide the authorization boundary. Unique account identities and envelope/header equality prevent cross-account spoofing. Fallback envelope rewriting keeps the visible sender while making the global profile own the envelope. | **Decided**; G159, milestone 48; `REQUIREMENTS.md` §9.1; `DESIGN.md` §10.1, §11.1.6; D020, D034, D063 |

## 10. Open questions for the operator

1. Is cached-only serving required at all, and if so, should it be disabled by
   default? (D036, D044)
2. Which provider-specific OAuth defaults should be shipped? (D045)
3. Which platforms and OS key stores must client-certificate authentication
   support? (D046)
4. Should local IMAP TLS become mandatory in any deployment profile? (D048)
6. Is PostgreSQL or MySQL support required? (D049)
7. Should `--security auto` and `--auth-method auto` be added together, or
   should mechanism selection wait until explicit security modes are settled?
   (D039, D040)

## 11. Document cross-reference

This section is the reverse index. It maps authoritative document sections to
the decisions that constrain them. The individual decision entries above link
back to goals and milestones; this table links them to requirements, design,
plan, and process documents.

### 11.1 REQUIREMENTS.md

| Requirement area | Decision IDs |
|---|---|
| §1 Project objective; §2 core architecture | D001, D002, D003, D004, D005, D006, D050 |
| §2.1 local IMAP interface | D003, D011, D012, D028, D059 |
| §2.2 mailbox database | D004, D005, D007, D024, D025, D035, D049 |
| §2.3 message storage | D005 |
| §2.4 synchronization engine | D006, D013, D014, D015 |
| §2.5 search and indexing | D016 |
| §3 caching strategy; §3.5 cache miss; §3.6 retention | D028, D038, D043, D060, D064 |
| §3.4.1 interactive content fetching | D093, D094, D100 |
| §4.1.1–§4.1.2 policy scope and control surfaces | D091, D096, D097, D099 |
| §4.2 storage limits | D064 |
| §4 configuration; §4.3 multiple accounts | D007, D009, D010, D019, D024, D025 |
| §4.4 account lifecycle | D007, D008, D009, D010, D021, D022, D025 |
| §4.5 cached-only access | D029, D036, D037, D038, D043, D044, D060 |
| §4.6 operator GUI | D065, D087, D088 |
| §5 online, offline, and degraded operation | D028, D060 |
| §6 IMAP protocol requirements | D003, D028, D059, D071 |
| §7 synchronization consistency | D015, D028, D072 |
| §8 offline changes | D001, D018 |
| §9 SMTP and Outbox; §9.1 SMTP submission multiplexer | D020, D034, D063, D105 |
| §10 process and module architecture | D013, D014, D058 |
| §11 security requirements | D011, D012, D021, D022, D023, D030, D031, D041, D047, D052, D053, D057 |
| §11.1 CLI structure | D019, D055 |
| §11.2 credential vault and authentication | D023, D030, D031, D041, D045, D046, D047, D052, D057, D068, D070, D071, D085, D086, D089, D090, D098, D101 |
| §12 reliability and performance | D013, D014, D017, D026 |

### 11.2 DESIGN.md

| Design area | Decision IDs |
|---|---|
| §1 design overview and principles | D001, D002, D003, D006, D050 |
| §2.1 front-facing IMAP server | D003, D011, D012 |
| §2.1.3 account-scoped namespace | D007, D024 |
| §2.2 M1-service and adapters | D013, D014, D058 |
| §2.3 mailbox database | D004, D007, D024, D025, D035, D049 |
| §2.4 message storage | D005 |
| §2.5 synchronization engine | D006, D015, D072 |
| §2.7 search and indexing | D016 |
| §2.9 account lifecycle and control plane | D007, D008, D009, D010, D021, D022, D025 |
| §3.5 cache miss behaviour | D028, D038, D060, D100 |
| §3.7 background and interactive lanes | D093, D100 |
| §3.6 policy model and storage | D091, D097, D099 |
| §3.9 policy control surfaces | D096, D099, D103, D104 |
| §5.1 UID and sequence numbers | D059, D071 |
| §5.4 capabilities | D039, D040, D054 |
| §7 process architecture | D013, D014 |
| §10.1 plaintext listener and SMTP boundary | D012, D023, D033, D034, D105 |
| §10.2 local TLS review | D012, D048 |
| §10.3 control socket security | D008, D021, D022 |
| §10.4 credential vault and dynamic attention | D023, D030, D031, D041, D047, D068, D071, D098, D104 |
| §10.5 operator GUI | D065, D087, D088 |
| §11.1 SMTP and Outbox | D020, D034, D063, D105 |
| §11.1.1 policy hot reload | D017 |
| §11.1.2 per-mailbox storage limits | D064 |
| §11.1.3 local-destination move policy | D018 |
| §11.1.4 policy editing | D017, D019, D097, D099, D102, D103 |
| §11.1.5 CLI architecture | D019, D055, D084, D099, D101, D102, D103, D104 |
| §11.1.6 SMTP submission multiplexer listener | D105 |
| §12 architectural decisions | D001–D105 |

| D073 | Synchronization state is observable and manually triggerable. `server status` reports scheduler liveness and job counts; `sync status` adds per-account credential and scheduler state; `sync run` queues a manual job and reports queued versus already-running. | After a restart the account had a credential but no synchronization occurred and the operator could not tell whether the scheduler was running, idle, or blocked. Credentials and the scheduler are runtime state, so status must expose them directly and a manual command must give the operator a recovery path without a restart. | G132; `REQUIREMENTS.md` §7.5; `DESIGN.md` §2.9 |
| D074 | Synchronization jobs have a bounded execution time. The scheduler abandons a job after ten minutes, records a failure, clears the active slot, notifies the operator, and continues with queued work. | A single blocked upstream read or body download left `active_jobs` permanently set and prevented every later mailbox from synchronizing, including Sent Items. A per-mailbox retry cannot help when the operation never returns. | G133; `REQUIREMENTS.md` §7.5; `DESIGN.md` §7 |
| D075 | Missing-credential attention is triggered by local IMAP client login as well as startup and authentication failure. The native prompt focuses the secret field, submits on Enter, and closes after success. Client-login prompts use a one-minute cooldown so a user action can reopen a missed startup prompt. | The operator expected a prompt when a mail client connected, but attention was only raised at startup or after an upstream failure. The prompt also lacked focus and result behavior. | G134; `REQUIREMENTS.md` §11; `DESIGN.md` §10.4.1 |
| D076 | Lifetime notifications cover new mail and synchronization failures, not only server startup. New-mail notices are not deduplicated; failure notices are per-account deduplicated. Silent accounts emit none. | Dunst only showed the startup notice, so authentication, new-mail, and synchronization problems were invisible during normal operation. | G135; `REQUIREMENTS.md` §11; `DESIGN.md` §10.4.1 |
| D077 | Credential submission reports storage and upstream verification separately. The server logs and notifies credential storage, upstream acceptance after the first successful synchronization, and upstream rejection. The native prompt retries viewport and secret-field focus until the field has focus or a two-second attempt budget expires. | Reporting a stored credential as "authenticated" was misleading when the upstream password was wrong, and the prompt's one-frame focus request was often lost before the window manager granted focus. | G136; `REQUIREMENTS.md` §11.2; `DESIGN.md` §10.4.1 |
| D078 | Account synchronization uses fair mailbox scheduling. Mailboxes are ordered by least-recent attempt, INBOX after other mailboxes in the same bucket, and each mailbox has a 60-second time slice. A timed-out mailbox is recorded as failed, its partial metadata is retained, and the upstream session is reset before the next mailbox. A pass with only mailbox failures returns `AccountSyncReport` with `failed_mailboxes` instead of failing the account. | A single slow or large mailbox could consume the whole account job before Sent Items or other folders ran, and a mailbox-only failure hid successful upstream authentication. | G137; `REQUIREMENTS.md` §2.4, §7.5; `DESIGN.md` §8 |
| D079 | The one-shot native prompt is single-account. It preserves the server-requested account, shows the method as a read-only label, renders only method-relevant fields, and omits the account and method selectors. Multi-account selection stays in the operator GUI. | The prompt inherited the multi-account form and its first snapshot replaced the requested account, so the user could see an empty or wrong account and a password field that was not meaningful. | G137; `REQUIREMENTS.md` §11.2; `DESIGN.md` §10.4.1 |
| D080 | Client demand overrides fair rotation, as a mix: a free upstream connection slot (within the account connection limit) runs the demanded mailbox in parallel on its own connection; with no free slot the running pass preempts the current mailbox at the next safe boundary (partial metadata kept, not recorded failed) and runs the newest demanded mailbox next. Demand is newest-first, claimed exactly once by whichever worker takes it, and registering it never blocks the client command. | Fixed rotation made the folder the user just opened wait behind a full 60-second INBOX slice and possibly a whole extra pass. Parallel-only would exceed configured connection limits; preempt-only would discard useful in-progress work whenever a slot was actually free. | G138; `REQUIREMENTS.md` §2.4, §7.5; `DESIGN.md` §8 |
| D081 | A demand that cannot obtain a parallel connection slot is requeued, not cleared. The demand worker waits briefly so the running pass can observe it, preempt, and claim the mailbox when it starts. The pass clears the claim when the mailbox finishes, fails, or is preempted. | The default account connection limit is one. The demand worker claimed the request, found no slot, and then cleared it, so the running pass never saw the demand and could not preempt. The documented no-slot fallback therefore did not work in the default configuration. | G139; `REQUIREMENTS.md` §2.4; `DESIGN.md` §8 |
| D082 | `SELECT`/`EXAMINE` waits up to ten seconds for a never-synchronized, locally empty mailbox. If synchronization still has not completed, it returns `NO [UNAVAILABLE]` with the last error. A completed empty synchronization returns `0 EXISTS`; `STATUS` never waits. | Discovery examines every mailbox and stores UIDVALIDITY before any message synchronization. A client opening such a mailbox therefore received a valid-looking `0 EXISTS`, and Claws Mail showed an empty folder even though the mailbox had never been synchronized. Deleting the client profile could not change the cached server response. | G140; `REQUIREMENTS.md` §2.4; `DESIGN.md` §8 |
| D083 | Demanded mailboxes use a ten-minute slice and fetch newest UIDs first. The pass skips a mailbox already claimed by the demand worker. SQLite keeps WAL and raises the busy timeout from five to sixty seconds. | A sixty-second demand slice stopped in the middle of an old backlog, so Claws Mail showed some Sent Items messages but not the latest. Concurrent pass and demand writes also produced `database is locked` and aborted the account pass. | G141; `REQUIREMENTS.md` §2.4; `DESIGN.md` §8 |
| D084 | CLI database and storage paths override TOML; use the explicit file or the per-user file, then the legacy pair if its database exists, otherwise the home cache pair. TOML may set the local username but never a password. | Server and operator commands must find the same database without repeating arguments. Existing database and message-store defaults stay paired. | G142; Milestone 37; `REQUIREMENTS.md` §4; `DESIGN.md` §11.1.5 |
| D085 | For G143, Secret Service or the existing prompt supplies upstream passwords on demand. No upstream password cache or automatic keyring write. | An authenticated session does not need the password again; operator-approved Secret Service storage is the only persistent password source. This supersedes D023/D066 for upstream passwords when implemented. | **Decided**; G143, milestone 38. Implementation complete (2026-12-28). One-use submission and session adoption, consent-gated Secret Service write, revocation with keyring deletion, pooled session invalidation, and post-login reporting are implemented. A live desktop Secret Service instance was not available for validation (see `GOALS.md` G143). |
| D086 | Reuse an authenticated upstream session across synchronization jobs; obtain a credential again only when opening a new connection. | The operator chose reuse to avoid prompting at every periodic job without caching the password. Sessions must obey connection limits, be discarded after protocol uncertainty, and be closed on revocation or shutdown. | **Decided**; G143, milestone 38. Implementation complete (2026-12-28). The pool serves scheduled, demanded, and lazy paths; control-plane adoption, revoke/reload invalidation, limit and endpoint changes, shutdown, cancellation, and uncertain-state disposal are implemented and tested (see `GOALS.md` G143). |

### 11.3 GOALS.md

| Goal area | Decision IDs |
|---|---|
| G1–G9 foundation, architecture, server evaluation | D001, D002, D003, D050, D051 |
| G13–G19 models, identity, consistency | D004, D005, D025, D059 |
| G20–G27 database, storage, retention | D004, D005, D064 |
| G28–G42 upstream connectivity and synchronization | D006, D011, D015, D023, D032 |
| G43–G49 caching and download policy | D028, D038, D064 |
| G50–G57 front-facing IMAP | D003, D028, D059 |
| G58–G64 offline operation | D001, D028, D060 |
| G65–G69 search | D016 |
| G70–G74 offline modifications | D018 |
| G75–G80 reliability and recovery | D013, D014, D017 |
| G81–G85 security | D011, D012, D021, D022, D023, D052, D053 |
| G93 SMTP and Outbox | D020, D034, D063 |
| G94, G110–G114 policies and CLI | D017, D018, D019, D055, D064 |
| G98–G101 service ownership and adapters | D013, D014, D058 |
| G102, G36 QRESYNC | D015 |
| G109 local TLS | D012, D033, D048 |
| G115–G116 accounts and control plane | D007, D008, D009, D010, D021, D022, D024, D025, D061, D062 |
| G117 cached-only access | D029, D036, D037, D038, D043, D044, D060 |
| G118 credential vault | D030, D031, D041, D047, D052, D057 |
| G119 dynamic authentication | D032, D039, D040, D045, D046, D054, D055, D056 |
| G120 multi-user vault | D042 (removed by G124) |
| G123 operator GUI | D065 |
| G124 single-user prompt authentication | D023, D032, D041, D045, D046, D056, D066, D067 |
| G125 dynamic authentication attention | D068 |
| G126 account namespace and hierarchy delimiters | D007, D024, D069 |
| G127 runtime authentication and client compatibility | D007, D024, D068, D070 |
| G128 mailbox visibility and prompt presentation | D071 |
| G129 per-mailbox synchronization isolation | D072 |
| G130 notification and sync diagnostics | D068, D072 |
| G131 mailbox network reconnection | D072 |
| G132 manual sync and scheduler visibility | D073 |
| G133 bounded synchronization jobs | D074 |
| G134 client-login authentication prompt and prompt UX | D075 |
| G135 lifetime synchronization notifications | D076 |
| G136 credential status feedback and reliable prompt focus | D077 |
| G137 fair mailbox synchronization and single-account prompt | D078, D079 |
| G138 client-demand mailbox synchronization | D080 |
| G139 demand survives a full connection limit | D081 |
| G140 SELECT distinguishes unsynchronized from empty | D082 |
| G141 recent messages and write contention on demand | D083 |
| G142 shared per-user CLI configuration | D084 |
| G143 one-use upstream passwords | D085, D086, D089, D090 |
| G144 Guix native GUI library discovery | D065, D087, D088 |
| G145–G151 tiered policy and control surfaces | D091, D092, D093, D094, D095, D096, D097 |
| G152 optional encrypted password retention | D098 |
| G153 positional policy CLI and global configuration editing | D099 |
| G154 demand-driven sync yields to interactive content fetch | D100 |
| G155 manage secret memory TTL through the policy CLI (deferred) | D101, D104 |
| G156 policy CLI discoverability and readable tables | D102 |
| G157 scoped policy show and global config CLI | D103 |
| G158 move secret TTL management to the global config CLI | D104 |
| G159 SMTP submission multiplexer listener | D105 |

### 11.4 IMPLEMENTATION_PLAN.md

| Plan area | Decision IDs |
|---|---|
| §2 confirmed direction | D001, D002, D003, D004, D005, D006, D050 |
| §3.5 server selection | D003, D051 |
| §16.1 active milestone registry | D007–D064 as mapped by goal and milestone |
| Milestone 11 SMTP and Outbox | D020, D034, D063 |
| Milestone 13 security | D011, D012, D021, D022, D023, D030, D031, D041, D047, D052, D053, D057 |
| Milestones 16–18 internal adapters | D013, D014, D058 |
| Milestone 20 QRESYNC | D015 |
| Milestone 21 backlog completion | D017, D018, D019, D033, D048, D055, D064 |
| Milestone 22 accounts and control plane | D007, D008, D009, D010, D021, D022, D024, D025, D061, D062 |
| Milestone 23 cached-only access | D029, D036, D037, D038, D043, D044, D060 |
| Milestone 24 vault and authentication | D030, D031, D032, D039, D040, D041, D045, D046, D047, D052, D054, D057 |
| Milestone 25 multi-user vault | D042 (removed by G124) |
| Milestone 26 operator GUI | D065 |
| Milestone 27 single-user prompt authentication | D023, D032, D041, D045, D046, D056, D066, D067 |
| Milestone 28 dynamic authentication attention | D068 |
| Milestone 29 runtime authentication and client compatibility | D007, D024, D068, D070 |
| Milestone 30 mailbox visibility, reconnection, and runtime diagnostics | D068, D071, D072, D073 |
| Milestone 31 bounded jobs, login prompting, lifetime notifications, and status feedback | D074, D075, D076, D077 |
| Milestone 32 fair mailbox scheduling and single-account prompt | D078, D079 |
| Milestone 33 client-demand mailbox synchronization | D080 |
| Milestone 34 demand fallback at the connection limit | D081 |
| Milestone 35 SELECT distinguishes unsynchronized from empty | D082 |
| Milestone 36 demand freshness and SQLite write contention | D083 |
| Milestone 37 per-user CLI configuration | D084 |
| Milestone 38 one-use upstream passwords | D085, D086, D089, D090 |
| Milestone 39 Guix native GUI library discovery | D065, D087, D088 |
| Milestone 40 tiered sync policy, interactive priority, and policy control | D091, D092, D093, D094, D095, D096, D097 |
| Milestone 41 optional encrypted password retention | D098 |

### 11.5 Process and overview documents

| Document | Decision IDs |
|---|---|
| `AGENTS.md` | D001, D003, D011, D012, D013, D021, D022, D023, D026, D027, D030, D031, D041, D047, D052, D053, D057, D058, D059, D091, D092, D093, D094, D095, D096 |
| `WORKFLOW.md` | D027 |
| `README.md` | D001, D003, D007, D008, D011, D012, D019, D020, D021, D023, D028, D030, D031, D032, D033, D034, D036, D037, D038, D039, D040, D041, D042, D043, D044, D045, D046, D047, D048, D050, D051, D052, D053, D054, D056, D057, D064, D065, D091, D092, D093, D094, D095, D096, D097, D098 |
| `CHANGELOG.md` | D001, D003, D007, D008, D011, D012, D019, D020, D021, D064, D065, D068, D069, D070, D071, D091, D092, D093, D094, D095, D096, D097, D098 |
