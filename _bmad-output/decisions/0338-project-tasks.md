# 0338 — Project tasks and execution evidence

Accepted 2026-12-12.

The original task-level sharing rules below apply to legacy tasks.
For tasks assigned to a project, [access follows the project](../../back/app/project/acl.sql)
independently of the parent task. The [project tests](../../back/app/project/tests.rs)
cover selection, moves and revocation.

A root and a subtask share one integer identity, URL, resource URI and authorization
model. Moving a branch changes the parent reference. Direct grants remain attached to
each task. The Rust project facade computes inherited access before pagination, resolves
both ends of a relation under current rights, and owns transitions for HTTP and MCP.
Only the owner validates closure of a completed leaf. An administrator may reassign
an inactive owner, with a specific entry in the journal.

DbAdmin owns the [schema](../../back/app/project/models.rs) and initializes missing codes
without resetting administrator labels. Task changes use an optimistic version. The
initial event UUID identifies retries by the same actor for the same action. One
transaction records the initiating event, recalculates both affected branches, records
causal events and queues invalidation for delivery at commit. A transaction advisory
lock serializes structural decisions and writes. This trades concurrent write capacity
for a consistent graph while the first implementation is qualified.

The journal excludes description content. Document and Chat references persist a task
URI and resolve display data with the current reader's permissions. Work owns the
optional task foreign key and evidence. A task grants no right to an execution or a
file. Work completion has no effect on task closure. Goal cycles remain independent.

The native MCP transport executes Project commands inside its authenticated Rust
transaction. It lists enabled tools only. A visible token cannot approve a pending
operation. The signed internal route serves the Python compatibility layer during
migration. Neither native MCP nor the public task API calls that layer.

The task dialog separates shared comments from the internal Chat panel. Only the
latest authenticated text input can select the project editor tools for its turn.
The panel sends the task number. The server checks both readers through the registered
project provider and enables edits only for joint write access. Project actions remain
subject to live agent permissions, approvals, turn freshness and optimistic versions.
Edits target the displayed task and new subtasks must name it as their parent.
