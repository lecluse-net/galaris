---
title: 'Repair incomplete Work objectives at tool admission'
type: bugfix
ticket: ''
created: '2026-12-10'
status: built
baseline_revision: '2ac6f15e89ef0a6e3449110c09154a1f0a0780ca'
route: oneshot
route_source: auto
risk: low
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 0
context: [docs/fr/dev/editorial-html.md]
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** A missing HTML closing tag in a generated `work_run` objective rejects work before admission, even though its instructions can be preserved.

**Approach:** Repair closing-tag structure before using the objective. Confirm that a conversation call without a label and with an unclosed paragraph queues exactly one Work with valid HTML, a derived title, and its original instructions. Keep existing effect identities, content restrictions and resource permissions.

</frozen-after-approval>

## Implementation Notes

One-shot because the fix only changes how the tool prepares its objective. Reuse the editorial parser and keep its strict behavior by default. Keep raw conversation and agent amendment arguments for existing replay identities. The direct `@work` generation and other editorial writers are unchanged.

Verified the original `visible_text` failure on `<p>Préparer le rapport.` in a local container before changing the parser. The existing durable receipt tests now exercise a repaired conversation submission, delegated admission and amendment.

The final focused PostgreSQL-backed run passed all 243 tests, including realtime submission and legacy amendment handling. Pyright reported no issues on the five modified production modules.

## Plan Change Log

## Review Triage Log

- Medium, patched: replay an existing amendment before repairing the raw instruction and repair legacy pending HTML when applying it. Covered receipt replay and fan-in with synthetic retained instructions.
- Medium, patched: the original instruction length is checked before any cleanup. Covered markup whose normalized text would otherwise fall below the limit.
- Medium, patched: check the returned queued state and single durable conversation link alongside the same receipt on replay.
- Medium, patched on follow-up: check newly decoded document references before recording a new amendment, without changing the authorization or HTML requirements of an existing receipt.
- Medium, patched on follow-up: validate all pending instructions before applying any, preserving empty or unsupported legacy receipts and letting fan-in report a recoverable conflict rather than failing mid-application.
- Medium, patched on follow-up: cover the separate realtime voice admission path for the same tool. Preserve the submitted objective in replacement and amendment keys.

## Verification

- `make tests ARGS='app/agent/tests/test_realtime.py app/conversation/tests/test_monitoring_service.py app/conversation/tests/test_work_admission.py app/work/tests/test_amendment_service.py app/work/tests/test_inspection_mcp.py app/work/tests/test_mcp.py core/util/tests/test_rich_text.py'` — exercise realtime admission, persistence and replay, existing admissions and amendments, and strict editorial validation.
- `git diff --check` — no whitespace errors.
