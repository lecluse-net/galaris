---
title: 'Remove the generic VS Code recovery banner'
type: bugfix
ticket: ''
created: '2026-12-09'
status: built
baseline_revision: 'fe9c3dcff1cf506af240f361462a5f1c7ee0f2b6'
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

**Problem:** The earlier resilience fix shortened the generic connection warning but kept displaying it with a Retry button even when no useful action was possible.

**Approach:** Keep the embedded VS Code pane quiet during connection and access checks. Offer an action only for a confirmed need to reload VS Code or a launch that never loaded. Keep automatic retries bounded, preserve the current draft and permission checks, and commit the same fix to both branches.

**Success signal:** An interrupted, refused, or lost check does not show the old banner or Retry and never discards a loaded draft. On a confirmed restart, a single actionable reload offers the existing save/copy confirmation.

</frozen-after-approval>

## Implementation Notes

One shared pane and the existing recovery store serve desktop, mobile, and document dialogs. Reuse the Graphic Reference confirmation pattern. Update the existing Chromium scenarios and bilingual help instead of adding a parallel editor or changing the server API.

Reproduced the old banner in three isolated browser scenarios (503, 403, 410). Only a failed launch can reopen an unestablished frame. Existing edit frames expose reload after a verified restart or a verified recovery whose earlier restart reply was lost. Uncertain replies are retried on later reachable checks, once per check, without discarding the draft.

## Plan Change Log

## Review Triage Log

- Patched the consumer regression. The internal health flag still gates Chat repository context and is no longer used for the generic banner.
- Kept conservative restart handling. A lost first response can hide a real restart, so a later successful response cannot rule it out. An editable frame stays unchanged unless the user confirms a reload.
- Patched repeated reply loss. A transient failure permits automatic resume on a later reachable check, while a refusal is not repeatedly retried by the same recovery episode.
- The general manual recovery control is intentionally removed, including at the hard deadline. The guides preserve the 24-hour limit and describe how to reopen without losing copied changes.
- An explicit launch failure or an expired lease before loading can reopen VS Code. A gateway response with no iframe event and no failing heartbeat is an existing, separate observability limit.
- Fixed the fixture's scoped workspace reference before rerunning Chromium.

## Verification

**Commands:**
- `make tests-front-components ARGS='chat-code-workspace.spec.mjs --project chromium'` exercises the retained frame, refused access, and confirmed reload.
- Run frontend type and catalog checks, `make docs-prepare`, and `git diff --check`.

**Results:** 41 Chromium checks on `rust2` and 31 on `dev`, including mobile and desktop reload, passed. Frontend typing and translation catalogs passed on both branches. `docs-prepare` passed on `rust2`; on `dev` the maps and corpus checks passed but the existing BMAD TODO architecture check blocked the final result. Full typing on `rust2` remains blocked by a pre-existing Pyright error in Memory.
