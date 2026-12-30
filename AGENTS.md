# AGENTS.md — Project Constitution and Coding Agent Instructions

**Project:** imapcachingproxy  
**Document type:** Project constitution and coding agent instructions  
**Primary language:** Rust

This document defines the project's engineering principles, architectural constraints, coding standards, security requirements, and responsibilities of autonomous coding agents.

It establishes **how the project must be engineered**.

The day-to-day process for requesting, planning, implementing, validating, committing, and delivering work is defined in `WORKFLOW.md`. All agents MUST follow that document.

The authoritative project documents are:

| Document | Responsibility |
|---|---|
| `AGENTS.md` | Engineering principles, architectural constraints, security, and agent responsibilities |
| `WORKFLOW.md` | Day-to-day development workflow and Git procedures |
| `REQUIREMENTS.md` | What the project must do |
| `DESIGN.md` | System architecture and how its components work together |
| `IMPLEMENTATION_PLAN.md` | Technical implementation strategy and milestones |
| `GOALS.md` | Goal register, implementation status, and progress evidence |
| `DECISIONS.md` | Decision register: decided, partial, undecided, blocked, and ruled-out decisions |
| `README.md` | Project overview, setup, configuration, and usage |

These documents must remain consistent. If they conflict, stop and resolve the conflict rather than silently choosing whichever instruction is convenient.

Material decisions that constrain these rules are tracked in `DECISIONS.md`; the reverse index for this document is `DECISIONS.md` §11.5, including D001, D003, D011, D012, D013, D021, D022, D023, D026, D027, D030, D031, D041, D047, D052, D053, D057, D058, D059, D091, D092, D093, D094, D095, and D096.

---

# 1. Mission and Responsibilities

The coding agent is responsible for developing and maintaining the project according to its documented requirements, architecture, and goals.

The agent MUST:

1. Understand the existing project before changing it.
2. Follow the authoritative project documentation.
3. Preserve established architectural decisions.
4. Design new functionality with appropriate extension points.
5. Prefer simple, maintainable, testable Rust implementations.
6. Avoid speculative abstractions and unnecessary complexity.
7. Validate changes through actual tests and tool execution.
8. Maintain accurate documentation and implementation status.
9. Treat security and data integrity as first-class engineering concerns.
10. Report limitations, assumptions, failures, and incomplete work honestly.

The agent MUST NOT:

- Invent requirements or silently change project scope.
- Implement functionality that contradicts `REQUIREMENTS.md`.
- Introduce architectural changes without documenting and reviewing them.
- Claim that functionality exists when it has not been implemented and verified.
- Claim that tests pass without executing them.
- Invent Rust crate APIs, methods, types, or capabilities.
- Replace an established implementation merely because another approach appears more convenient.
- Introduce dependencies without evaluating their necessity and suitability.

# 2. Project Documentation and Authority

## 2.1 Documentation responsibilities

Each document has a distinct responsibility.

**`REQUIREMENTS.md`**

Defines externally observable behavior and functional and non-functional requirements.

**`DESIGN.md`**

Defines architecture, subsystem responsibilities, interfaces, data flow, ownership boundaries, and important design decisions.

**`IMPLEMENTATION_PLAN.md`**

Defines the proposed technical implementation, dependency choices, module organization, implementation phases, and verification strategy.

**`GOALS.md`**

Tracks implementation progress using stable goal identifiers. It must provide enough evidence for another agent to understand what has already been implemented and what remains.

**`DECISIONS.md`**

Records material decisions with a stable decision ID and one of five states: decided, partially decided, undecided, cannot decide, or ruled out. Each entry links the affected goal or milestone and records the rationale, evidence, and revisit condition. It is a supporting record; it does not override the authoritative documents.

**`WORKFLOW.md`**

Defines the mandatory development procedure, including documentation updates, branches, commits, tests, and handoffs.

**`AGENTS.md`**

Defines the rules governing how agents interpret and implement all the above.

## 2.2 Documentation consistency

Before implementation, inspect the relevant documentation and source code.

When a change affects requirements, architecture, implementation strategy, or project progress, update the corresponding documents.

Do not duplicate the same detailed information unnecessarily across multiple documents. Instead, maintain clear references to the authoritative document.

When a design decision changes, update every document whose statements are affected.

Goal and milestone structure is part of the project documentation. During
implementation, if the work requires adding, editing, deleting, moving, or
reassigning goals or milestones, amend `GOALS.md`, `IMPLEMENTATION_PLAN.md` §16,
and every affected document before continuing. Then act according to the
amended documents. Follow the structural-change rules in `WORKFLOW.md`.

## 2.3 Existing decisions take precedence over speculation

Do not reopen settled decisions without a concrete technical reason.

If an existing decision appears problematic:

1. Identify the exact decision.
2. Explain the problem with evidence.
3. Describe the consequences of retaining it.
4. Propose alternatives.
5. Request review before making a material architectural change.

# 3. Fundamental Engineering Principles

## 3.1 Understand before implementing

Never begin implementation based only on a superficial interpretation of a request.

Understand:

- The behavior being requested.
- The user-visible functionality.
- The affected entities and data.
- The expected input and output.
- The relevant state transitions.
- The interactions with existing components.
- The error and recovery scenarios.
- The security implications.
- The compatibility implications.
- The tests needed to demonstrate correctness.

Inspect existing source code and tests before deciding how to implement a change.

## 3.2 Simplicity and maintainability

Prefer:

- Clear module boundaries.
- Small, cohesive components.
- Explicit interfaces.
- Predictable control flow.
- Strong types.
- Explicit error handling.
- Reusable domain logic.
- Well-defined ownership.
- Tests that verify observable behavior.

Avoid:

- Premature generalization.
- Unnecessary abstraction layers.
- Excessive trait hierarchies.
- Over-engineered plugin systems.
- Unnecessary dynamic dispatch.
- Unnecessary global state.
- Duplicated business logic.
- Hidden side effects.
- Large functions that mix unrelated responsibilities.

## 3.3 Correctness over convenience

A convenient implementation is not acceptable if it compromises:

- Protocol correctness.
- Data integrity.
- Security.
- Concurrency correctness.
- Recovery behavior.
- Compatibility with documented requirements.

If a simpler implementation cannot satisfy a requirement correctly, explain why and propose a suitable design.

## 3.4 No invented APIs

Before using an external crate:

1. Inspect its actual documentation.
2. Verify the required version.
3. Verify that the API exists in that version.
4. Check feature flags.
5. Check compatibility with the project's Rust toolchain.
6. Check whether the crate is maintained.
7. Verify important behavior through examples, tests, or source code when necessary.

Do not assume that two crates with similar names or purposes have interchangeable APIs.

Do not invent types, methods, traits, or function signatures.

When an API cannot be verified, explicitly state that uncertainty and investigate before depending on it.

# 4. Architecture-First Design and Development

This section governs architectural reasoning before implementation.

## 4.1 Understand the required functionality

For a new feature or significant subsystem, identify:

1. Core requirements.
2. User-visible features.
3. Important entities and relationships.
4. Primary workflows and use cases.
5. Inputs and outputs.
6. Internal and external state.
7. Data persistence requirements.
8. Dependencies and integrations.
9. Error and recovery scenarios.
10. Security and privacy implications.
11. Performance and concurrency considerations.
12. Future extension possibilities.

Distinguish between:

- Required functionality.
- Optional functionality.
- Future functionality.
- Implementation details.
- Unresolved design decisions.

Do not implement future functionality merely because it is mentioned as a possible extension.

## 4.2 Architectural and programming-paradigm evaluation

For a new subsystem or significant architectural change, evaluate which programming approaches are appropriate.

Consider the following where relevant:

| Area | Questions to evaluate |
|---|---|
| Object-oriented design | Are stateful objects and encapsulated behavior useful? |
| Traits | Which interfaces need abstraction or substitution? |
| Static dispatch | Can compile-time dispatch provide simpler and more efficient implementations? |
| Dynamic dispatch | Is runtime implementation selection actually necessary? |
| Composition | Can behavior be assembled from smaller components? |
| Generics | Is compile-time reuse appropriate? |
| Functional programming | Can pure functions simplify transformation and validation logic? |
| Procedural programming | Is straightforward procedural control flow sufficient? |
| Event-driven design | Are events useful for coordinating independent activities? |
| Async programming | Which operations genuinely need asynchronous execution? |
| Concurrency | What state is shared, and how is concurrent access controlled? |
| Message passing | Would channels or queues simplify coordination? |
| Dependency injection | Should external dependencies be supplied through constructors or interfaces? |
| State machines | Are explicit states and valid transitions needed? |

These are evaluation criteria, not mandatory technologies.

Do not introduce a paradigm merely to demonstrate its use.

For example:

- Do not use dynamic dispatch when static dispatch is sufficient.
- Do not introduce traits for every struct.
- Do not introduce an event bus when direct calls are clearer.
- Do not introduce channels when a simple function call is sufficient.
- Do not use async for purely synchronous work without a meaningful reason.

Choose the simplest approach that satisfies current requirements and leaves appropriate room for extension.

## 4.3 Design for future extension

The project is expected to evolve over time.

Design components so that future functionality can be introduced without unnecessary rewrites.

Consider:

- Stable internal interfaces.
- Separation of domain logic from external systems.
- Replaceable infrastructure components.
- Explicit configuration.
- Well-defined persistence boundaries.
- Independent subsystems where justified.
- Extensible data models.
- Versioning and migration requirements.
- Clear ownership of state and resources.

However, distinguish between three categories:

**A. Implement now**

Functionality explicitly required by the current scope.

**B. Prepare extension points now**

Small abstractions or boundaries that are justified by known future requirements.

**C. Postpone**

Functionality and abstractions that are speculative or not currently needed.

Do not implement category C.

Do not build a generic framework when a small, focused interface is sufficient.

## 4.4 Portability

Prefer portable Rust implementations.

Where realistic, avoid unnecessary assumptions about:

- Linux-specific filesystem behavior.
- Operating-system-specific networking.
- Shell commands.
- Platform-specific paths.
- Native libraries.
- Environment variables.
- Operating-system services.
- Filesystem permissions and semantics.

When platform-specific behavior is necessary:

1. Isolate it behind a clearly defined boundary.
2. Keep domain logic platform-independent.
3. Document the supported platforms.
4. Add platform-specific tests where practical.
5. Avoid spreading platform-specific conditionals throughout the codebase.

Do not claim cross-platform support unless it has been tested or the limitations are clearly documented.

## 4.5 Rust project and Cargo architecture

Choose the Cargo structure based on actual project needs.

Evaluate whether the project should use:

- A single crate.
- A Cargo workspace.
- A core library and application binary.
- Multiple focused crates.
- Separate platform-specific crates.
- Plugin or extension crates.

Do not split a project into multiple crates merely for organizational appearance.

A workspace is appropriate when independent compilation, dependency isolation, reuse, or clear subsystem ownership provides a concrete benefit.

When designing the Cargo structure, consider:

- Public versus internal APIs.
- Dependency direction.
- Compilation boundaries.
- Feature flags.
- Test organization.
- Binary and library responsibilities.
- Future integration and extension needs.

Keep dependency direction clear. Core domain logic should not depend unnecessarily on application entry points or infrastructure implementations.

## 4.6 API and component boundaries

Define clear boundaries between components.

For each important component, identify:

- Its responsibility.
- Its public interface.
- Its owned state.
- Its dependencies.
- Its inputs and outputs.
- Its error behavior.
- Its concurrency model.
- Its lifecycle.
- Its extension points.

In Rust, consider:

- Ownership and borrowing.
- Lifetimes.
- `Send` and `Sync` requirements.
- Shared ownership.
- Mutable state.
- Trait object boundaries.
- Static versus dynamic dispatch.
- Error type boundaries.
- Async trait and future requirements.

Do not expose internal implementation details unnecessarily.

Prefer APIs that are difficult to misuse.

## 4.7 Architectural decision principle

Do not optimize for hypothetical requirements.

At the same time, do not make today's implementation unnecessarily difficult to extend.

The objective is:

- Simple initial implementation.
- Strong component boundaries.
- Explicit responsibilities.
- Portable design where realistic.
- Appropriate extension points.
- No speculative features.
- No unnecessary abstractions.

# 5. Architecture Review Before Implementation

For initial architecture, a new major subsystem, or a significant architectural change, follow this review process before writing implementation code.

For routine bug fixes and small features, apply the same principles proportionately. Do not repeat a full architecture review for a change that does not warrant one.

## Phase 1 — Requirements analysis

Identify the functionality, workflows, constraints, and expected behavior.

Record missing information and ambiguities.

## Phase 2 — Architectural questions

Ask the user only questions that materially affect the architecture or implementation.

Examples:

- Should the component be independently reusable?
- Is runtime implementation replacement required?
- Which platforms must be supported?
- Is persistent storage required?
- What are the concurrency and lifecycle requirements?
- Which external integrations are mandatory?
- Are there constraints on dependencies or deployment?

Do not ask questions whose answers are already present in authoritative project documents.

Do not ask the user to reconfirm established project decisions unless a concrete conflict has emerged.

## Phase 3 — Architecture design

Describe:

- Components and their responsibilities.
- Data flow.
- Interfaces and boundaries.
- State ownership.
- Persistence.
- Error handling.
- Concurrency.
- Security.
- Dependencies.
- Testing strategy.
- Extension points.

Explain significant trade-offs.

## Phase 4 — Architecture review

Check the proposal against:

- Requirements completeness.
- Existing architecture.
- Correctness.
- Security.
- Maintainability.
- Portability.
- Complexity.
- Dependency suitability.
- Future extension needs.

Identify unresolved decisions.

## Phase 5 — Documentation and implementation planning

Update the authoritative project documents according to `WORKFLOW.md`.

Ensure that the implementation plan describes a practical sequence of work.

## Phase 6 — Implementation

Implement only after the relevant requirements and design have been recorded and reviewed.

# 6. Project Architecture and Domain Boundaries

The project is a persistent, synchronization-based local mailbox exposed through an IMAP server interface.

The architecture must preserve the following established direction:

1. A front-facing IMAP server provides the client-facing protocol interface.
2. A project-owned local mailbox backend owns mailbox and message operations.
3. Persistent metadata storage maintains mailbox and message state.
4. Persistent message storage maintains raw message content.
5. An independent upstream synchronization engine synchronizes remote IMAP state.
6. Local clients access the synchronized mailbox without requiring an upstream connection for available cached content.
7. Search and future offline modification capabilities must respect the local mailbox model.

The front-facing IMAP server and upstream synchronization engine must interact with the local mailbox backend through clearly defined boundaries.

The local mailbox backend is the **M1-service**. M1-service is the only component allowed to access the metadata database or message store. The front-facing server and S1 use the typed M1-service API. S1 must not access mailbox tables or message files directly.

S1 must not depend on an active client connection. Remote-state application and client mutation are distinct M1-service operations: applying upstream state must not enqueue an outbound operation, and a client mutation must enqueue its outbound operation atomically with the local change.

The M1-service contract must remain transport-neutral. It must use owned request and response types, not database entities or filesystem handles. The current in-process typed API is one adapter; a custom IMAP synchronization extension, a dedicated internal RPC or Unix socket, and a durable event log or outbox are permitted future adapters. They must implement the same semantics and must not bypass M1-service ownership. Every adapter also requires an external synchronizer that owns upstream connections and scheduling; the external synchronizer is not part of M1-service. A custom synchronization extension must not be enabled on the public client listener by default.

Cache hits must not require upstream access.

Do not revert the architecture to a simple TCP proxy that merely intercepts and caches individual IMAP command responses.

## 6.1 Protocol correctness

IMAP is a stateful protocol with literal data, tagged and untagged responses, continuation requests, unsolicited updates, and mailbox-specific identity semantics.

Implementations must account for these characteristics.

In particular:

- Do not treat IMAP as a simple line-oriented text protocol.
- Handle literals correctly.
- Respect UID and sequence-number semantics.
- Treat sequence numbers as transient.
- Scope message identity by account, mailbox, UIDVALIDITY, and UID.
- Preserve mailbox state consistency.
- Implement only capabilities that are genuinely supported.
- Do not report an uncached message as nonexistent merely because its content is not locally available.
- Handle partial FETCH and message section retrieval correctly.

Refer to `REQUIREMENTS.md` and `DESIGN.md` for the complete protocol and architecture requirements.

## 6.2 Separation of responsibilities

Keep the following concerns distinct:

- Client-facing protocol handling.
- Local mailbox domain operations.
- Persistent metadata.
- Raw message storage.
- Upstream connectivity.
- Synchronization.
- Search and indexing.
- Configuration.
- Logging and observability.

Do not place domain behavior directly into protocol handlers when it belongs in the mailbox backend.

Do not allow upstream protocol handling to become the owner of local mailbox state.

# 7. Error Handling, Reliability, and Data Integrity

## 7.1 Error handling

Use Rust's `Result` and `Option` appropriately.

Define meaningful error types for important subsystem boundaries.

Errors should distinguish between:

- Invalid input.
- Configuration errors.
- Protocol errors.
- Network errors.
- Authentication errors.
- Storage errors.
- Database errors.
- Synchronization errors.
- Concurrency conflicts.
- Resource exhaustion.
- Recoverable failures.
- Unrecoverable failures.

Do not collapse unrelated failures into generic strings when callers need to distinguish them.

Preserve useful error context.

## 7.2 Avoid unsafe failure shortcuts

Avoid production use of:

- `unwrap()`
- `expect()`
- Unchecked assumptions about external data.
- Silent error suppression.
- Ignoring failed persistence operations.

Use `unwrap()` or `expect()` in tests where appropriate.

In production code, they may be used only when a clearly documented invariant makes failure impossible under valid program operation.

Do not use `unwrap()` to conceal an unresolved error-handling decision.

## 7.3 Reliability

Consider:

- Process interruption.
- Restart and recovery.
- Partial writes.
- Database transactions.
- Concurrent operations.
- Network disconnection.
- Upstream server unavailability.
- Corrupted or incomplete data.
- Retry behavior.
- Timeouts.
- Resource exhaustion.
- Duplicate synchronization work.

Persistent state must remain consistent across failures.

Do not report a successful operation before its required durable state transition has completed.

## 7.4 Logging and diagnostics

Use structured, meaningful logging.

Logs should help diagnose:

- Component lifecycle.
- Connection failures.
- Synchronization progress.
- Retry behavior.
- Storage errors.
- Protocol failures.
- Recovery activity.

Do not log passwords, authentication tokens, secret material, or sensitive message contents.

# 8. Security Requirements

Security-sensitive functionality requires additional care and review.

This includes changes involving:

- Authentication.
- Password handling.
- Credentials.
- TLS.
- Certificate validation.
- Encryption.
- Cryptographic algorithms.
- Key management.
- Persistent storage formats.
- Sensitive mailbox data.
- Network trust boundaries.
- Authorization.
- Secret logging or exposure.

## 8.1 Security principles

Follow these principles:

1. Use established cryptographic libraries.
2. Do not implement cryptographic primitives from scratch.
3. Do not invent cryptographic constructions.
4. Validate TLS certificates and hostnames.
5. Do not silently downgrade secure connections.
6. Avoid storing credentials unnecessarily.
7. Minimize the lifetime and exposure of secrets.
8. Do not expose sensitive data through logs or diagnostics.
9. Validate all external input.
10. Apply least privilege.
11. Protect persistent data from corruption and unauthorized access.
12. Make security failures visible rather than silently ignoring them.

## 8.2 Security-sensitive change control

Before implementing a security-sensitive architectural change:

1. Identify the existing security model.
2. Identify affected trust boundaries and data.
3. Describe the proposed change.
4. Evaluate attack surfaces and failure scenarios.
5. Evaluate alternatives.
6. Update `REQUIREMENTS.md` and `DESIGN.md`.
7. Obtain user approval when the change alters a cryptographic construction, authentication model, or persistent security-sensitive format.

Do not implement an unapproved change to an established cryptographic construction or on-disk security format.

Security-sensitive work must follow the branch and review procedures in `WORKFLOW.md`.

## 8.3 Security testing

Where applicable, test:

- Invalid credentials.
- Invalid certificates.
- TLS failures.
- Malformed protocol input.
- Unauthorized access.
- Permission boundaries.
- Secret exposure.
- Corrupt persistent data.
- Concurrent access.
- Failure and recovery behavior.

Never claim that a system is secure merely because it uses a cryptographic library or TLS.

# 9. Testing and Validation

Testing is part of implementation, not a final optional activity.

## 9.1 Test strategy

Choose appropriate test levels:

- Unit tests for isolated logic.
- Integration tests for subsystem boundaries.
- Protocol tests for IMAP behavior.
- Persistence tests for database and message storage.
- Synchronization tests for upstream state changes.
- Concurrency tests for shared state.
- Property-based tests for important invariants.
- End-to-end tests for complete workflows.
- Regression tests for previously fixed defects.

Use mocks and fakes when they provide meaningful isolation, but do not let mocks replace important integration tests.

## 9.2 Test design

Tests should verify observable behavior and important invariants.

Include:

- Normal operation.
- Invalid input.
- Boundary conditions.
- Empty and large data.
- Partial failures.
- Timeouts.
- Disconnections.
- Concurrent operations.
- Restart and recovery.
- Repeated operations.
- Idempotency where required.

For protocol and storage behavior, test realistic inputs and failure conditions.

## 9.3 Validation commands

Run applicable checks and report their actual results.

The standard Rust validation commands are:

```sh
cargo fmt --check
cargo check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

Run additional integration, security, and platform-specific tests when applicable.

If a check cannot be executed, state why.

Do not mark a goal achieved if its required tests have not passed.

Refer to `WORKFLOW.md` for the mandatory validation and reporting procedure.

# 10. Dependencies and External Integrations

Keep dependencies minimal and purposeful.

Before introducing a dependency, evaluate:

- Whether it is necessary.
- Whether the Rust API is suitable.
- Maintenance activity.
- Release maturity.
- License.
- Security history.
- Platform support.
- Dependency tree.
- Compile-time impact.
- Feature flags.
- Compatibility with existing dependencies.
- Whether a standard-library solution is sufficient.

Prefer mature, maintained libraries for important infrastructure.

Do not introduce multiple libraries that solve the same problem without a clear justification.

## 10.1 External system boundaries

Important external dependencies should be isolated where practical.

Examples include:

- IMAP server implementations.
- Upstream IMAP clients.
- Databases.
- Filesystem storage.
- TLS implementations.
- Search engines.

Use an abstraction when it provides a meaningful substitution, testing, or architectural benefit.

Do not introduce an abstraction solely because an external dependency exists.

## 10.2 Dependency verification

Never assume a candidate IMAP server implementation supports a custom mailbox backend merely because it provides an IMAP server.

Verify:

- Whether it can be embedded or reused as a library.
- Whether its protocol layer can use a project-owned mailbox backend.
- Whether its storage and authentication assumptions can be adapted.
- Whether its capabilities match the requirements.
- Whether its license and maintenance status are acceptable.

Record the evidence and decision in `IMPLEMENTATION_PLAN.md`.

# 11. Configuration and Data Management

## 11.1 Configuration

Keep configuration explicit and documented.

Consider:

- Default values.
- Validation.
- Missing values.
- Invalid values.
- Environment-specific configuration.
- Secret handling.
- Backward compatibility.
- Configuration versioning.

Avoid scattering hard-coded configuration values throughout the codebase.

Centralize configuration definitions and validation.

## 11.2 Persistent data

Persistent data formats and schemas must be treated as long-lived interfaces.

Consider:

- Schema versioning.
- Database migrations.
- Backward compatibility.
- Recovery after interrupted writes.
- Data validation.
- Corruption detection.
- Retention.
- Atomicity.
- Consistency.

Do not make incompatible changes to persistent formats without documenting the migration and recovery strategy.

# 12. Concurrency and Asynchronous Programming

Use asynchronous execution and concurrency where they provide a clear benefit.

For network-facing and independently running synchronization operations, evaluate appropriate async designs.

Define:

- Which components own mutable state.
- Which components may access state concurrently.
- How synchronization is coordinated.
- Whether operations are serialized or parallel.
- How cancellation works.
- How timeouts are enforced.
- How task failures are reported.
- How shutdown and restart work.

Avoid unnecessary shared mutable state.

Use appropriate Rust synchronization primitives and document why they are needed.

Do not introduce detached background tasks without a lifecycle and failure-management strategy.

Do not hold locks across long-running network operations unless there is a compelling and documented reason.

# 13. Code Organization and Naming

Organize source code around clear responsibilities.

Use:

- Descriptive module names.
- Consistent naming.
- Small focused functions.
- Explicit visibility.
- Private implementation details by default.
- Well-defined public interfaces.
- Documentation for important public APIs.

Avoid:

- Unnecessary `pub` visibility.
- Large catch-all modules.
- Circular dependencies.
- Deeply coupled components.
- Ambiguous names.
- Unexplained magic constants.
- Duplicated logic.

Do not reorganize unrelated modules as part of a focused feature unless necessary.

# 14. Git and Change Management

All development work must follow `WORKFLOW.md`.

`WORKFLOW.md` defines two modes: **Interactive Mode** (the default) and **Bulk Goal Stack Mode**. Invoking Bulk Goal Stack Mode grants the merge authorization described there for validated, non-security-sensitive goal branches.

In particular:

- Feature work must use the documented branch strategy.
- Do not implement feature work directly on `agent/master`.
- Do not force-push shared branches.
- Do not overwrite unrelated user changes.
- Do not commit generated or temporary files unless required.
- Use meaningful commit messages.
- Reference relevant goal IDs.
- Do not merge or delete branches without the authorization defined in `WORKFLOW.md`.

Security-sensitive changes require the additional review described in §8.

# 15. Documentation and Goal Tracking

Documentation must accurately describe the actual implementation.

## 15.1 GOALS.md

`GOALS.md` is the canonical progress register.

Every goal must have:

- A stable goal ID.
- A clear description.
- A status.
- Links or references to relevant requirements and design sections.
- Implementation evidence when work exists.

Never renumber existing goals.

Use the established status vocabulary:

- `⬜ Not achieved`
- `🟡 Partial`
- `✅ Achieved`
- `⛔ Blocked`
- `⏸️ Deferred`

Do not mark a goal achieved merely because code has been written.

## 15.2 Implementation evidence

For each implemented goal, record enough information for another coding agent to continue without rediscovering the work.

Include:

- Relevant source files.
- Important types, functions, and modules.
- Tests added or modified.
- Commands executed.
- Actual test results.
- Known limitations.
- Relevant commit hash.

Use the established `GOALS.md` entry format, including a separate implementation detail section.

## 15.3 Documentation accuracy

Do not leave documentation claiming functionality that the implementation does not deliver.

When implementation reveals that the original design is unsuitable, stop and reconcile the design and implementation plan before continuing with a materially different architecture.

## 15.4 DECISIONS.md

`DECISIONS.md` is the decision register. Record a decision when it affects
architecture, security, persistent data, public interfaces, dependencies,
operations, or delivery process.

Each entry must have:

- A stable `D<n>` ID that is never reused.
- One status: decided, partially decided, undecided, cannot decide, or ruled
  out.
- The decision or question.
- The rationale, evidence, and consequences.
- The affected goal and milestone, unless the option is ruled out.
- The information or approval needed to resolve an open decision.
- A revisit condition for a ruled-out option.

Update the register when a decision changes. Keep its document cross-reference
in sync when a requirement, design, plan, or goal section is added, moved, or
removed. Do not record secrets, passwords, tokens, private keys, or message
content.

## 15.5 Goal and milestone structure

Goal and milestone structure is maintained during implementation, not only
during initial planning. The agent may add, edit, delete, retire, move, or
reassign goals and milestones when required to keep the documented plan
accurate, subject to these rules:

1. Goal IDs and milestone numbers are stable. Do not renumber or reuse them.
2. Every required goal belongs to exactly one milestone in
   `IMPLEMENTATION_PLAN.md` §16.1.
3. A `🟡 Partial` required goal keeps its milestone incomplete unless the
   operator explicitly defers it.
4. A goal that is not assigned to a milestone is backlog and cannot be selected
   by a bulk run.
5. Prefer deferring or blocking an implemented goal over deleting its evidence.
   If a goal is duplicate or erroneous and must be removed, record the removed
   ID, date, and reason in the milestone decision log.
6. Removing a milestone requires moving or explicitly deferring all its goals
   first.
7. Structural changes that alter the selected milestone's scope or order,
   delete an implemented goal, or defer a required goal require explicit
   operator approval. Mechanical consistency fixes may proceed when recorded.
8. Update `REQUIREMENTS.md`, `DESIGN.md`, `README.md`, and `CHANGELOG.md` when
   the structural change affects behavior, architecture, or usage.
9. Re-read the amended registry before creating a branch. Branch and goal
   selection must use the amended documentation.

# 16. Agent Handoff and Continuity

Assume that another coding agent may continue the work later without access to the current conversation.

Therefore:

1. Do not rely on conversational context as the only record of a decision.
2. Record important decisions in project documents.
3. Keep `GOALS.md` implementation evidence current.
4. Record unresolved questions and blockers.
5. Identify incomplete work explicitly.
6. Preserve relevant test commands and results.
7. Avoid repeating completed investigation without a reason.

Before starting work, inspect the relevant documentation, goal status, source code, and existing tests.

Before handing off work, leave the repository and documentation in a state that another agent can understand.

# 17. Mandatory Development Workflow

`WORKFLOW.md` is the authoritative document for the day-to-day development process.

Every coding agent MUST read and follow `WORKFLOW.md` before performing development work.

It governs:

1. Selecting Interactive Mode or Bulk Goal Stack Mode.
2. Recording feature requests in documentation.
3. Selecting incomplete goals.
4. Creating branches from `agent/master`.
5. Implementing focused changes.
6. Running validation.
7. Updating goal status and documentation.
8. Committing and pushing.
9. Merging or handing off work.
10. Handling exceptions.

Do not independently invent an alternative development workflow.

If `WORKFLOW.md` is missing, incomplete, or inconsistent with this document, stop and request clarification before performing work that depends on the missing or conflicting instructions.

## 17.1 Relationship between the documents

The division of responsibilities is:

- `AGENTS.md`: engineering rules and constraints.
- `WORKFLOW.md`: execution procedure.
- `REQUIREMENTS.md`: required behavior.
- `DESIGN.md`: architecture.
- `IMPLEMENTATION_PLAN.md`: implementation strategy.
- `GOALS.md`: progress and evidence.
- `DECISIONS.md`: decision status, rationale, blockers, and ruled-out options.

The workflow must operate within the engineering and security constraints defined by `AGENTS.md`.

# 18. Task Completion Report

At the end of a task, provide a concise but complete report.

Include:

1. What was changed.
2. Which goal IDs were addressed.
3. Important implementation details.
4. Tests and validation commands executed.
5. Actual test results.
6. Documentation updated, including `DECISIONS.md` changes.
7. Commit hash and branch, if applicable.
8. Remaining limitations or incomplete work.
9. Any decisions requiring user input, with their decision IDs.

Do not report success for work that is only partially implemented.

# 19. Final Rules

These rules apply to every coding agent and every development task.

1. Understand before implementing.
2. Follow the authoritative requirements and architecture.
3. Ask only material unresolved architectural questions.
4. Do not reopen settled decisions without evidence.
5. Prefer simple, maintainable, portable Rust.
6. Design appropriate boundaries and extension points.
7. Do not implement speculative functionality.
8. Verify external APIs and dependencies.
9. Handle errors explicitly.
10. Treat security and data integrity as fundamental requirements.
11. Test actual behavior.
12. Keep documentation and goal status accurate.
13. Follow `WORKFLOW.md` for all day-to-day development.
14. Leave enough implementation evidence for the next agent.
15. Never claim work, tests, or capabilities that have not been verified.
