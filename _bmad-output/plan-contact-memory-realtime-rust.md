---
title: 'Notify authorized Memory clients when native Rust forgets a Contact'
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
context: ['back-rust/src/app/memory/forgetting.rs', 'back-rust/src/app/realtime.rs', 'back-rust/src/core/websocket.rs']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem:** Native Rust commits Contact forgetting but never invalidates subscribed Memory views, which can retain state for removed contacts and private notes.

**Approach:** One commit-gated `memory.invalidate` per committed forget, with the durable mutation's agent reference confined to PostgreSQL. Only explicitly subscribed clients with live Memory access and current scope over the affected agent receive an empty signal. Failed or rolled-back deletes remain silent. Verify the actual native HTTP and Socket.IO path without expanding the coexistence transport or the Memory UI.

</frozen-after-approval>

## Implementation Notes

The existing Memory client responds to an empty invalidation. Compose a Memory-owned policy alongside Process and LLM and reuse the native Memory read privilege list. Check the owning agent and Memory privileges in the same live read transaction. No event fields for Contact or Memory IDs, event count, or content are accepted or emitted. Real native recipe uses the same mounts and worker as the previous tranche, with separately scoped synthetic subscribers.

## Plan Change Log

## Review Triage Log

- Low verification gap, patched. The network recipe is complementary evidence, not the only check. Extend the existing tracked Contact server test to assert the committed PostgreSQL notice, no duplicate, registered Memory policy, exact redaction for the owner and denial to a foreign Memory reader.

## Verification

- Isolated native PostgreSQL, actual Contact DELETE and Socket.IO, with owner, global reader, foreign Memory reader and non-subscriber. Check no notification for rollback and denial and a single minimal signal after commit.
- `git diff --check`.

The real native server at `sha256:1ad8b658f573334b9f91c05c9b00b124b68e7f596a9d49f2e163984d23c63e69` passed the Socket.IO scenario including revoke while connected. The preceding image times out waiting for the same notice. Four targeted PostgreSQL tests passed with the new tracked notice assertions. No assembled browser Memory journey, full suite, coexistence cutover or production deployment.
