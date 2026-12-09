---
title: 'Use exact live Agent grants for Memory library filter discovery'
type: feature
ticket: ''
created: '2026-12-09'
status: built
baseline_revision: 'f6dc3bda27754ff5bbcba89309817350cc08ee49'
route: full
route_source: auto
risk: high
review: quick
review_source: pinned
lenses_ran: ['quick']
review_loop_iteration: 0
context: ['back/app/memory/tests/test_browse_filters.py', 'back-rust/src/app/document/access.sql', 'back-rust/src/app/document/live_acl.rs']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

The Memory library must show real Topic and Contact filter choices in Rust. A
Topic connected only to a document becomes available exactly while the selected
Agent can read that document. Neither a grant to the human nor a grant to a
different Agent they administer is transferable. An active attachment or ancestor
folder can reference a readable source without acquiring independent rights.

Success signal: a native HTTP client selects one Agent, sees only its current
choices, and can retry the same request after grant revocation without receiving
obsolete choices. Use the same Document-owned ACL for the future native browse
pipeline. Do not route or claim the rest of browse in this tranche.

</frozen-after-approval>

## Code Map

Python `memory/service.py` combines confirmed `topic_contains` links to an
owned item or a live readable Document, plus owned Contacts. The structural
access rule lives in `memory/access.py`. Agent Document permissions are
defined in `document/access.py` and `document/document_policy.py`.
Rust `document/access.sql` already supplies live direct, global, and team
permissions for a specific actor. Keep one grant evaluator while exposing
the exact Agent selector through the Document module facade.

## Review Triage Log

- Corrected the synthetic Document digest so the established source reader
  performs its normal byte verification.
- Removed the stale projection-owner shortcut for Documents and structural
  references. The filter keeps its owned-companion rule, without hiding
  a live Document merely because its legacy Memory owner differs.
- Read native Document classification from the Document facade. A regression
  assigns a Topic through its real endpoint and then lists the choice without
  creating a duplicate Memory Document or maintaining a second grant table.
- Added a regression for owned but inaccessible or inactive attachments and
  folders and for a transferred Document whose old owner is still projected.

## Verification

Use the native Memory HTTP route and a converged disposable PostgreSQL.
Exercise confirmed and suggested links, Contact isolation, direct and inherited
rights, live revocation with obsolete derived grants, active attachments and
ancestor folders, and human or other managed-Agent grants that must not widen
the result. Recheck an existing Document permission consumer and whitespace.

The targeted PostgreSQL suite passed three tests. The refreshed filter test
fails against the pre-review SQL and passes on the final code, including normal
native classification, revoked access, and retired structural references.
The same native smoke request moves from 404 to 200 on standalone Rust image
`sha256:f109c936879cf9d387fc77db5089fc6ccf5ba7dfb755312910413edfbf83f5f8`.
No browser journey or coexistence switch.
