---
title: 'Keep known MCP rejections recoverable'
type: bugfix
created: '2026-12-10'
status: built
baseline_revision: '968793749ba1982edb6c50e7ee7eb6013ed1200e'
route: oneshot
route_source: auto
risk: medium
review: quick
review_source: pinned
lenses_ran: [quick]
context: []
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

An invalid editorial HTML source and a Process administration scope denial can be mistaken for an uncertain write. A definitive refusal must reach the agent with useful guidance without requiring a successful write receipt. An actual lost response to an admitted write must still require reconciliation.

The Python MCP owner must reject invalid HTML before writing and only advertise engine discovery to agents with global Process scope, preserving its live permission check and declaring it as read-only. Rust does not mount these two tools. Verify its interpretation of compatible Python checkpoints with the same definitive versus uncertain outcomes without broadening its restart policy or porting the tools.

</frozen-after-approval>

## Implementation Notes

One-shot because the changes are local to the conversion and catalog boundaries plus targeted regression coverage. No schema or authorization expansion.

- Reproduced the raw Python HTML validation error without a no-effect marker and the unfiltered write classification of Process engine discovery in a local container with synthetic input.
- The copy rejection wraps only the validation before a destination write. The source URI may stay the same when its contents are corrected, so the rejection must not be cached as an invalid argument signature.
- Python v5 persists a returned no-effect failure as `error_reported/rejected`. The Rust text-only eligibility check now recognizes that status while preserving the original guards for unsafe history, pending children and uncertain operations. Neither MCP tool is mounted natively in Rust.
- The four targeted Python scenarios and targeted Pyright passed. The new Rust scenario failed with the original allowlist and all 10 checkpoint tests passed with the correction.
- The targeted Rust formatting check and `make docs-prepare` passed. The generated maps reflect only the positions of Process tool definitions.
- After the review fixes, all five targeted Python cases and all 10 Rust checkpoint tests passed. Targeted Pyright and `make project-context-check` passed again. No commit, production deployment or retry of the original works.

## Review Triage Log

- Medium, patched: `services_list` had a separate metadata projection, now filtered for the same Process scope and exercised by the scope test.
- Medium, patched: a mounted MCP listing kept the engine tool after revocation. Test grants and revokes scope on one mount, verifies the listing and the stale call denial.
- Medium, patched: the structural administration inventory dropped the conditional engine tool. Preserve the definition there under every scope and test the difference from agent discovery.
- Medium, patched: invalid UTF-8 was still untyped during the source read. The narrow validation handler now covers it before writing, and the fixture can correct the same source.
- Medium, patched: Rust only accepts a v4/v5 reported rejection with a matching canonical error and a known effect policy. Malformed, legacy and uncertain records stay ineligible.
- Low, patched: the copy harness test now gives the journal an attempt and enables durable receipt classification. A lost upload response requires reconciliation while a proven source rejection does not. Transport and approval are isolated by the same test boundaries.

## Verification

- `make tests` with `test_execution_evidence.py` and `test_management_scopes.py`, filtered to the copy and Process scope scenarios, exercises the refusal, valid continuation, and preservation of lost-response protection.
- `cargo test --locked --offline app::harness::checkpoint::tests` in the matching Rust Docker builder (release profile used for the initial red/green check).
- Run targeted Pyright and `make docs-prepare` to regenerate the tool map and verify both languages.
- `git diff --check`.
