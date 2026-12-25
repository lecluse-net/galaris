# 0351 — Claude Deep tool catalogue

2026-12-23. Supersedes the directory-only scope of 0335.

## Context

A direct Claude session could omit a configured service even when the same
agent could use it in Work. A directory approval could also replace the
entire tool list.

## Decision

Resolve MCP declarations and agent skills through the same catalogue and
gateway as Claude Work. Bind the grant to the Deep submission, agent and
requester. Never mint a Work lease for a direct session. An operation that
uses a Work resource needs an equivalent Deep implementation before exposure.

Keep the decision and the pending operation bound to the encrypted submission
checkpoint. Recheck the live lease and owner before dispatch and publication.
Validate the provider call and its receipt before continuing. Expose activity
names and outcomes in the chat without copying private arguments or results.

## Direct text sessions (2026-12-24)

Rebuild the model's inventory from the validated declarations on each request,
including translated providers. A previous assistant message may describe a
different catalogue. Resolve `services_list` from the same grant, in the
requester's language, including assigned skills and connected service codes.
Describe how to inspect a skill's files and read its guide. Log only the
submission ID and declaration counts for diagnosis.

Acquire the direct room lock before reading the membership snapshot, including
when rechecking a grant after a provider call or a pending decision. A concurrent
reader must not turn a valid grant into a directory-only session. Keep the
owner, membership, checkout, lease and per-tool authorization checks.

Console commands use the authorized SSH account and the submission ID.
Only receipts from that submission and account can supply a control target.
Resolve REST requests and external MCP tools by exact `service_code` on a
single active account. Discover remote schemas on demand with `mcp_list_tools`
so an offline server cannot delay the initial catalogue. Revalidate the
schema, account, permission and live execution before `mcp_call_tool`.
Approval for one external action cannot make a shared adapter permanently
available. Keep checkout, image input and Work-only operations scoped to
their respective execution paths.

## Consequences

The live SDK can wait for a decision without holding a database transaction.
A cancelled or expired lease cannot authorize a new dispatch. Existing parked
directory approvals retain their original resumption protocol.
