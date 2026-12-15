# 0339 — Effective sharing access

Accepted

Every shared resource uses `share_effective_access` for read and write decisions.
A missing row denies access. A row grants read access and `can_write` determines
write access. Module privileges, actor selection, resource lifecycle and read-only
state still apply. Project tasks use their project's share.

The Share module owns policy evaluation. PostgreSQL updates affected entries in
the transaction that changes a policy, owner, membership or account. DbAdmin
reconciles existing resources on synchronization. New resource types must expose
their owners and share in `share_sources` and register their lifecycle changes.

Consumers may inspect policy configuration to display or edit it. Conversation
and recipient lists use the same cached readers for the supplied resource URI.
Selecting a conversation gives no additional rights to the referenced resource.

## Policy changes and team delegation

A policy replacement preserves unchanged grants and updates the existing row
when only its write level changes. Statement triggers collect distinct share
keys per grant operation. File Share groups reader additions and removals in
the same way. All projections remain synchronous with the original mutation.

The live `agent_team_peers` view exposes membership pairs for active teams.
A pair alone grants no permission. Each consumer still checks its service,
the requested scope and the lifecycle of the relevant principals. A resource
directory resolves the active caller, local connection and team in one SQL
statement and locks the evidence through the read. Personal access remains
distinct from a team containing only the caller.

## Managed attachment visibility

File Share maintains `file_user_access` and `file_agent_access` in the same
transaction as the underlying changes. The key is one immutable file and one
principal. Each row represents the union of active sources. The flags identify
which domain can authorize a read. Independent agent ownership remains in
`file_owners`. DbAdmin rebuilds both projections after effective sharing access.
The cache confers no write, delete, rename or parent access. Agent selection,
role checks and provider-specific proofs still apply.

The two projections separate a reusable file grant from a read in context.
`via_task`, `via_document` and `via_chat` identify validated sharing paths.
`in_document`, `in_chat` and `in_process` are consulted for contextual reads
through the `file_context_access` view or the exact principal's table.
A retained revision, a historical Chat message or a native Process run may
still have a reader without conferring the right to reshare its contents.
A contextual request always checks its exact parent, binding and current
principal. Administrator privileges, Service delegation, channel activation
and evidence checks remain live. A Process attachment also needs the exact
run URI. A permission on a different run cannot substitute for that check.

Metadata, search, previews, exports and downloads use the same projections.
A derived result or thumbnail never grants access to its source. External
Service URIs retain their independent account and provider checks.

For task and note attachments this refines decision 0338. A reader may share
a managed file in a task they can edit or a comment they can publish. The
server verifies the exact principal and retains a separate storage alias for
each validated reference. Removing the original upload leaves other aliases
intact. An old pasted URI without that proof remains an ordinary link. A reader
may open a shared file through a visible destination without learning which
private task supplied the bytes. A link embedded in prose grants no access.
