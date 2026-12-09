---
title: 'Complete Rust Contact forget cleanup and receipt semantics'
type: feature
ticket: ''
created: '2026-12-09'
status: built
baseline_revision: 'f6dc3bda27754ff5bbcba89309817350cc08ee49'
route: oneshot
route_source: auto
risk: high
review: quick
review_source: pinned
lenses_ran: ['quick']
review_loop_iteration: 0
context: ['back-rust/src/app/contact/forget_http.rs', 'back-rust/src/app/memory/storage_retention.rs']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** The candidate Rust HTTP delete consumes only legacy file intents, reports a cleanup fault as a failed forget after commit, and checks archives outside managed unlink's transaction. The old HTTP scenario also asserts the retired Python journal and a different response field.

**Approach:** Complete the native Contact candidate's postcommit managed and legacy processing, with core Storage performing the final archive gate inside the file-purge transaction. After a successful logical forget, count only confirmed removals and inline content. A cleanup interruption must leave a durable receipt and not pretend the contact still exists. Keep native and coexistence exposure unchanged until restart, volume and realtime assembly are qualified.

</frozen-after-approval>

## Implementation Notes

The Contact handler remains a test-mounted candidate as the accepted route is not yet runnable with all deployment storage roots. Reuse FileStore's guarded purge and Memory's existing durable journal, not a second file unlink or the Python automation queue. Use synthetic data for archive fencing, immediate counts and deferred replay. Body locator classification is a separate owning Memory concern that must be closed before activation.

## Plan Change Log

## Review Triage Log

- Medium, patched. Storage may commit a managed unlink and the separate journal acknowledgment may fail. Report that confirmed removal to the caller, log the failed acknowledgment and leave the lease for idempotent replay. The database test now injects this failure with a trigger scoped to one synthetic resource.
- Low, deferred to native activation parity. The existing Contact reference helper counts live Messages and Work only, while deletion also clears historical references by foreign key. This tranche aligns the HTTP field name but does not expand the domain counts.

## Verification

- Execute the focused Contact HTTP and Memory managed-cleanup scenarios against synchronized disposable PostgreSQL; verify no extra removal on replay.
- `git diff --check`.

Both named tests passed on disposable PostgreSQL, including retry after an injected acknowledgement failure. The archive test fails against the old worker with `Removed` instead of `Deferred`. The unfiltered test binary compilation was killed, so the passing recipe uses an isolated source copy with unrelated test-only modules excluded. Native and hybrid route activation were not performed.
