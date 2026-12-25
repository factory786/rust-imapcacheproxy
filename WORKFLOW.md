# WORKFLOW.md — Development Workflow

**Document type:** Development workflow
**Project:** imapcacheproxy

This document defines how work is requested, planned, implemented, validated,
and delivered. `AGENTS.md` defers to this file for the day-to-day workflow.
`REQUIREMENTS.md`, `DESIGN.md`, `IMPLEMENTATION_PLAN.md`, and `GOALS.md` remain
authoritative for *what* to build, *how* to build it, and *what remains*.

Material delivery decisions are tracked in `DECISIONS.md`; the reverse index for
this document is `DECISIONS.md` §11.5. The branch and delivery rule is D027.

## Modes

The project supports four development modes. All are bound by `AGENTS.md`.

| Mode | Use | Scope | Merge authority |
|---|---|---|---|
| **Interactive Mode** (default) | A human requests a feature, fix, or review and reviews each result. | One coherent unit of work. | Explicit approval before merging. |
| **Bulk Goal Stack Mode** | An operator asks the agent to work through required goals until a milestone is reached. | One milestone. | Pre-authorized for validated, non-security-sensitive goal branches. |
| **Milestone Mode** | An operator asks the agent to plan and implement the next milestone. The agent asks material questions first. | One milestone, planned with operator input. | Pre-authorized for validated, non-security-sensitive goal branches within that milestone. |
| **Bulk Milestone Stack Mode** | An operator asks the agent to implement all remaining milestones. | All milestones, one at a time. | Pre-authorized per milestone under Milestone Mode. |

### Mode relationships

- **Milestone Mode** is the planning and authorization wrapper for one
  milestone. It asks the operator the material questions, records the answers,
  then executes the milestone through **Bulk Goal Stack Mode**.
- **Bulk Milestone Stack Mode** repeats **Milestone Mode** for each remaining
  milestone in order. It does not bypass the per-milestone questions or stop
  conditions.

### Decision register

Material decisions are recorded in `DECISIONS.md` with a stable `D<n>` ID and
one status: decided, partially decided, undecided, cannot decide, or ruled out.
Each entry links the affected goal or milestone and records the rationale,
evidence, and revisit condition.

Record a decision before relying on it. Update the register when a decision
changes, and keep its §11 document cross-reference in sync when a requirement,
design, plan, or goal section is added, moved, or removed. Do not record secrets
or message content. The register is a supporting record; `REQUIREMENTS.md`,
`DESIGN.md`, `IMPLEMENTATION_PLAN.md`, and `GOALS.md` remain authoritative.

### Non-negotiable mode gates

These gates apply even when the operator invokes a bulk mode. They exist because
a bulk-mode invocation describes *scope*, not the answers to the per-milestone
planning questions.

1. **Bulk Milestone Stack Mode is a loop of Milestone Mode.** It is not a
   synonym for Bulk Goal Stack Mode and it is not a blanket authorization to
   start implementing.
2. **The original mode request is not an answer to M3.** Wording such as
   "implement all remaining milestones" authorizes the run, but does not answer
   the milestone questions and does not delegate those answers to the agent.
   Only an explicit operator response such as "use your recommendations" or
   "proceed with those decisions" delegates a decision.
3. **Hard stop before implementation.** Before creating an implementation
   branch or changing implementation code for a milestone, the agent MUST:
   - select exactly one milestone from the canonical registry in
     `IMPLEMENTATION_PLAN.md` §16, skipping milestones marked Deferred;
   - study the current state as required by M2;
   - send the complete M3 question batch and stop;
   - receive operator answers or an explicit delegation; and
   - write the answers into the milestone decision log in
     `IMPLEMENTATION_PLAN.md` §16.2.
4. **No material questions is still a checkpoint.** If the agent believes no
   material questions remain, it MUST send a kickoff message that states the
   selected milestone, exit condition, scope, recommended decisions, and that
   no material questions remain, then request authorization to proceed. It must
   not infer authorization from the original mode request.
5. **One goal per branch and commit.** A milestone is not a branch. Create one
   implementation branch and one implementation commit per selected goal. Do
   not bundle multiple goals into one branch or one commit. If goals cannot be
   separated safely, stop and ask how to split them.
6. **No milestone skipping.** Never start a later non-deferred milestone while
   an earlier non-deferred milestone is incomplete. A deferred milestone is
   skipped only because the documentation marks it deferred, not because the
   agent finds it inconvenient.
7. **GOALS.md area numbers are not milestone numbers.** Use the milestone
   registry and explicit goal-ID mapping in `IMPLEMENTATION_PLAN.md` §16. A
   milestone has one or more required goals; each required goal belongs to
   exactly one milestone. A goal not listed in the registry is backlog and
   cannot be selected until the operator assigns it to a milestone. Do not
   invent a milestone from a `GOALS.md` heading or renumber a milestone to
   match a goal area.
8. **Documentation conflicts stop the run.** If `WORKFLOW.md`,
   `IMPLEMENTATION_PLAN.md`, and `GOALS.md` disagree about milestone scope,
   status, or order, stop and reconcile the documents before implementation.
9. **Clean worktree.** Preserve or finish unrelated work before starting a
   milestone. Do not mix pre-existing uncommitted changes into milestone
   branches.
10. **A partial goal keeps its milestone incomplete.** A milestone is complete
    only when every required goal mapped to it in the §16 registry is
    `✅ Achieved`, or is explicitly marked `⏸️ Deferred` by the authoritative
    documentation. A `🟡 Partial` goal keeps the milestone partial. Do not
    advance to the next milestone while an earlier non-deferred milestone has a
    `🟡` or `⬜` goal. Finish the partial goal first, or stop and ask whether to
    defer it.

11. **M1-service owns mailbox data.** Only M1-service may access the metadata
    database or message store. The front-facing server and S1 use the typed
    M1-service API. S1 production code must not import `Database` or
    `MessageStore` for mailbox data access. Remote-state application and client
    mutation must remain distinct operations, and a client mutation plus its
    outbound queue enqueue must be atomic.

12. **The M1-service contract stays transport-neutral.** Contract operations
    must use owned request and response types, not `Database`, `MessageStore`,
    SeaORM entities, or filesystem handles. Future custom IMAP synchronization
    extensions, internal RPC, and event-log adapters must map to the same
    operations. Do not put transport-specific behavior or mailbox policy in an
    adapter. Every adapter requires an external synchronizer that owns upstream
    connections and scheduling. A custom synchronization extension must not be
    enabled on the public client listener by default.

### Goal and milestone restructuring during implementation

Documentation is not frozen while code is being written. If implementation
reveals that goals or milestones are missing, mis-scoped, duplicated, obsolete,
or assigned to the wrong milestone, the agent MUST amend the authoritative
documents before continuing, then act according to the amended documents.

This authority is part of goal implementation. It is not a separate mode and
applies in Interactive, Bulk Goal Stack, Milestone, and Bulk Milestone Stack
modes.

Allowed changes:

| Change | Required documentation |
|---|---|
| Add a goal | Append the next unused stable `G<n>` ID in `GOALS.md`; assign it to exactly one milestone in `IMPLEMENTATION_PLAN.md` §16.1. |
| Edit a goal | Keep the same ID; update its description, acceptance criteria, status, and evidence in `GOALS.md`; update the milestone mapping if scope changed. |
| Delete or retire a goal | Prefer `⏸️ Deferred` or `⛔ Blocked` when evidence exists. If the goal is truly duplicate or erroneous, remove it and record the removed ID, date, and reason in the milestone decision log. Never reuse the ID. |
| Add a milestone | Use the next unused milestone number; add its scope, exit condition, required goal IDs, and registry row. Append it to the execution order unless the operator explicitly approves inserting it earlier. |
| Remove a milestone | Move or explicitly defer every required goal first. Record where each goal went and why the milestone was removed. Never delete goals silently. |
| Move a goal across milestones | Update the goal's single registry assignment, preserve its status and evidence, and record the reason. A goal must not remain in two milestones. |

Rules:

1. `GOALS.md` owns goal definitions, status, and evidence.
   `IMPLEMENTATION_PLAN.md` §16 owns milestone order, scope, exit conditions,
   and the goal-to-milestone mapping.
2. Keep existing goal and milestone IDs stable. Do not renumber or reuse them.
3. A required goal belongs to exactly one milestone. Unassigned goals are
   backlog and cannot be selected by a bulk run.
4. A `🟡 Partial` required goal keeps its milestone incomplete unless the
   operator explicitly defers it.
5. Mechanical consistency fixes may proceed without a new approval, but must be
   recorded. Changing the selected milestone's scope or order, deleting an
   implemented goal, or deferring a required goal requires explicit operator
   approval.
6. Update every affected document, not only `GOALS.md` and
   `IMPLEMENTATION_PLAN.md`. This includes `REQUIREMENTS.md`, `DESIGN.md`,
   `README.md`, and `CHANGELOG.md` when behavior, architecture, or usage changes.
7. Record structural changes in the milestone decision log in
   `IMPLEMENTATION_PLAN.md` §16.2.
8. Re-read the amended registry before creating a branch. Branch and goal
   selection MUST use the amended documentation, not the pre-amendment plan.

### Selecting a mode

- Start in **Interactive Mode** unless the operator explicitly invokes another
  mode.
- Use **Bulk Goal Stack Mode** for wording such as "bulk mode", "goal stack
  mode", "batch mode", or "work through the goal stack".
- Use **Milestone Mode** for wording such as "milestone mode", "next
  milestone", "plan the next milestone", or "implement this milestone".
- Use **Bulk Milestone Stack Mode** for wording such as "all milestones",
  "bulk milestone stack mode", or "implement every milestone".
- If several modes match, use the most specific one. If the intended mode is
  still ambiguous, ask before starting.
- A bulk-mode run ends when its stop conditions are met (B5, M5, or S3),
  after which the agent reports and returns to Interactive Mode.
- If a request is ambiguous or security-sensitive, pause and ask, regardless of
  mode.
- Mode selection never overrides `AGENTS.md` §8 (security), §9 (testing), or
  the documentation authority described above.

## INTERACTIVE MODE

Interactive Mode is the default human-in-the-loop workflow. It applies to a
single feature request or a small set of closely related goals.

### 1. Principles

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

### 2. Step 1 — Capture the feature request in documentation

For any feature request, update the documentation **before** writing code:

1. **`REQUIREMENTS.md`** — add or amend the requirement that describes the
   requested behavior. Keep requirement wording testable.
2. **`DESIGN.md`** — update the architecture: affected subsystems, interfaces,
   data formats, key handling, and security implications. If the change affects
   secret handling, credential persistence, cryptography, or authentication
   wrapping, follow the change-control process in `AGENTS.md` §8 first.
3. **`IMPLEMENTATION_PLAN.md`** — update the implementation plan if requested
   behaviour include it.
4. **`GOALS.md`** — add the new goal(s) with a stable `G<n>` ID, detail, and
   status `⬜ Not achieved` (or `🟡 Partial` if some work exists). Link the goal
   to the requirement/design sections it implements. Never renumber existing
   goals; append new ones.
5. **`DECISIONS.md`** — record any material decision, open question, blocker, or
   ruled-out option introduced by the request. Link it to the goal or
   milestone.

Commit these documentation changes to `agent/master` before branching, so the
new goal is visible to every branch and to future agents.

If the request is ambiguous, or the change is security-sensitive, stop and ask
before making assumptions.

### 3. Step 2 — Select the incomplete goal(s)

- Pick the relevant `⬜` or `🟡` goal(s) from `GOALS.md`.
- Do not bundle unrelated goals into one branch.
- If no existing goal matches the request, return to Step 1 and record one.
- Note the goal ID(s); they will appear in the branch name and commit message.

### 4. Step 3 — Create a branch from `agent/master`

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

### 5. Step 4 — Implement

- Make focused changes that satisfy the recorded requirement and design.
- Add or update tests alongside the implementation.
- Preserve existing functionality unless the change intentionally replaces it.
- Follow the module boundaries and security rules in `AGENTS.md`.
- Avoid unrelated refactoring.

### 6. Step 5 — Validate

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

### 7. Step 6 — Update status and documentation

Before committing the final state:

1. Update `GOALS.md` for every affected goal:
   - Set the status to `✅ Achieved` or `🟡 Partial`.
   - Add or update **Implementation**, **Tests**, and **Commit** details (files,
     symbols, test names, commit hash).
   - If a goal is only partially done, leave it `🟡` and state what remains.
2. Update `REQUIREMENTS.md`, `DESIGN.md`, `IMPLEMENTATION_PLAN.md` and `README.md` if the change altered
   behavior, interfaces, dependencies, formats, or usage.
3. Do not leave documentation claiming more than the implementation delivers.
4. If required, add, insert, or delete milestones in `IMPLEMENTATION_PLAN.md`.

If the commit hash is not yet known, make the implementation commit first, then
record its hash in `GOALS.md` and either amend the branch commit (if not yet
pushed) or add a follow-up documentation commit.

### 8. Step 7 — Commit and push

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

### 9. Step 8 — Merge or hand off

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

### 10. Exceptions

- **Documentation-only changes** (for example this file) may be committed
  directly to `agent/master`.
- **Security-sensitive changes** still use a branch and must follow
  `AGENTS.md` §8; obtain approval before implementing a changed cryptographic
  construction or on-disk format.
- **Emergency fixes** may use `fix/` or `security/` branches but must still be
  validated and pushed before merging.

### 11. Interactive-mode checklist

- [ ] `REQUIREMENTS.md` updated for the request.
- [ ] `DESIGN.md` updated for the architecture and security impact.
- [ ] `IMPLEMENTATION_PLAN.md` updated for the request.
- [ ] `GOALS.md` has new or updated goal(s), initially marked incomplete.
- [ ] Branch created from an up-to-date `agent/master`.
- [ ] Implementation and tests complete.
- [ ] `cargo fmt --check`, `cargo check`, `cargo clippy`, and `cargo test` pass.
- [ ] `GOALS.md` status and implementation details updated.
- [ ] Goal and milestone structure reconciled in `GOALS.md` and
      `IMPLEMENTATION_PLAN.md` §16 if the work required adding, editing,
      deleting, moving, or reassigning goals or milestones.
- [ ] Branch committed and pushed.
- [ ] Merged into `agent/master` if authorized, otherwise handed off to the user.

## BULK GOAL STACK MODE

Bulk Goal Stack Mode is an explicit opt-in workflow for advancing the project
through a sequence of required foundation goals without waiting for a human
between iterations.

### B1. Authorization and scope

Invoking this mode authorizes the agent to:

- create one implementation branch per selected goal;
- merge each validated branch into `agent/master`;
- push the merged `agent/master`;
- pull the latest `agent/master` and continue with the next goal.

The agent selects each goal itself; the operator does not need to name every
goal individually. At the start of the run, state the selected mode, milestone,
and first goal.

The run targets one **milestone** at a time. A milestone is one of the
numbered milestones defined in `IMPLEMENTATION_PLAN.md` §16, including its exit
condition. "Significant milestone" in an operator request means the current
milestone's exit condition has been met.

This authorization does **not** cover:

- security-sensitive changes that require approval under `AGENTS.md` §8.2;
- ambiguous requirements or missing architectural decisions;
- force-pushing `agent/master` or rewriting shared history;
- deleting branches or data without explicit approval.

Those cases pause the run and require operator input.

### B2. Goal selection

Start with the selected milestone. For a standalone Bulk Goal Stack Mode run,
the selected milestone is the earliest incomplete, non-deferred milestone in
the `IMPLEMENTATION_PLAN.md` §16 registry. Within that milestone:

1. Prefer actionable `🟡 Partial` goals, so half-finished work is closed first.
2. Then choose `⬜ Not achieved` goals whose dependencies are satisfied.
3. Prefer base/foundation goals (`GOALS.md` Areas 1–4) that unblock other goals.
4. Use the lowest `G<n>` ID as a stable tie-breaker.
5. Skip `⛔ Blocked`, `⏸️ Deferred`, and goals outside the current milestone.

"Actionable" means the goal has a recorded requirement, no unresolved design
question, and no dependency on an incomplete goal outside the current
milestone.

If no goal is actionable:

- if every required goal mapped to the milestone is `✅ Achieved` or explicitly
  deferred and the exit criteria are met, treat the milestone as complete and
  move to the next non-deferred milestone;
- otherwise stop and report the blocker. A `🟡` goal is not a completed
  milestone.

Select exactly one goal per iteration. Record the selection rationale in the
iteration report and the commit message. Do not combine multiple goals in one
branch or one commit; a milestone is not a branch. Do not leave a `🟡` goal
behind and advance to the next milestone; the milestone remains incomplete
until that goal is achieved or explicitly deferred by the operator.

### B3. Iteration loop

For each selected goal:

1. **Preflight.** Ensure a clean worktree and a current `agent/master`:

   ```sh
   git status --short
   git switch agent/master
   git pull --ff-only
   ```

   Stop if the worktree is not clean.

2. **Confirm the goal.** Follow Interactive Mode Steps 1–2 as needed. If the
   goal is already recorded and fully specified, no new documentation is
   required. If Step 1 adds or amends documentation, commit it directly to
   `agent/master` as allowed by Interactive Mode §10, then pull again.
3. **Branch.** Follow Interactive Mode Step 3 from the updated
   `agent/master`, using `feature/G<id>-<slug>`.
4. **Implement.** Follow Interactive Mode Step 4.
5. **Validate.** Follow Interactive Mode Step 5. Do not merge on failure.
6. **Update status.** Follow Interactive Mode Step 6. Set `✅` only when the
   goal is fully delivered and tested; otherwise leave it `🟡` and state what
   remains.
7. **Commit.** Follow Interactive Mode Step 7. Reference the goal ID.
8. **Merge and sync.** Follow B4.
9. **Report.** Record the goal, branch, commit, validation results, and
   remaining work.

Then repeat from step 1 for the next selected goal until a stop condition in
B5 is reached.

### B4. Merge and synchronization

After the branch is pushed and validation passes:

```sh
git switch agent/master
git pull --ff-only
git merge --no-ff feature/G<id>-<slug>
git push origin agent/master
git pull --ff-only
```

Rules:

- If `agent/master` moved since the branch was created, rebase the branch onto
  the latest `agent/master`, resolve conflicts, and re-run the full validation
  suite before merging.
- If conflicts cannot be resolved safely, stop and report.
- Do not force-push `agent/master`.
- Do not merge a branch whose validation failed.
- Do not merge a goal that is still `🟡` unless the partial result is
  independently useful, documented as partial, and does not break the build.
  Prefer completing the goal first.
- Leave the feature branch in place by default. Delete it only if the operator
  authorized cleanup.
- After pushing, verify that `agent/master` builds and all tests pass. If the
  post-merge verification fails, revert the merge commit, push the revert, and
  stop.

### B5. Stop conditions

Stop the run and report when any of the following occurs:

- every required goal mapped to the current milestone is `✅ Achieved`, or is
  explicitly deferred by the operator, and the milestone exit condition is met;
- no actionable goal remains in the current milestone;
- a goal is blocked by an external dependency, missing decision, or
  unresolvable conflict;
- a security-sensitive change requires approval under `AGENTS.md` §8.2;
- validation fails and cannot be fixed without changing the goal's scope;
- the operator-specified iteration or time limit is reached;
- the repository state contradicts the documentation.

The default limit for a standalone Bulk Goal Stack Mode run is one milestone.
Bulk Milestone Stack Mode defaults to all remaining non-deferred milestones;
the operator may set a smaller limit when invoking the mode.

Do not skip a failed goal and continue as if it were complete.

### B6. Run report

At the end of the run, report:

- starting and ending milestone;
- every goal attempted, with final status and commit hash;
- validation commands and actual results;
- branches merged into `agent/master`;
- blocked, partial, or reverted goals and why;
- documentation updated, including `DECISIONS.md` entries for material
  decisions, blockers, and ruled-out options;
- the next recommended goal or milestone.

### B7. Bulk-mode checklist

- [ ] Bulk mode explicitly selected by the operator.
- [ ] One milestone in scope.
- [ ] Goal selected from `GOALS.md` with documented rationale.
- [ ] No earlier non-deferred milestone has a `🟡` or `⬜` required goal.
- [ ] Exactly one goal is in the branch and commit.
- [ ] Branch created from current `agent/master`.
- [ ] Implementation and tests complete.
- [ ] Full validation suite passes.
- [ ] `GOALS.md`, `DECISIONS.md`, and affected docs updated.
- [ ] Goal and milestone structure reconciled; structural changes recorded in
      `IMPLEMENTATION_PLAN.md` §16.2 before the branch.
- [ ] Commit references the goal ID.
- [ ] Branch merged into `agent/master` and pushed.
- [ ] Post-merge build and tests verified.
- [ ] Run report written.


## MILESTONE MODE

Milestone Mode is the operator-guided planning workflow for one milestone. It
does not replace Bulk Goal Stack Mode; it supplies the scope, decisions, and
authorization that Bulk Goal Stack Mode needs.

### M1. Scope and authorization

Invoking Milestone Mode authorizes the agent to:

- study the current repository state and select the earliest incomplete,
  non-deferred milestone from the §16 registry, or confirm the
  operator-selected milestone;
- ask the operator every material question needed to implement that milestone;
- record the answers in the authoritative documents;
- implement all goals in that milestone through Bulk Goal Stack Mode;
- merge and push each validated, non-security-sensitive goal branch under B4.

It does not authorize work outside the selected milestone, changes to
security-sensitive designs without approval under `AGENTS.md` §8.2, or
force-pushing shared history.

### M2. Study the current state

Before asking questions, inspect:

1. `GOALS.md` status, evidence, and blocked or partial goals.
2. `IMPLEMENTATION_PLAN.md` §16 milestone registry, definition, exit
   condition, and `GOALS.md` mapping. If the operator named a milestone, use
   it; otherwise select the earliest incomplete, non-deferred milestone.
3. `REQUIREMENTS.md`, `DESIGN.md`, and `README.md` for affected behavior.
4. Current `agent/master`, open branches, and validation status.
5. Any unresolved decisions recorded in the repository.

Do not ask questions whose answers are already recorded in these documents.
Do not silently resolve a documented conflict.

### M3. Ask all material questions

Ask every material question in one batch before implementation starts. This is
a hard stop: do not create a branch, edit implementation code, or merge
anything for the milestone until the operator answers or explicitly delegates
the decisions.

The initial request that invoked the mode is not an answer and is not a
delegation. "Implement all remaining milestones" selects Bulk Milestone Stack
Mode; it does not answer these questions.

For each question:

- state why the answer affects architecture, scope, security, or validation;
- provide a recommended answer and a short rationale;
- identify the consequence of choosing a different answer;
- distinguish required decisions from optional preferences.

Cover at least:

- the selected milestone and whether any listed goal should be deferred;
- the goal-to-milestone assignment, including whether any goal should be
  reassigned, split, or left as backlog;
- unresolved requirements or design choices;
- security-sensitive changes requiring approval;
- dependency, compatibility, migration, or data-retention constraints;
- acceptance criteria and validation commands;
- how to treat partially implemented goals;
- the iteration or time limit for this run.

Use this kickoff structure:

```text
Milestone: <number and name from IMPLEMENTATION_PLAN.md §16>
Exit condition: <quoted exit condition>
Current status: <complete, partial, or not started, with evidence>

Recommended scope:
- <goal IDs and recommended order>

Questions:
1. <question>
   Recommendation: <answer and rationale>
   If you choose differently: <scope, risk, or validation consequence>
...

Please answer each item, or reply "use your recommendations".
```

If no material questions remain, send the same structure with
"No material questions remain" and a request for authorization to proceed.

Do not begin implementation until the operator answers, or explicitly delegates
a decision to the agent. Record the answers in the milestone decision log in
`IMPLEMENTATION_PLAN.md` §16.2 before creating implementation branches. Do not
reuse answers from a previous milestone when scope, risks, or requirements
differ.

### M4. Execute the milestone

After the answers are recorded:

1. State the selected milestone, its exit condition, and the first goal.
2. Follow **Bulk Goal Stack Mode** B1–B7 for the selected milestone.
3. Select goals only from that milestone.
4. Re-check the milestone exit condition and every mapped goal status after
   each goal. A `🟡` goal keeps the milestone incomplete.
5. Update `GOALS.md` evidence and affected documentation as each goal completes.

### M5. Stop conditions

Stop and report when:

- every required goal mapped to the milestone is `✅ Achieved` or explicitly
  deferred, and the milestone exit condition is met;
- no actionable goal remains in the milestone;
- a goal is blocked by an external dependency, missing decision, or
  unresolvable conflict;
- a security-sensitive change requires approval under `AGENTS.md` §8.2;
- validation fails and cannot be fixed without changing scope;
- the operator-specified iteration or time limit is reached;
- the repository state contradicts the documentation.

Do not skip a failed goal and continue as if it were complete.

### M6. Milestone report

At the end of the run, report:

- milestone and exit condition;
- questions asked and decisions recorded;
- every goal attempted, with final status and commit hash;
- validation commands and actual results;
- branches merged into `agent/master`;
- blocked, partial, or reverted goals and why;
- documentation updated, including `DECISIONS.md` entries for material
  decisions, blockers, and ruled-out options;
- the next recommended milestone.

### M7. Milestone-mode checklist

- [ ] Milestone Mode explicitly selected by the operator.
- [ ] Milestone selected from the `IMPLEMENTATION_PLAN.md` §16 registry, not
      from a `GOALS.md` heading number.
- [ ] Current state studied before questions.
- [ ] All material questions asked with recommended answers.
- [ ] Implementation stopped until the operator answered or explicitly
      delegated the decisions.
- [ ] Operator answers recorded in `IMPLEMENTATION_PLAN.md` §16.2 before any
      branch was created.
- [ ] Goal and milestone structure reconciled in `GOALS.md` and
      `IMPLEMENTATION_PLAN.md` §16.1 if scope changed.
- [ ] `DECISIONS.md` records the milestone questions, answers, and open
      decisions.
- [ ] One milestone in scope.
- [ ] Goals implemented through Bulk Goal Stack Mode, one goal per branch and
      commit.
- [ ] Milestone exit condition verified.
- [ ] Run report written, including the questions and answers.

## BULK MILESTONE STACK MODE

Bulk Milestone Stack Mode repeats Milestone Mode for every remaining milestone,
one milestone at a time.

### S1. Scope and authorization

Invoking this mode authorizes the agent to run Milestone Mode for each remaining
milestone in `IMPLEMENTATION_PLAN.md` §16 order, starting with the earliest
incomplete milestone. It does not authorize skipping a milestone, starting a
later milestone while an earlier one remains incomplete, ignoring a blocked
goal, or bypassing security approval.

### S2. Procedure

Bulk Milestone Stack Mode is the following state machine. Do not collapse its
states or run them in a different order.

```text
select milestone -> study -> ask questions and STOP -> record answers
-> Bulk Goal Stack Mode for one goal -> verify goal
-> repeat goals until exit condition -> report milestone
-> select next milestone -> repeat
```

For each milestone:

1. **Select.** Take the earliest incomplete, non-deferred milestone from the
   canonical registry in `IMPLEMENTATION_PLAN.md` §16. Use its explicit goal-ID
   list; never infer a milestone from a `GOALS.md` heading number. A goal that
   is not assigned to that milestone is out of scope.
2. **Study.** Run M2 and inspect the actual repository state.
3. **Ask and stop.** Run M3. Send the complete kickoff question batch with
   recommendations. Stop and wait. The original mode request is not an answer.
   If there are no material questions, send the no-questions checkpoint and
   request authorization.
4. **Record.** Write the operator answers or explicit delegation into
   `IMPLEMENTATION_PLAN.md` §16.2. Do not create a branch before this record
   exists.
5. **Execute one goal.** Run Bulk Goal Stack Mode B1–B7 for exactly one goal.
   Create one branch and one commit for that goal.
6. **Verify and repeat.** Re-check the milestone exit condition after each goal.
   Continue with the next goal in the same milestone until the exit condition
   is met or an M5 stop condition occurs.
7. **Report and continue.** Report the milestone result, then select the next
   incomplete non-deferred milestone and repeat from step 1.

Ask the material questions for each milestone separately. Do not reuse answers
from a previous milestone when requirements, risks, or scope differ. A standing
delegation must be explicit in the operator's response and must still be
recorded for each milestone.

### S3. Stop conditions

Stop the entire stack when:

- all non-deferred milestones are complete, meaning every mapped required goal
  is `✅ Achieved` or explicitly deferred and each exit condition is met;
- a milestone is blocked and cannot be completed without operator input;
- a security-sensitive change requires approval under `AGENTS.md` §8.2;
- validation fails and cannot be fixed without changing scope;
- the operator-specified milestone count, iteration, or time limit is reached;
- the repository state contradicts the documentation.

### S4. Bulk-milestone report

At the end of the run, report:

- starting and ending milestone;
- each milestone completed, with its exit condition and evidence;
- goals attempted per milestone, with final status and commit hashes;
- validation commands and actual results;
- branches merged into `agent/master`;
- blocked, partial, or reverted work and why;
- documentation updated, including `DECISIONS.md` entries for material
  decisions, blockers, and ruled-out options;
- the next recommended milestone or goal.

### S5. Bulk-milestone checklist

- [ ] Bulk Milestone Stack Mode explicitly selected by the operator.
- [ ] Milestones processed in `IMPLEMENTATION_PLAN.md` §16 order, skipping only
      milestones marked Deferred.
- [ ] Each milestone started with the M3 question batch and a hard stop.
- [ ] Each milestone has a decision record in `IMPLEMENTATION_PLAN.md` §16.2
      and `DECISIONS.md` before its first branch.
- [ ] Goal and milestone structure reconciled whenever goals were added,
      edited, deleted, moved, or reassigned.
- [ ] No later milestone started while an earlier non-deferred milestone was
      incomplete.
- [ ] One goal per branch and commit.
- [ ] Each milestone exit condition verified before moving on.
- [ ] Stop conditions respected.
- [ ] Final run report written, including every question batch and answer.
