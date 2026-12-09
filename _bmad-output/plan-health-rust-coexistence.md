---
title: 'Serve coexistence health probes through Rust'
type: feature
ticket: ''
created: '2026-12-09'
status: built
baseline_revision: 'f6dc3bda27754ff5bbcba89309817350cc08ee49'
route: oneshot
route_source: auto
risk: medium
review: quick
review_source: pinned
lenses_ran: ['quick']
review_loop_iteration: 0
context: ['pilot-rust/README.md', 'back-rust/src/core/health.rs']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** The edge still sends health requests to Python alone, which cannot report whether the migrated Rust surface is available.

**Approach:** Serve the three public probes through Rust in the isolated coexistence stack. Verify liveness without dependencies and require both Python and Rust readiness for the public readiness probe, while retaining independent container probes and named Python diagnostics. Show a public 503 when Python fails and prove local Rust stays ready. No ordinary startup change, data migration, or HTTP failover.

</frozen-after-approval>

## Implementation Notes

The existing health module owns local PostgreSQL readiness and the wire shape; native Rust and Python probes remain unchanged. The coexistence edge maps its exact readiness GET to a separate private aggregator path, reusing the existing Nginx map. The Python probe is a bounded request to the internal Compose service, without forwarded credentials or redirects. No runtime configuration or shared-schema change is needed for this isolated deployment.

The initial image reproduced a Reqwest startup panic with the repository's `rustls-no-provider` configuration. Restored both pilot containers before requalifying the corrected binary, which installs the same Ring provider as the existing outbound clients.

## Plan Change Log

## Review Triage Log

- Medium, patch. The internal Python probe uses one IP-level rate-limit key. Coalesce concurrent checks and reuse a completed observation for one second, including failed observations. Verify a burst through Nginx with Python's real access log.
- Low, deferred. A stalled listening upstream inherits the existing generic API read timeout. The previous Python-owned health routes inherited the same timeout, and the independent native container probes and test clients apply their own shorter deadlines. No broad proxy timeout change in the pilot migration.

## Verification

- Compile the updated Rust image using the isolated Docker build and check test sources.
- Probe both synthetic stacks through Nginx. Interrupt and recover Python, interrupt PostgreSQL on a synthetic stack, verify the local Rust probe, and confirm explicit fallback and unchanged neighbouring paths. Verify no Rust-to-Python replay when Rust stops.
- `APP_ENV=dev make docs-prepare` and `git diff --check`.

The resulting image `sha256:bb731a1f0bd4b253c4d919f0ea8e5682f1b1f2dec87680fcb2b810d128eb92cd` passed both isolated HTTP recipes. A 12-request burst made one Python probe. Six native health tests passed through the focused Docker test harness. Documentation preparation and `git diff --check` passed. No full-suite or production qualification.
