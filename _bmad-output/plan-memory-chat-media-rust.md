---
title: 'Admit native Chat attachments as sources of stored Memory analyses'
type: feature
created: '2026-12-09'
status: built
baseline_revision: 'f3ec0ab7'
route: full
risk: high
review: quick
review_source: pinned
lenses_ran: ['quick']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

At the native Memory Browse HTTP entry point, a stored analysis with a live
native Chat attachment source is readable to the Agent that can resolve the
attachment. Check the unique active Chat account, instance and account channel
configuration, exact room and published attachment in the current canonical
journal. Reject forged, foreign, unpublished or removed attachments. A matching
`file://` checksum and a live Chat alias may also authorize the exact same
registered file when it is not owned directly. Revocation takes effect on the
next admission, without replacing page slots or changing the pre-admission count.

</frozen-after-approval>

## Code map

- Python File Share resolves the exact active Service connection and delegates
  to Messenger. Native Chat has a global gate and an inherited per-account
  gate. Its immutable attachment descriptor has no checksum. Managed `file://`
  still compares the disk registry checksum.
- Messenger owns the agent-scoped attachment relation. File Share supplies
  exact resource locators and selects which checked aliases may authorize a
  file. Memory reuses its existing source and page plumbing.
- Generic history names, external bridges, and Dream's separate LLM/Document
  evidence policy do not become authorized by this change.

## Verification

Compare before/after on the assembled HTTP backend and verify the exact agent,
room, URI, journal publication, managed alias, checksum, per-account and global
channel settings on disposable PostgreSQL.

Eleven targeted Rust tests passed. On disposable PostgreSQL the assembled
native backend changed HTTP 501 into 200 and returned only the published
attachment and its verified `file://` alias. Unpublishing the original message
or deactivating the connection removed both hits without changing the count.
Final native image
`sha256:24adcfcc4c358023f1a6492c2d243f4d2a91b337439f959cab9ae5001b429989`.
Evidence is recorded in `artifacts/memory-chat-media-qualification/`.

## Review

- Normalize attachment UUID spellings accepted by the stored-attachment lookup,
  including uppercase compact UUIDs. The HTTP regression checks this with a
  local room UUID while keeping the exact File Share alias-to-file match.
- Independently verify a wrong room on the same connection and revocation of a
  managed alias without detaching the direct Chat source.
- This check uses the canonical journal and live registry as descriptor
  evidence. It does not read a physical file or attest its bytes for `chat://`.
  Old filename references and Dream's separate analysis version checks remain
  unported.
