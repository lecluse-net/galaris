---
title: 'Preserve document projections when managed bytes are unavailable'
type: bugfix
ticket: ''
created: '2026-12-08'
status: built
baseline_revision: '310a854e23cd7c7b9f612b895cf78e14aa7412e3'
route: oneshot
route_source: auto
risk: medium
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 0
context: []
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** A restored development database has references to unavailable managed bytes. A derived graph reconciliation tries to read binary documents despite never extracting links from them and may reread registered attachments merely for their recorded fingerprint.

**Approach:** Allow graph reconciliation to rebuild metadata without those bytes, preserving document, file, and graph identities. Keep storage identity validation and actual download behavior unchanged. Success means the development API reaches readiness and the existing file references are retained.

</frozen-after-approval>

## Implementation Notes

The one-shot change is limited to the Memory graph projector and a synthetic database regression. Storage binding was repaired separately on the development copy and its integrity check now passes.

The projector reuses the recorded digest of an immutable managed attachment, retains the legacy fallback when no registry row is available, and reads only editorial text for graph references. The regression exercises both unavailable registered bytes and unavailable binary document bytes against a real test database.

## Plan Change Log

## Review Triage Log

- Deferred: the pre-existing Document summary reconciler still reads bytes for an active document in a registered format when its current content is file-backed. One reachable example is a restored historical Text revision that kept the Text format. This separate consumer passed on the restored development copy, and the graph change does not change its behavior. A broader missing-payload recovery contract should cover it separately.
- Patched: verify the same live `has_attachment` graph edge survives, in addition to the file and companion records. Preserve editorial link parsing by format, including file-backed legacy Text when its payload is available.

## Verification

- `make tests ARGS='app/memory/tests/test_document_structure.py'` — projection succeeds for both missing-byte cases and preserves existing relationships.
- `git diff --check` — clean diff.
- Development readiness endpoint — HTTP 200 after normal DbAdmin startup.

The live development startup completed with a converged DbAdmin run and no issues. The UI and readiness endpoint returned HTTP 200. The document structure suite passed all 15 tests, and both missing-byte cases passed again after strengthening the graph-edge assertion and preserving the existing editorial format behavior.
