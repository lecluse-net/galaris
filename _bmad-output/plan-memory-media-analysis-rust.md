---
title: 'Admit legacy media analyses against their live sources in native Memory'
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

The native Memory browser can display a stored media analysis only when every
recorded source is still readable to the selected Agent and attests to the
analysed bytes. Follow File Share's existing immutable attachment exception.
Fail closed on malformed, signed, missing, changed or revoked sources. Preserve
page order and counts when final managed-source admission omits an analysis and
never call a provider for analyses outside the selected page. Distinguish an
unimplemented check from a disproved source, and recheck the selected Memory
revision and live source rights after any provider I/O.

</frozen-after-approval>

## Code map

- `back/app/file_share/resource_analysis.py` is the persisted metadata and
  checksum contract. `back/app/memory/admission.py` rechecks the selected hits.
- Document owns parent ACLs, aliases and attachment identity. File Share owns
  URI dispatch and Console checksum reads. Memory selects the page and applies
  the witnesses against its original revisions without a Python fallback.
- Read under a short SQL snapshot, release it before any SSH work, then apply
  the observations only under the same current binding and a fresh snapshot.

## Verification

- Exercise native Browse on disposable PostgreSQL for a local attachment, a
  changed digest, a foreign source, an empty dependency map and pagination.
- Exercise a synthetic Console file against real OpenSSH, including an edited
  dependency of a multipart analysis.

Ten targeted Rust tests passed, including six with disposable PostgreSQL. The
Document SQL facet also passed a separate 14-case synthetic matrix. The assembled
server on `sha256:03953233568c57de022a9ec28b5d44e98bfaf2c5bdd2eef793afa93156817dce`
returned valid multipart analyses over a single OpenSSH session. It removed a
result after a same-size edit without backfilling the page, and omitted an analysis
after its original connection was disabled during a failing probe. The previous
image returned 501 for the same valid fixture. Evidence is under
`artifacts/memory-media-qualification/`.

## Review

- Reject malformed escapes, non-Web parent traversal, retired schemes and
  unsigned HTTPS references with an empty or credential-bearing authority
  before deciding that a provider is unimplemented.
- Native attachment descriptors apply the same authorization and immutable
  registry rules as Python File Share. They do not read disk content. The
  registry-based tests do not attest disk integrity or physical availability.
- Native binary Document roots still need a disk-backed source proof. The
  route reports that check as unimplemented instead of trusting an inline
  digest or projecting the analysis. Chat and remote provider checks remain
  separate work.
