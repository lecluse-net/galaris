---
title: 'Preserve renamed serial sequences during Rust DbAdmin convergence'
type: bugfix
ticket: ''
created: '2026-12-10'
status: built
baseline_revision: 'a0dc24626553438d5b973eb29be851a5c04073a4'
route: oneshot
route_source: auto
risk: medium
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 0
context: [docs/fr/dev/dbadmin.md]
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** A PostgreSQL table rename does not rename its owned serial sequence. Native DbAdmin sees the old sequence as a removal and blocks startup, even when both catalogs show that the same managed column uses the sequence.

**Approach:** During model convergence, recognize a uniquely owned sequence still used as the same column's direct default. Rename it in place when the destination name is free, without opting into removal. Preview must report convergence without persisting the rename, apply must preserve the identity and counter, and replay must be unchanged. An occupied destination or unproven ownership/default must keep the existing protection.

</frozen-after-approval>

## Implementation Notes

The local incident was reproduced with the original Rust dry-run. Use the existing model planner and PostgreSQL test harness. No changes to explicit DDL reconciliation or deletion authorization.

Existing legacy sequence tests exercised repair and restore, but did not exercise model synchronization when an owned sequence retained its old name after a table rename.

The existing runtime fails the disposable PostgreSQL regression with the same removal blocker. The planner uses catalogs and PostgreSQL's identifier quoting to prove a matching direct default on both sides. A collision, an ambiguous ownership, or a separately contracted sequence is not eligible.

The first correction passed PostgreSQL 17 checks with both aliases present and no changes on replay. The final planner rehearses the rename before calculating expansion, then checks the combined plan before running real DDL. Journal bootstrap uses the same planner. The regression runs after the first real synchronization in the standard Rust suite.

## Plan Change Log

## Review Triage Log

- Medium, patch — literal formatting did not match PostgreSQL deparsing for backslashes. Match its simple regclass quoting and exercise a name with a backslash.
- Medium, patch — a second ownership link can be absent from the model catalog when the sequence belongs to an extension. Verify unique ownership against PostgreSQL's dependency catalog and test an extension-member sequence.
- Medium, patch — a renamed sequence can appear in the deparsed definition of a declared materialized view. Resnapshot after the rehearsed rename and assert both the view and sequence retain their OIDs.
- Medium, patch — expanding a contraction against a pre-rename snapshot could restore a retiring column's old default. Rename and resnapshot before building expansion, and exercise a retiring column sharing the sequence in the existing contraction integration test.
- Medium, patch — executing a real rename before preflight could fire an event trigger despite an unrelated blocker. Add the rename to the validated expansion plan and assert an audit sequence is not advanced by a blocked migration.
- Medium, patch — a partial action journal also uses the model planner and can contain renamed serials. Bootstrap it through the same expansion preflight and exercise recreation of the missing revisions table alongside its legacy issue sequence.
## Verification

**Commands:**

- Exercise the new serial-alias case using the Rust DbAdmin CLI against disposable PostgreSQL before and after the code change.
- `git diff --check` -- no whitespace errors.

The original binary was blocked on a synthetic alias. The final binary passed the CLI regression and a two-alias Python-coexistence replay on PostgreSQL 17. Both existing Rust integration tests for declared objects and exact contraction scope passed against dedicated empty databases. The full suite was not run.
