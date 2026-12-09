---
title: 'Classify registered Memory body locators during Rust Contact forgetting'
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
context: ['back-rust/src/app/memory/forgetting.rs', 'back-rust/src/app/memory/storage_retention.rs']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** A native file-backed Memory body or revision can already be registered in FileStore. Contact forgetting currently sends that locator to legacy cleanup, which correctly refuses to delete registered IDs and strands retired data.

**Approach:** Classify actual native body and revision locators against the FileStore registry, deduplicate managed and legacy intents, and only purge retired registered payloads that have no surviving owners, old-style pointers or archive. Verify native body and revision outcomes, protection by the orphan path, and the original legacy/HTTP contract on a fresh synthetic database. Do not mount the public route until the runtime recovery path is qualified.

</frozen-after-approval>

## Implementation Notes

Use the existing lock and journal contracts. Read the file registry once in sorted order. The current Contact projection generates its locator without an actual managed body, so that identifier alone cannot authorize managed purge. Factor the existing shared pointer/manifest/archives fence out of the legacy worker, keeping the legacy-specific registry check. Core already holds the FileStore row exclusively for managed purge, which fences new direct foreign-key references. Text pointers use a nonblocking table fence. Both managed cleanup paths must apply the same preserve check.

## Plan Change Log

## Review Triage Log

- Medium, patched. Contact revisions copy the generated current locator and the search-text hash. Exclude both head and snapshots as managed file ownership evidence. The test pairs their generated locator and digest with a retired managed file and asserts no claim.
- High, patched. The archive scan omitted `galaris_migration.typed_document_sources`, which preserves old Dataset attachment and Document revision byte references. Include it in the nonblocking deletion fence and exercise a late archive write that has no other surviving reference.

## Verification

- Focused native Memory and Contact HTTP integration cases on a disposable Rust-converged PostgreSQL, including registered body and revision cases, historic archive, failed acknowledgements and legacy behavior.
- `git diff --check`.

All three named PostgreSQL cases passed after both review fixes. The pre-fix classifier reached the source-owner mutation callback despite a mismatched registered content hash. Tests use the focused source-copy harness established in the previous tranche, without a full-suite or production qualification.
