# WORKFLOW.md — Development Workflow

**Document type:** Development workflow
**Project:** imapcacheproxy

This document defines how work is requested, planned, implemented, validated,
and delivered. `AGENTS.md` defers to this file for the day-to-day workflow.
`REQUIREMENTS.md`, `DESIGN.md`, `IMPLEMENTATION_PLAN.md`, and `GOALS.md` remain authoritative for *what*
to build, *how* to build it, and *what remains*.

## 1. Principles

- **Documentation first.** A feature is not started until its requirement,
  design, and goal are recorded.
- **One coherent unit of work.** Implement one relevant goal, or a small set of
  closely related goals, per branch.
- **Branch isolation.** Feature work happens on a branch created from
  `agent/master`, not directly on `agent/master`.
- **Security first.** Security-sensitive changes follow `AGENTS.md` §8 and are
  reviewed before implementation.
- **Honest status.** Never mark a goal complete while tests fail or work is
  partial.

## 2. Step 1 — Capture the feature request in documentation

For any feature request, update the documentation **before** writing code:

1. **`REQUIREMENTS.md`** — add or amend the requirement that describes the
   requested behavior. Keep requirement wording testable.
2. **`DESIGN.md`** — update the architecture: affected subsystems, interfaces,
   data formats, key handling, and security implications. If the change affects
   the key hierarchy, vault format, cryptography, or authentication wrapping,
   follow the change-control process in `AGENTS.md` §8 first.
3. **`IMPLEMENTATION_PLAN.md`** — update the implementation plan if requested
   behaviour include it.
4. **`GOALS.md`** — add the new goal(s) with a stable `G<n>` ID, detail, and
   status `⬜ Not achieved` (or `🟡 Partial` if some work exists). Link the goal
   to the requirement/design sections it implements. Never renumber existing
   goals; append new ones.

Commit these documentation changes to `agent/master` before branching, so the
new goal is visible to every branch and to future agents.

If the request is ambiguous, or the change is security-sensitive, stop and ask
before making assumptions.

## 3. Step 2 — Select the incomplete goal(s)

- Pick the relevant `⬜` or `🟡` goal(s) from `GOALS.md`.
- Do not bundle unrelated goals into one branch.
- If no existing goal matches the request, return to Step 1 and record one.
- Note the goal ID(s); they will appear in the branch name and commit message.

## 4. Step 3 — Create a branch from `agent/master`

Start from an up-to-date `agent/master`:

```sh
git switch agent/master
git pull --ff-only
git switch -c feature/G<id>-<short-slug>
```

Naming conventions:

| Prefix | Use |
|---|---|
| `feature/G<id>-<slug>` | New capability, e.g. `feature/G28-fingerprint-provider` |
| `fix/<slug>` | Bug fix with no dedicated goal, e.g. `fix/socket-cleanup` |
| `docs/<slug>` | Documentation-only change |
| `security/<slug>` | Security hardening or review follow-up |

Do not reuse a branch for unrelated work. Do not force-push a shared branch.

## 5. Step 4 — Implement

- Make focused changes that satisfy the recorded requirement and design.
- Add or update tests alongside the implementation.
- Preserve existing functionality unless the change intentionally replaces it.
- Follow the module boundaries and security rules in `AGENTS.md`.
- Avoid unrelated refactoring.

## 6. Step 5 — Validate

Run the applicable checks and report actual results:

```sh
cargo fmt --check
cargo check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

Run additional security and integration tests where applicable. Do not claim a
check passed unless it was executed successfully. If the toolchain is
unavailable, say so explicitly.

## 7. Step 6 — Update status and documentation

Before committing the final state:

1. Update `GOALS.md` for every affected goal:
   - Set the status to `✅ Achieved` or `🟡 Partial`.
   - Add or update **Implementation**, **Tests**, and **Commit** details (files,
     symbols, test names, commit hash).
   - If a goal is only partially done, leave it `🟡` and state what remains.
2. Update `REQUIREMENTS.md`, `DESIGN.md`, `IMPLEMENTATION_PLAN.md` and `README.md` if the change altered
   behavior, interfaces, dependencies, formats, or usage.
3. Do not leave documentation claiming more than the implementation delivers.

If the commit hash is not yet known, make the implementation commit first, then
record its hash in `GOALS.md` and either amend the branch commit (if not yet
pushed) or add a follow-up documentation commit.

## 8. Step 7 — Commit and push

Commit the implementation and documentation with a message that references the
goal ID(s):

```text
<type>(<scope>): <short summary>

Implements G<id>[, G<id>...].
<what changed and why>

Co-authored-by: openhands <openhands@all-hands.dev>
```

Then push the branch:

```sh
git push -u origin <branch>
```

Do not push directly to `agent/master` for feature work.

## 9. Step 8 — Merge or hand off

After the branch is pushed and checks pass:

- **If authorized**, merge into `agent/master`:

  ```sh
  git switch agent/master
  git pull --ff-only
  git merge --no-ff <branch>
  git push origin agent/master
  ```

- **Otherwise**, ask the user to review and merge the branch. Do not merge
  unreviewed security-sensitive changes.

Delete the feature branch only after a successful merge and with the user's
agreement.

## 10. Exceptions

- **Documentation-only changes** (for example this file) may be committed
  directly to `agent/master`.
- **Security-sensitive changes** still use a branch and must follow
  `AGENTS.md` §8; obtain approval before implementing a changed cryptographic
  construction or on-disk format.
- **Emergency fixes** may use `fix/` or `security/` branches but must still be
  validated and pushed before merging.

## 11. Checklist

- [ ] `REQUIREMENTS.md` updated for the request.
- [ ] `DESIGN.md` updated for the architecture and security impact.
- [ ] `IMPLEMENTATION_PLAN.md` updated for the request.
- [ ] `GOALS.md` has new or updated goal(s), initially marked incomplete.
- [ ] Branch created from an up-to-date `agent/master`.
- [ ] Implementation and tests complete.
- [ ] `cargo fmt --check`, `cargo check`, `cargo clippy`, and `cargo test` pass.
- [ ] `GOALS.md` status and implementation details updated.
- [ ] Branch committed and pushed.
- [ ] Merged into `agent/master` if authorized, otherwise handed off to the user.
