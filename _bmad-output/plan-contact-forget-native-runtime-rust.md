---
title: 'Run native Contact forgetting and durable Memory cleanup'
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
context: ['back-rust/src/app/memory/cleanup_journal.rs', 'back-rust/src/app/contact/forget_http.rs']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** Contact delete can retire a record and create Native Memory cleanup intents in qualification, but the normal Rust router has no Delete endpoint and no supervised process will resume persisted intents after crash or shutdown.

**Approach:** Expose Rust Contact forget and run both durable cleanup kinds in the native backend when explicitly supplied with distinct writable, validated legacy and managed mounts. Confirm real file and receipt outcomes after restart, preserve unrelated contents and exact session privileges, and keep the normal Python and existing read-only Rust deployment untouched. No coexistence routing or unrelated cleanup.

</frozen-after-approval>

## Implementation Notes

Reuse Rust's readiness supervisor and existing Memory journal/ownership/leases. Compose opt-in is the host Memory storage path alongside the existing operator FileStore setting. Use the existing FileStore binding/write receipt check and the guarded legacy directory port. Preserve postcommit-only work, skip work after cancellation, and let the existing job-specific HTTP processing take precedence briefly over a background claim. Runtime Memory notifications are separately owned and not made up by this route.

## Plan Change Log

## Review Triage Log

- High, patched. An empty or partial existing directory could otherwise terminalize unlinked legacy receipts as absent. Bind the volume to its own persistent marker and FileStore registry record, verify all known legacy locators at first activation, and validate the same opened directory marker before unlink. The true native-server test rejects empty and partial substitutes before claiming, and rejects replacement after binding.
- Medium, patched. Job freshness must be measured from enqueue and not from the originating transaction start. A PostgreSQL regression waits inside a transaction before inserting and confirms the synchronous claim retains priority.
- Medium, patched. Check cancellation between each postcommit job so a request in graceful shutdown does not start another deletion.

## Verification

- Synchronized isolated PostgreSQL with real native server, separate synthetic file roots, restart or expired lease, authenticated Contact DELETE and refusal, durable receipts and exact persisted bytes, no replay after restart.
- Targeted Memory and Contact tests and Compose resolution checks.
- `APP_ENV=dev make docs-prepare` and `git diff --check`.

The exact assembled native candidate `sha256:1a19cf09847d4ffe5424d85c39cdc33192d624cdb697ff3135377ce033a49876` passed the real route, volume-rejection, restart/expired-lease, historical count and no-replay probes. Four targeted PostgreSQL tests, Compose opt-in and default mount validation, FR/EN documentation and `git diff --check` passed. No unrelated integration suite or live deployment was run.
