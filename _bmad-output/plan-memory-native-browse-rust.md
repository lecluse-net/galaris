---
title: 'Serve the initial paginated Memory library from native Rust sources'
type: feature
created: '2026-12-09'
status: built
baseline_revision: 'f6dc3bda27754ff5bbcba89309817350cc08ee49'
route: full
risk: high
review: quick
lenses_ran: ['quick']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

The actual cold-open POST from the frontend must be handled by the native
Memory route for sources whose access it can establish. Use exact Agent
authorization on the current source, not a second Document body or cached grant.
Preserve the independent point-calendar union, scope, user filters and pagination.
Do not pass provider-dependent rows as readable, or omit them while claiming
the same page. Hybrid ranking, calendar ranges and provider-owned admission
are still part of the end goal and must be visibly unsupported until ported.

</frozen-after-approval>

Verify over HTTP on disposable PostgreSQL with the frontend's body, a live
Document without a Memory copy, an old projection, current visibility checks,
temporal versus ordinary filters, pagination, and provider fail-closed behavior.

## Review and verification

- Document Topic membership uses the current classification rather than a
  retained generated edge. Explicit independent links remain valid.
- Structural references require a parent with admissible provenance even
  when the parent is not among the requested result kinds. One independently
  readable parent can still admit the reference.
- Verified two request/calendar tests and four HTTP PostgreSQL tests, including
  title updates, revocation, provider-dependent parents, pagination and the
  separate structural choice filters. This does not cover the browser or the
  remaining Memory detail, provider, ranking and range contracts.
- The frontend opening request moves from 404 to 200 on the assembled Rust
  image `sha256:dfca2a8bd1fa5b650ac8b0af879b25616d863bbb397e487fc0861ec45bc6a455`
  with synthetic local data. Documentation checks pass without changing default
  runtime selection.
