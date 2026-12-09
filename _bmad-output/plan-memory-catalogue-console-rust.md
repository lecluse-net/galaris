---
title: 'Verify current Console file catalogue items in native Memory'
type: feature
created: '2026-12-09'
status: built
baseline_revision: '4a2b4aee'
route: full
risk: high
review: quick
review_source: pinned
lenses_ran: ['quick']
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

The native Memory browser can display catalogued Console resources only under
the current account binding and after a read-only metadata check at the provider.
Restore catalogue eligibility before pagination and keep the original page
counts when final admission omits a vanished or changed resource. Recheck
privileges, binding and the selected revision after network I/O. A provider
outside the port or a transport failure is not proof of a missing file.

</frozen-after-approval>

Verify actual HTTP and Console metadata for a live file, missing file, old
binding and another Agent's file in an isolated PostgreSQL and OpenSSH fixture.

## Verification

Seven targeted tests passed. An assembled backend on
`sha256:2a381e1d602a0212e4b47a524782e7073bcdfdbe0f71b98269b8fa8bc92608dc`
returned the live file, excluded a missing file without changing the original
page totals, ignored old and foreign bindings, and omitted the file after the
binding changed during the SSH probe. The previous image returned 501 for
the same fixture. The local qualification scripts and logs are under
`artifacts/memory-catalogue-qualification/`.

## Scope

The provider probe confirms presence and file kind, as in the Python catalogue
reader. It does not refresh indexing metadata or attest to the current bytes.
The last snapshot checks the selected Memory revision and the persisted binding
before returning results. A probe that fails concurrently with a revocation can
still surface its provider error without returning any result.
