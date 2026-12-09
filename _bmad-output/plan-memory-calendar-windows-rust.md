---
title: 'Browse Memory across a calendar window in the native backend'
type: feature
created: '2026-12-09'
status: built
baseline_revision: '1d957e61'
route: full
risk: high
review: quick
review_source: local
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

An empty-query non-hybrid Browse request with temporal lookahead returns the
same earliest local calendar occurrence as Python, including DST gaps, repeated
times and inclusive endpoints. Calendar results ignore display filters but
remain subject to its Agent, contextual scope, source validity and permissions.
Apply calendar matching before counting and paginating, preserve the existing
sort, and keep only a bounded page in memory. Reapply the same scope and match
to the original results if provider I/O requires a fresh snapshot.

</frozen-after-approval>

## Code map

- PostgreSQL applies the same candidate rules and deterministic sort as the
  point query. The window scan streams only identity, anchor and provider flag.
- Memory owns the partial local calendar matcher and computes the bounded page.
  The scan and hydration share a single fixed PostgreSQL snapshot. The final
  external-provider admission checks the original slots and their unchanged
  anchor values in a fresh snapshot without rescanning the window.
- Preserve hybrid lookahead validation and leave text ranking outside this
  subtask of the full migration.

## Verification

Validate leap days, DST gaps and folds, an already matching minute, inclusive
endpoints, filter unions, stable sort/offset and current permission scope.
Compare before/after through native HTTP on PostgreSQL with synthetic data.

Seventeen targeted Rust tests passed. The assembled native server
`sha256:f112f937d3a2324321ce86bf4cc07c0105f9aa3a4fdbe244bc0ef6f523f50b88`
returned 200 instead of 501 for the same ranged request. The OpenSSH fixture
confirmed the later DST fold and dropped an anchor changed during network I/O
without replacing the slot or changing the total. The next request returned
the new occurrence. Evidence is under `artifacts/memory-calendar-window-qualification/`.

The coexistence proxy now selects Rust for the complete library defaults,
findings and filter options GETs. Six dispatch checks confirm these reads are
selected while Browse, search and finding mutations remain on their existing
path. The assembled calendar proof exercised the full native server, not a
deployment of the updated coexistence proxy.
