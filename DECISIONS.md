# imapcacheproxy — Decision Register

**Document type:** Decision register
**Project:** imapcacheproxy
**Status:** Living document
**Last updated:** 2026-12-15

This register records material project decisions and their current state. It is
a supporting record. `REQUIREMENTS.md`, `DESIGN.md`, `IMPLEMENTATION_PLAN.md`,
and `GOALS.md` remain authoritative for required behavior, architecture,
implementation order, and progress.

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
| 23 — Cached-Only Account Access | G117 | 🟡 Partial | D036, D037, D038, D043, D044 |
| 24 — Credential Vault and Dynamic Authentication | G118 | ⬜ Not achieved | D030, D031, D041, D047 |
| 24 — Credential Vault and Dynamic Authentication | G119 | ⬜ Not achieved | D032, D039, D040, D045, D046 |
| 25 — Multi-User Vault Access | G120 | ⬜ Not achieved | D042 |

All milestones before 23 are complete according to `GOALS.md` and
`IMPLEMENTATION_PLAN.md` §16. Milestone 22 (G115, G116) is complete.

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
| D023 | Credentials are supplied through environment variables in the current implementation; the encrypted vault is the planned replacement. | Environment injection works with current deployment and avoids plaintext database columns. | G82, G118 |
| D024 | Account UUIDs are preserved across TOML import and re-add; missing UUIDs are generated once. | Re-import must reattach data instead of creating a new account identity. | G115 |
| D025 | Account lifecycle values are `active`, `pending_auth`, `disabled`, `cached_only`, and `error`. | The lifecycle must be explicit so synchronization, authentication, and serving can make separate decisions. | G115, G117 |
| D026 | The project does not invent crate APIs; external APIs and feature flags are verified before use. | Prevents false assumptions about libraries and keeps the build reproducible. | `AGENTS.md` §3.4, §10 |
| D027 | One goal per branch and commit is the default delivery rule. Coupled goals require an explicit documented exception. | Keeps review and rollback scoped. | `WORKFLOW.md` |
| D028 | A cache miss must never be reported as a nonexistent message. | The local cache is incomplete by design; `NO [UNAVAILABLE]` is the current response. | G61, G117; `src/server/session.rs` |

## 6. Partially decided

| ID | Settled part | Open part | Links |
|---|---|---|---|
| D029 | Account removal retains data as `cached_only`; purge is explicit; lifecycle and per-account opt-in columns exist. | Global serving permission, read-only enforcement, upstream isolation, cache-miss behavior, and reporting. | G117, Milestone 23 |
| D030 | Envelope encryption is the intended vault shape: per-account data key wrapped by a passphrase-derived key; Argon2id and an AEAD are required. | Exact AEAD, KDF parameters, serialized format, key-version encoding, rotation procedure, and failure semantics. | G118, Milestone 24 |
| D031 | The vault must support locked and unlocked server states, and the passphrase must be separate from the local IMAP password. | Unlock channel details, locked-mode command surface, retry/lockout policy, and operator UX. | G118, Milestone 24 |
| D032 | Upstream authentication currently uses the IMAP `LOGIN` command with a password from the credential provider. | Capability-based SASL selection, OAuth, client certificates, and runtime authentication state. | G30, G119, Milestone 24 |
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
| D041 | Vault unlock channels. | Terminal prompt; inherited file descriptor; protected secret file; all three. | Support all three, with no passphrase in argv or logs. | G118, Milestone 24 |
| D042 | Multi-user vault key wrapping. | Per-user wrapped account keys; shared data key; group keys. | Per-user wrapping with explicit per-account authorization and revocation. | G120, Milestone 25 |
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
| D045 | OAuth provider matrix and flow. | The project has not named required providers, redirect constraints, or device-code support. | Operator | G119, Milestone 24 |
| D046 | Client-certificate private-key storage. | Depends on target platforms, OS key-store availability, and whether keys may leave the host. | Operator / platform owner | G119, Milestone 24 |
| D047 | Vault KDF cost parameters. | Requires a target hardware profile, latency budget, and security review. | Operator / security review | G118, Milestone 24 |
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
| D055 | Reusing `--auth` for both authentication timing and mechanism. | `--auth now|later` already exists; overloading it would be ambiguous and break automation. | A versioned CLI migration replaces the flag. | G119 |
| D056 | Passing passwords or tokens in command-line arguments. | Process arguments are visible to other local users and commonly logged. | Never. | G119 |
| D057 | Implementing cryptographic primitives or constructions in-house. | Violates `AGENTS.md` §8; established libraries and reviewed constructions are required. | Never. | G118; `AGENTS.md` §8 |
| D058 | Letting an external synchronizer access mailbox tables or message files directly. | Breaks the M1-service ownership boundary and risks corruption and policy bypass. | Never without a new architecture decision. | G98, G99, G100, G101 |
| D059 | Treating IMAP sequence numbers as persistent message identity. | Sequence numbers are session-transient and change after expunge or renumbering. | Never. | G16; `AGENTS.md` §6.1 |
| D060 | Reporting an uncached message as nonexistent. | The local cache is incomplete; a cache miss is not a deletion. | Never. | G61, G117, D038 |
| D061 | Legacy top-level account flags and `--accounts-file` as the account source of truth. | The database is authoritative; duplicate configuration sources caused ambiguity. | Never; import is the migration path. | G115 |
| D062 | Requiring a server restart for account lifecycle changes. | The control plane exists specifically to apply changes at runtime. | Never for supported account operations. | G116 |
| D063 | Automatic movement of submitted Outbox mail into Sent. | The current product contract leaves Sent placement to the client or a future explicit policy. | A Sent-mail policy is specified and tested. | G93 |

## 10. Open questions for the operator

1. Is cached-only serving required at all, and if so, should it be disabled by
   default? (D036, D044)
2. Which OAuth providers and flow must G119 support? (D045)
3. Which platforms and OS key stores must client-certificate authentication
   support? (D046)
4. What hardware and latency budget should set the vault KDF parameters? (D047)
5. Should local IMAP TLS become mandatory in any deployment profile? (D048)
6. Is PostgreSQL or MySQL support required? (D049)
7. Should `--security auto` and `--auth-method auto` be added together, or
   should mechanism selection wait until explicit security modes are settled?
   (D039, D040)
