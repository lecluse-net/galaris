---
title: Independent Galaris Desktop releases
type: feature
ticket: ''
created: '2026-12-09'
status: built
baseline_revision: '9611303248b94f057201bef010cd36d8ed8c288c'
route: full
route_source: auto
risk: high
review: quick
review_source: pinned
lenses_ran: [quick]
review_loop_iteration: 0
context: [AGENTS.md, project/decisions/0292-desktop-client.md, docs/fr/dev/desktop.md]
---

<frozen-after-approval reason="human-owned intent — do not modify unless human renegotiates">

## Intent

**Problem.** The server release process currently chooses the desktop binary version and blocks the server on Windows signing. The desktop builds already available in the checkout are not suitable for official publication.

**Approach.** Give the Desktop binaries independent tags, build all packages from the qualified commit, and publish them together. Success is a publishable GitHub Actions path for Desktop 0.4.0 followed by 0.4.1 without releasing the server, with the update client following only desktop releases.

## Boundaries & Constraints

**Always.** Preserve exact-commit Security and fresh source scans, Windows signing, immutable published releases, platform formats, internal version equality, and the explicit restart decision. Keep unrelated worktree edits, conflicts and staged changes untouched. Build from sources, never reuse the previous local packages.

**Never.** Bump the server version, change the server update contract, or make a desktop package the repository's latest server release. Do not tag, commit, push or publish from a conflicted index or bypass any release gate. Do not include recent Desktop application changes from another branch in this workflow-only implementation.

</frozen-after-approval>

## Code Map

- `.github/workflows/publish-release.yml` has the security preflight, curated server notes, and the currently coupled desktop matrix and upload. Preserve source publication only here. `.github/workflows/desktop.yml` is preview-only and needs no change.
- `desktop/package.json`, `desktop/package-lock.json`, and `desktop/electron-builder.cjs` own package versions, Windows signing and packaging. Validate the dedicated tag against both manifest and lock, and never inject a version override.
- `desktop/src/main.ts` and `desktop/src/updates.ts` own update startup, state, concurrency and install confirmation. Keep electron-updater as the installer and checksum/signature verifier. Resolve the feed against the fixed GitHub repo, selecting only stable `desktop-X.Y.Z` releases, never server tags or a remote server URL.
- `back/tests/test_release_publication.py` encodes CI boundaries. Extend for both workflows. `desktop/tests/updates.test.ts` and platform tests cover update state and downloads from a synthetic feed. Add targeted synthetic tests for release discovery.

## Tasks & Acceptance

**Execution:**

- [x] `.github/workflows/publish-release.yml`, `.github/workflows/publish-desktop.yml` — split source and desktop releases. Check tag, qualified SHA, package and lock versions, and nonempty complete asset set. Keep Windows signing mandatory. Check version increases against published desktop releases, leave existing releases untouched, and publish desktop with `--latest=false`.
- [x] `desktop/src/main.ts`, `desktop/src/updates.ts`, `desktop/src/updateFeed.ts` and desktop tests — resolve only newer stable tags, ordered numerically, point electron-updater at that release's own channel manifests, and verify failures and retry without introducing downgrade or installation changes.
- [x] `back/tests/test_release_publication.py` — ensure each publishing job directly needs the security gate, and ensure the server and desktop workflows trigger on distinct tag types; validate desktop's platform build and draft-before-upload flow.
- [x] `Makefile`, `bin/update-source.sh` and `bin/test-update-git.sh` — hide Desktop tags from server version discovery and server build identity while preserving explicit source selection. The Git update regression test passed with real synthetic tags.
- [x] `AGENTS.md`, bilingual developer and user desktop guides, decision 0292 — document release tags, independent versions, build and download locations. Restore the previously agreed version bump rule if this branch lacks it. Preserve all unrelated changes.

**Acceptance Criteria:**

- When a `desktop-0.4.0` tag points to a qualified commit with that package version, both x64 platforms build that commit and one desktop release publishes all three installers and their update metadata.
- When the tag and manifest disagree, a guard fails, signing is absent, or packaging is incomplete, the workflow exposes no incomplete release.
- When a server tag and Desktop tags coexist, the server workflow publishes source independently and the client discovers only the highest newer stable Desktop version.

## Implementation Notes

- The pre-existing Git conflict was resolved by an independent commit while work was underway. Release changes remain local and separate from that commit.
- The docs preparation checked 553 pages, then the global architecture guard flagged a pre-existing `TODO` in the BMad project-context skill. No generated map was overwritten.
- The desktop publish shell was replayed against a synthetic GitHub boundary. A complete asset set was published in draft/upload/verify order, while a missing asset, moved tag and non-incremented Desktop version each blocked publication.
- After the checkout returned to `rust2`, fresh 0.4.0 Linux x64 and Windows x64 builds included the recent tab-closure change. Linux package smoke passed. Both generated update manifests were accepted by the same verifier as CI, covering all three installer digests. The local Windows build is unsigned.
- Both publication workflows and the preview workflow passed actionlint. The six targeted publication contract tests and twelve manifest cases passed. No tag or GitHub release was created.
- Final `make tests-desktop` on `rust2` passed all 20 unit and 17 Electron tests, including the recent explicit tab closure journey.

## Plan Change Log

## Review Triage Log

| Verdict | Route | Evidence |
|---|---|---|
| High | Patched | GitHub CLI `--notes-from-tag` needs a local tag, but the pinned checkout and ref verification keep only `FETCH_HEAD`. Use explicit Desktop release notes. |
| Medium | Patched | The packaged Linux updater now explicitly chooses `AppImageUpdater` for AppImage. The builder's shared unpacked directory can contain a Debian package marker. |
| Medium | Patched | Checking a manifest's version alone would allow unusable download metadata. Both manifests now require exact paths, sizes, and hashes before creating a draft. |
| False in production | No change | The unsupported download event seen in desktop tests is injected by the existing unbundled Electron test seam. The disabled/manual production paths do not call the engine to start a download or install. |

## Design Notes

Use namespaced tags in the existing public repository rather than another repository or a mutable pointer. The client can resolve a fixed release-asset URL after filtering releases by the desktop namespace. Public release metadata must never let a selected Galaris server redirect the updater.

## Verification

- `make tests-desktop` and targeted release publication tests. Check shell/YAML and `git diff --check`.
- Run `make docs-prepare` without overwriting existing generated-map changes; diagnose an unrelated checkout conflict rather than including it in the diff.
- When publishing is possible, verify publicly visible files and package metadata on GitHub. Otherwise report the concrete gate that remains.
