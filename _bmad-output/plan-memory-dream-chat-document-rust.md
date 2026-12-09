---
title: 'Admit stored Chat document analysis evidence in native Memory'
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

Native Memory Browse admits a Dream extraction or interpretation based on a
Chat attachment only under the current Document delegation and the exact
original live message attachment, successful analysis and source version.
A Message, file or analysis belonging to a different Agent must never qualify
the evidence. A changed size or revoked authority removes it without replaying
the analysis. Older analyses with no version remain unversioned. A verified
independent source may still qualify the Memory item. Current external evidence
that needs an unported provider must not be reported as disproved or readable.

</frozen-after-approval>

## Code map

- Services owns live connection-local Document delegation. A unique active
  Document connection defaults to `personal` only when there is no local value.
- Messenger owns the original journal link and the current native Chat file
  fact. Chat exposes a nullable attachment size, not a checksum attestation.
- LLM owns the exact retained analysis identity and raw source version. Dream
  combines those facts and returns a decision before Browse selects the page.

## Verification

Replay valid, mismatched and unversioned evidence, revoked Chat and Document
authority, the wrong message and independent corroboration through native HTTP
against disposable PostgreSQL. Compare the same valid fixture before and after.

Twelve targeted Rust tests passed. The assembled native server on
`sha256:0fc483002909a116db3558885083fe7d8c1166aa5a7a94173c6205d423c6cd7f`
returned 200 with two matching sources where the preceding image returned 501.
It omitted the versioned source after the reported size changed and both sources
after Document delegation was revoked. Logs are in
`artifacts/memory-dream-chat-qualification/`.

## Review

- An external source stays pending only if its attached Service still has a
  possible File Share transport. Removing the last provider configuration
  denies that source instead of failing the entire Browse page with 501.
- The HTTP regression checks an absent `source_version`, both separate
  connection deactivations, and an original message that becomes pending while
  a published sibling still carries the attachment.
