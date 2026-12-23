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

## Consequences

The live SDK can wait for a decision without holding a database transaction.
A cancelled or expired lease cannot authorize a new dispatch. Existing parked
directory approvals retain their original resumption protocol.
