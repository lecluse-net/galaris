---
title: 'Serve persisted Memory findings and calendar defaults in Rust'
type: feature
ticket: ''
created: '2026-12-09'
status: built
baseline_revision: 'f6dc3bda27754ff5bbcba89309817350cc08ee49'
route: oneshot
route_source: auto
risk: medium
review: quick
review_source: pinned
lenses_ran: ['quick']
review_loop_iteration: 0
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

Port two of the three requests made when the Memory library opens. Serve the
live configured calendar defaults and findings in the existing Rust API.
Keep canonical browse on its existing path until Rust can support source
authorization, temporal selection, and ranked search.

</frozen-after-approval>

## Implementation Notes

Reuse live Memory privileges and the existing agent scope. Reconcile persisted
policy findings before filtering, but only within the requested agent, rather
than allowing a local GET to update other agents' findings. Prevent inconsistent
cross-agent pairs from being read or changed. Runtime generation, global
reconciliation on policy edits, and apply/dismiss mutations are separate.

## Review Triage Log

- Fixed a missing fixture assignment flag so the tests reach the HTTP server.
- Restored Python's implicit exclusion of findings for forgotten primary items.
  The PostgreSQL test includes a legacy tombstone with details still present.
- Lock the scoped source items before reconciling and hold the read policy
  through commit. The test makes the request wait on an in-flight item edit,
  then verifies that the settings writer waits and the stale finding does not reopen.
- Reuse the Params runtime normalizer for upgraded whole decimals. Check the
  database after an item-filtered request to prove other in-scope findings are
  still reconciled before the response filter.

## Verification

Exercise authenticated requests over HTTP against disposable PostgreSQL.
Check denial, ownership and global visibility, runtime calendar parameters,
filtering and stable pagination, policy transitions, stale revisions and
foreign findings. Verify `git diff --check`.

Two targeted PostgreSQL tests passed with the assembled Memory router, including
the previous exact recall contract. The native backend
`sha256:2b2bc30747d6fe55e29ddd42f3453c6a5ea371fd4aaf9780095e91dcb3f1499c`
also passed a real login and the two GET requests against its converged
disposable database. No browser journey, coexistence cutover, or full suite.
