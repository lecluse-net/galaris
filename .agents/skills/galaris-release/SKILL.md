---
name: galaris-release
description: Prepare Galaris server and Desktop versions, changelogs, release qualification, tags and publication. Use for explicit release work.
---

# Galaris releases

Publication requires explicit user authorization. Never edit production files.

- Follow [Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html) for releases:
  `MAJOR.MINOR.PATCH`. Use patch increments for compatible fixes, minor increments for
  compatible additions, and major increments for incompatible public API changes once stable.
  Versions `0.x.y` denote initial development with an unstable public API. Server release tags
  use the version without a `v` prefix, for example `0.1.0`, `0.2.0`, and `0.3.0`.
  Never move or replace a published tag. Preserve historical `0.1` and `0.2` tags as
  compatibility aliases of `0.1.0` and `0.2.0`.
- Version the Galaris Desktop installers independently of server releases. For every new
  binary release, increment Desktop SemVer from the last published Desktop release and
  keep `desktop/package.json` and both root version fields in `desktop/package-lock.json`
  in sync. Use the same version for the `desktop-X.Y.Z` tag, all installers and update
  metadata. A server release or local test build does not require a Desktop version bump.
  Never replace published installers or mark Desktop as the repository's latest release.
- Before creating or pushing a release tag, run `make release-check RELEASE_REF=<commit>`
  on the final committed source. It requires a successful Security workflow for that
  exact commit and a fresh source scan. Missing, failed, cancelled or pending security
  evidence blocks publication; report the blocking result before publishing. HIGH/CRITICAL
  vulnerabilities (including unfixed ones), detected secrets and SAST errors block release.
  Functional Quality results are reported separately and do not gate source publication.
  Automatic Quality runs quick checks; complete functional suites require explicit opt-in.
  Never describe an unrun, interrupted or failing functional suite as passing. Publish
  GitHub Releases through the guarded workflow for each product (`Publish release` or
  `Publish desktop`) rather than bypassing it in the UI.
- Update `CHANGELOG.md` only when the user explicitly requests it, normally before each
  publication. Do not update it incrementally during feature work, fixes, or routine
  documentation changes. On request, review the full range since the previous release and
  curate a coherent English description of notable user- and administrator-facing effects;
  omit cosmetic adjustments and internal maintenance. Follow
  [Keep a Changelog](https://keepachangelog.com/en/1.1.0/): newest version first, linked
  version headings, actual publication dates in `YYYY-MM-DD`, and applicable `Added`,
  `Changed`, `Deprecated`, `Removed`, `Fixed`, and `Security` sections. Keep prepared future
  changes under `Unreleased` until publication. Describe incompatibilities and required
  upgrade actions without copying the Git log.

Tie qualification results to the tested bundle. Check `QUALIFICATION.json` and
`UPGRADE_QUALIFICATION.json` from `.github/workflows/release-artifact.yml` for images
and upgrade paths. Report functional journeys exercised on those images separately.
