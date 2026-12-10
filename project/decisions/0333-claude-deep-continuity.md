# 0333 — Extend embedded Claude Deep continuity

Status: Accepted

Claude Deep reads the root `CLAUDE.md` through the same bound Console and File
Sharing path as its governed tools. The file is optional, bounded to 32,000
bytes and must resolve to its exact checkout path. The temporary SDK workspace
and native memory tool limits still apply.

`@steer` associates a new queued submission with the active Claude turn in
the same Deep session. The worker asks the SDK to interrupt after releasing
the active effect lock, subject to pending or unresolved authorizations. The
SDK transcript returned after interruption can resume in the next submission
under its own lease, inference limits, and tool authorization context. Ordinary
input instead stops an unanswered turn and replaces older queued input. An
already committed reply remains attached to its turn.

A completed Claude reply can seed a new Deep conversation for its requester.
The source room's checkout can be linked to the branch after rechecking the
current requester and agent grants. The Messenger journal is copied through
the selected reply, bounded to the last 50 terminal submissions. Approval
and effect journals stay with their executions. An encrypted SDK transcript
checkpoint at the selected reply allows native SDK forking on the next turn.
When the point has no checkpoint, the branch uses the copied conversation to
seed a fresh native session. Console working notes and Galaris Memory keep
their normal agent and requester scope across both conversations.
