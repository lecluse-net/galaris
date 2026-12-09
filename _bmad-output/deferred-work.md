- source_plan: `plan-missing-file-document-projection.md`
  summary: Qualify startup when document summary reconciliation cannot read a file-backed current payload.
  evidence: The required Document summary reconciler opens bytes for active registered formats, including restored historical Text revisions that keep the Text format but store their payload as a file. It converged on the recovered copy, but this consumer is separate from the metadata-only graph projection fix.

- source_plan: `plan-onboarding-rust-coexistence.md`
  summary: Qualify shared HTTP protections and anonymous error localization before a real cutover.
  evidence: The Python API applies its configurable per-IP limit before authorization and uses the instance language for anonymous errors. The isolated Rust pilot has neither that shared rate policy nor the same language fallback. Do not infer this protection or localized parity from the successful loopback probes.

- source_plan: `plan-onboarding-rust-coexistence.md`
  summary: Qualify Onboarding readiness against legacy providers whose signed policy is no longer effective.
  evidence: Python may still count an active Chat model after its plugin declaration disappears, while Rust excludes a missing signed declaration. Preserve Rust's trust check and qualify the supported migration behavior with the actual plugin trust configuration and an upgraded synthetic database.

- source_plan: `plan-incidents-rust-coexistence.md`
  summary: Preserve configurable per-IP HTTP limits before opening the Incident pilot beyond loopback qualification.
  evidence: The Python endpoint checks `HTTP_RATE_LIMIT_PER_MINUTE` before authorization. The current pilot serves the Rust journal routes directly, without the corresponding 429 protection. This should be addressed as shared HTTP policy.

- source_plan: `plan-incidents-rust-coexistence.md`
  summary: Qualify Teams before its coexistence cutover.
  evidence: Python team writes refresh legacy folder inheritance and notify the Python-owned Document and Memory views. The Rust team projection in isolation is not yet a proof of those inherited-folder effects or delivery to Python WebSockets.

- source_plan: `plan-n8n-rust-coexistence.md`
  summary: Qualify the real n8n settings panel and shared HTTP policy before opening the pilot beyond loopback.
  evidence: The route probe exercises the API through Nginx, not a built SPA. Galaris ingress still does not apply the Python per-IP limit on Rust routes. The Rust n8n diagnostic deliberately bounds the full catalogue scan, which operators should verify with their pagination and latency expectations.

- source_plan: `_bmad-output/plan-health-rust-coexistence.md`
  summary: Bound the edge response deadline for a health backend that accepts TCP but stops answering HTTP.
  evidence: The generic Nginx API location uses a short connect timeout but a shared one-hour read timeout. Isolated tests verify a stopped Rust container and the local probe clients have independent deadlines. Exercise a stalled listener before an edge-wide deployment change.

- source_plan: `plan-contact-forget-cleanup-rust.md`
  summary: Match Contact forget reference counts for soft-deleted Messages and Work before enabling the route.
  evidence: Python counts all matching links. Rust's shared reference helper counts live rows, though ON DELETE SET NULL also removes archived links. Add synthetic counts without changing merge semantics inadvertently.
