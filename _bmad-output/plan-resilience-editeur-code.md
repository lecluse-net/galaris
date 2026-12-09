---
title: 'Recover the code editor after transient interruptions'
type: bugfix
ticket: ''
created: '2026-12-09'
status: built
baseline_revision: 'f6dc3bda27754ff5bbcba89309817350cc08ee49'
route: oneshot
route_source: auto
risk: medium
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 0
context: ['AGENTS.md']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** An established editor warns after a single failed heartbeat. To the user, a brief network or remote-runtime error looks like a lost session and requires attention. A separate production 500 has not yet been attributed to an endpoint.

**Approach:** Verify again before warning about transient failures. Revalidate promptly on browser reconnection and on return to the tab. When the server declares the session unavailable, try the existing authorized recovery once without extending the hard session deadline. The user explicitly requested to remove the restart notice and previous-window navigation and to focus on VS Code only. Keep one window per editor. If a restarted editable runtime requires reloading that window, preserve it until explicit confirmation and successful revalidation.

**Success signal:** An interrupted heartbeat followed by recovery leaves the same unsaved draft usable without a warning or a click. Persistent failure or refusal still produces a warning. A real runtime restart never creates a second pane and never reloads an editable browser frame without confirmation.

</frozen-after-approval>

## Implementation Notes

One narrow journey, reusing the existing editor store, heartbeat and authorized resume API, and Playwright frame-retention fixtures. No production operation, increased session lifetime, or change in permissions. An inconclusive checkout probe now stays transient, while installation can still publish configuration without rebinding an unverified repository.

## Plan Change Log

## Review Triage Log

- 24-hour boundary (high): automatic recovery preserves the original creation time and refuses to publish a cookie when the deadline has elapsed.
- Unbounded retries (medium): scope the request deadline and reset cancellation to each editor. Queue a new check when a browser event occurs during a check.
- Draft safety (high): keep the current editable frame until confirmed reload and a fresh access check. This replaces the earlier two-frame design per the user's instruction. Continue renewing the lease while confirmation is pending.
- Launch wait (medium): maintain heartbeats before frame readiness without auto-resuming an unestablished frame.
- Deployment compatibility (medium): interrupted repository verification cannot authorize a target and does not block configuration for the verified editor runtime.
- Coverage (medium): assert the transient warning remains absent during the retry, automatic and explicit access denials, and confirmation or cancellation on mobile and desktop.
- Context and stale lease (high): bind reload consent to the workspace, session and frame. Lock and recheck the observed lease after remote I/O before changing it.
- Lost recovery response (high): a successful bearer heartbeat does not clear an unconfirmed editor cookie. Explicit recovery remains available without discarding the draft.

## Verification

**Commands:**
- Run the existing browser suite for the code workspace, first with a synthetic one-off failed heartbeat to establish the regression. Exercise persistent errors, a permission denial, and recovery with both frames retained.
- Run frontend type checking and `git diff --check`.

41 isolated Chromium scenarios and 86 backend tests passed. Frontend type checks, translation parity, editor-scoped Pyright, documentation preparation, and diff checks passed. The full type check still reports an existing error in the unrelated Memory module. No production deployment or commit was performed.
