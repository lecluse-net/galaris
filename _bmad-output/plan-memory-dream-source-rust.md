---
title: 'Admit live written and transcribed Dream evidence in native Memory'
type: feature
created: '2026-12-09'
status: built
baseline_revision: '4a2b4aee'
route: full
risk: high
review: quick
lenses_ran: ['quick']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

Native Browse can return an item derived from a conversation when all parts
of one evidence source still match the selected Agent's current conversation.
No stale or foreign evidence qualifies the item. Existing independent
evidence still suffices. File Share and externally analysed Documents are not
silently treated as absent or readable without their owning provider.

</frozen-after-approval>

Verify visible, stale, revoked, cross-Agent, malformed, multipart and
independently corroborated notes on PostgreSQL through native Browse.

## Review

- Read the marker on persisted sources even when the Memory item's copy is
  missing. A null validator with evidence is not independent corroboration.
- Use the exact Messenger service, encoded room and current attached file
  identity, not only the UUID suffix. Verify Unicode transcript trimming and
  hash written UTF-8 bytes without trimming.
- Evaluate evidence before counting and selecting pages. Apply the same
  decision to Document sources and inherited attachment/folder admission.
- Keep externally analysed Document evidence pending only after the current
  conversation and recorded analysis identity match.

All seven targeted tests passed. Compared to the prior native image, the
assembled backend on `sha256:487d249260025631e45e6d2013dcc069d6d6ad3f9201bd5a5b0005bb77174c86`
returned 200 instead of 501 for live written evidence and kept returning 200
with the derived note absent after the synthetic message was corrected.
