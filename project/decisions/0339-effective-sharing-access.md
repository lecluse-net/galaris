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
