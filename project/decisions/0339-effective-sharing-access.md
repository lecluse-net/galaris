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
