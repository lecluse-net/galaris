"""Source and Desktop publication are independent, with a mandatory security gate."""

from pathlib import Path

import pytest
import yaml


WORKFLOWS = Path(__file__).resolve().parents[2] / ".github/workflows"
RELEASE_WORKFLOWS = ("publish-release.yml", "publish-desktop.yml")
RELEASE_COMMANDS = ("gh release create", "gh release upload", "gh release edit")


def _workflow(filename):
    return yaml.safe_load((WORKFLOWS / filename).read_text())


def _checkout(job):
    return next(step for step in job["steps"] if step.get("uses", "").startswith("actions/checkout@"))


@pytest.mark.parametrize("filename", RELEASE_WORKFLOWS)
def test_every_automated_publication_depends_on_the_release_check(filename):
    workflow = _workflow(filename)
    jobs = workflow["jobs"]
    gates = {key for key, job in jobs.items()
             if any("make release-check" in step.get("run", "") for step in job.get("steps", []))}
    assert gates == {"preflight"}, "Publication must have a mandatory release check"
    publishing_jobs = {key: job for key, job in jobs.items()
                       if any(action in step.get("run", "")
                              for step in job.get("steps", []) for action in RELEASE_COMMANDS)}
    assert set(publishing_jobs) == {"publish"}
    for key, job in publishing_jobs.items():
        needed = job.get("needs", [])
        needed = {needed} if isinstance(needed, str) else set(needed)
        assert gates & needed, f"{key} bypasses the release check"
        assert "always()" not in job.get("if", ""), "Publication cannot run after a failed prerequisite"
        assert _checkout(job)["with"]["ref"] == "${{ needs.preflight.outputs.commit }}", "Publish the qualified commit"
        assert job["env"]["RELEASE_COMMIT"] == "${{ needs.preflight.outputs.commit }}"
        assert "FETCH_HEAD^{commit}" in "\n".join(step.get("run", "") for step in job["steps"])


def test_server_release_tags_publish_only_source():
    server, desktop = (_workflow(filename) for filename in RELEASE_WORKFLOWS)
    # PyYAML resolves the Actions key `on` as a YAML 1.1 boolean.
    assert server[True]["push"]["tags"] == ["[0-9]+.[0-9]+.[0-9]+"]
    assert desktop[True]["push"]["tags"] == ["desktop-[0-9]+.[0-9]+.[0-9]+"]
    assert server["jobs"]["publish"]["needs"] == "preflight"
    assert set(server["jobs"]) == {"preflight", "publish"}
    steps = server["jobs"]["publish"]["steps"]
    commands = "\n".join(step.get("run", "") for step in steps)
    assert all(not step.get("uses", "").startswith("actions/download-artifact@") for step in steps)
    assert "CHANGELOG.md" in commands
    assert "gh release upload" not in commands
    assert ".isDraft and (.assets | length == 0)" in commands
    assert 'gh release edit "$RELEASE_TAG" --draft=false --latest' in commands


def test_desktop_builds_are_qualified_and_published_as_one_complete_release():
    jobs = _workflow("publish-desktop.yml")["jobs"]
    source = next(step["run"] for step in jobs["preflight"]["steps"] if step.get("id") == "source")
    assert all(file in source for file in ("desktop/package.json", "desktop/package-lock.json"))
    assert '.packages[""].version == $version' in source
    gate = next(step for step in jobs["preflight"]["steps"] if step.get("run") == "make release-check")
    assert gate["env"]["RELEASE_REF"] == "${{ steps.source.outputs.commit }}"
    desktop = jobs["desktop"]
    assert desktop["needs"] == "preflight"
    platforms = desktop["strategy"]["matrix"]["os"]
    assert any(platform.startswith("ubuntu-") for platform in platforms)
    assert any(platform.startswith("windows-") for platform in platforms)
    assert _checkout(desktop)["with"]["ref"] == "${{ needs.preflight.outputs.commit }}"
    build = next(step for step in desktop["steps"] if "electron-builder" in step.get("run", ""))
    assert "--publish never" in build["run"]
    assert "--x64" in build["run"]
    assert "extraMetadata.version" not in build["run"]
    assert "runner.os == 'Windows' && '1'" in build["env"]["DESKTOP_REQUIRE_SIGNING"]
    signature = next(step for step in desktop["steps"] if "Get-AuthenticodeSignature" in step.get("run", ""))
    assert signature["if"] == "runner.os == 'Windows'"
    assert "throw" in signature["run"]
    publish = jobs["publish"]
    assert set(publish["needs"]) == {"preflight", "desktop"}
    assert "tag" not in publish["concurrency"]["group"], "All Desktop versions share the publish lock"
    publication = next(step["run"] for step in publish["steps"] if "gh release create" in step.get("run", ""))
    for suffix in ("-x64.exe", "-x64.exe.blockmap", "-x86_64.AppImage", "-amd64.deb", "latest.yml", "latest-linux.yml"):
        assert suffix in publication
    assert publication.index("Missing or empty Desktop release asset") < publication.index("gh release create")
    assert publication.index("verify-desktop-update-manifest.rb") < publication.index("gh release create")
    assert 'ruby "$verify_manifest" latest.yml "$DESKTOP_VERSION" "${assets[0]}"' in publication
    assert 'ruby "$verify_manifest" latest-linux.yml "$DESKTOP_VERSION" "${assets[2]}" "${assets[3]}"' in publication
    assert 'gh release create "$DESKTOP_TAG" --verify-tag --draft --latest=false' in publication
    assert publication.index("gh release create") < publication.index("gh release upload")
    assert publication.index("gh release upload") < publication.index("gh release view") < publication.index("gh release edit")
    assert "--clobber" not in publication
    assert 'gh release edit "$DESKTOP_TAG" --draft=false --latest=false' in publication


def test_full_quality_keeps_all_browsers_and_requires_explicit_opt_in():
    jobs = _workflow("quality.yml")["jobs"]
    browser_job = jobs["chat-e2e"]
    assert browser_job["strategy"]["matrix"]["browser"] == ["chromium", "firefox", "webkit"]
    assert browser_job["strategy"]["fail-fast"] is False
    assert not browser_job.get("continue-on-error", False)
    command = next(step["run"] for step in browser_job["steps"] if "make tests-e2e" in step.get("run", ""))
    assert "--project=${{ matrix.browser }}" in command
    assert "chat-e2e" in jobs["required"]["needs"]
    assert jobs["required"]["if"] == "always()"
    for key in ("providers", "backend-tests", "frontend-components", "chat-e2e", "restore"):
        assert "workflow_dispatch" in jobs[key]["if"]
        assert "inputs.full == true" in jobs[key]["if"]
        assert not jobs[key].get("continue-on-error", False)


def test_security_gate_contains_only_security_scans():
    jobs = _workflow("security.yml")["jobs"]
    assert set(jobs["required"]["needs"]) == {"source", "images"}
    assert all(not jobs[key].get("continue-on-error", False) for key in ("source", "images"))
