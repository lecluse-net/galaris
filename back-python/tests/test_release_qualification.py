import hashlib
import json

import pytest

from scripts.release_qualification import validate_compose, validate_promotion, validate_upgrade


IMAGES = {"galaris-release-code-executor:test": "sha256:admin", "galaris-release-rust-back:test": "sha256:rust",
          "galaris-release-front:test": "sha256:front"}
SHARED_ENVIRONMENT = {
    "APP_ENV": "qualification",
    "APP_HOST": "https://app.example.invalid",
    "WEBRTC_TURN_MODE": "external",
    "WEBRTC_ICE_URLS": "turns:relay.example.invalid:5349",
    "WEBRTC_TURN_HOST": "relay.example.invalid",
    "WEBRTC_TURN_PORT": "5349",
    "WEBRTC_TURN_RELAY_IP_RESOLVED": "192.0.2.1",
    "WEBRTC_TURN_SHARED_SECRET": "synthetic-relay-secret",
    "WEBRTC_TURN_TTL_SECONDS": "7200",
    "POSTGRES_HOST": "db.example.invalid",
    "POSTGRES_PORT": "6543",
    "POSTGRES_DB": "synthetic",
    "POSTGRES_USER": "synthetic",
    "POSTGRES_PASSWORD": "synthetic-password",
    "ENCRYPTION_MASTER_KEY": "synthetic-master-key",
}


@pytest.fixture
def release_compose():
    return {"services": {
        "backend": {"environment": SHARED_ENVIRONMENT.copy()},
        "rust-backend": {"image": "sha256:rust", "pull_policy": "never", "command": [],
                         "environment": SHARED_ENVIRONMENT.copy()},
        "frontend": {"image": "sha256:front", "pull_policy": "never"},
    }}


def bundle(tmp_path, previous_rust=""):
    (tmp_path / "SOURCE_COMMIT").write_text("a" * 40)
    (tmp_path / "REFERENCE_IMAGE_ID").write_text("sha256:candidate\n")
    (tmp_path / "IMAGE_IDS").write_text("".join(f"{digest} {tag}\n" for tag, digest in IMAGES.items()))
    evidence = {"candidate_image": "sha256:candidate", "previous_image": "sha256:previous",
                "candidate_rust_image": "sha256:rust", "previous_rust_image": previous_rust,
                "convergence": "passed", "restoration": "passed", "tests_commit": "source", "tests_sha256": "test-content"}
    (tmp_path / "UPGRADE_QUALIFICATION.json").write_text(json.dumps(evidence))
    qualification = {"images": IMAGES, "standalone": "rust-only-v1",
                     "upgrade_sha256": hashlib.sha256((tmp_path / "UPGRADE_QUALIFICATION.json").read_bytes()).hexdigest()}
    (tmp_path / "QUALIFICATION.json").write_text(json.dumps(qualification))
    return evidence


def test_promotion_requires_the_qualified_previous_image(tmp_path):
    bundle(tmp_path)
    validate_promotion(tmp_path, "sha256:previous")
    # The fixture server is never an installed production backend.
    with pytest.raises(ValueError, match="Installed backend"):
        validate_promotion(tmp_path, "sha256:candidate", "sha256:rust")
    validate_promotion(tmp_path, "", "sha256:rust")
    with pytest.raises(ValueError, match="Installed backend"):
        validate_promotion(tmp_path, "", "sha256:another-version")
    with pytest.raises(ValueError, match="Installed backend"):
        validate_promotion(tmp_path, "sha256:another-version")
    with pytest.raises(ValueError, match="Installed backend"):
        validate_promotion(tmp_path, "sha256:candidate")

    bundle(tmp_path, previous_rust="sha256:previous-rust")
    validate_promotion(tmp_path, "sha256:previous", "sha256:previous-rust")
    validate_promotion(tmp_path, "", "sha256:previous-rust")
    with pytest.raises(ValueError, match="Installed backend"):
        validate_promotion(tmp_path, "sha256:previous", "sha256:rust")


def test_changed_candidate_cannot_reuse_qualification(tmp_path):
    bundle(tmp_path)
    images = IMAGES | {"galaris-release-rust-back:test": "sha256:other"}
    (tmp_path / "IMAGE_IDS").write_text("".join(f"{digest} {name}\n" for name, digest in images.items()))
    with pytest.raises(ValueError, match="candidate Rust companion"):
        validate_upgrade(tmp_path)


def test_reference_fixture_is_bound_to_evidence_and_never_promoted(tmp_path):
    bundle(tmp_path)
    (tmp_path / "REFERENCE_IMAGE_ID").write_text("sha256:different\n")
    with pytest.raises(ValueError, match="reference fixture"):
        validate_upgrade(tmp_path)
    bundle(tmp_path)
    with (tmp_path / "IMAGE_IDS").open("a") as images:
        images.write("sha256:candidate galaris-release-back:test\n")
    with pytest.raises(ValueError, match="Legacy release format"):
        validate_upgrade(tmp_path)


def test_legacy_bundle_without_rust_cannot_be_promoted(tmp_path):
    bundle(tmp_path)
    (tmp_path / "IMAGE_IDS").write_text("sha256:candidate galaris-release-back:test\n")
    with pytest.raises(ValueError, match="galaris-release-rust-back"):
        validate_promotion(tmp_path, "sha256:previous")


def test_effective_compose_must_pin_the_qualified_server(tmp_path, release_compose):
    bundle(tmp_path)
    for name in ("backend", "rust-backend"):
        service = release_compose["services"][name]
        service["environment"].update(
            APP_ENV="", WEBRTC_TURN_MODE="disabled", WEBRTC_ICE_URLS="",
            WEBRTC_TURN_RELAY_IP_RESOLVED="", WEBRTC_TURN_SHARED_SECRET="",
        )
    validate_compose(tmp_path, release_compose)
    release_compose["services"]["rust-backend"]["image"] = "galaris-release-rust-back:test"
    with pytest.raises(ValueError, match="rust-backend"):
        validate_compose(tmp_path, release_compose)


def test_promotion_rejects_pair_only_evidence_and_unpinned_frontend(tmp_path, release_compose):
    bundle(tmp_path)
    evidence = tmp_path / "QUALIFICATION.json"
    previous = json.loads(evidence.read_text())
    del previous["standalone"]
    evidence.write_text(json.dumps(previous))
    with pytest.raises(ValueError, match="standalone Rust qualification"):
        validate_promotion(tmp_path, "sha256:previous")
    release_compose["services"]["frontend"]["image"] = "galaris-release-front:test"
    with pytest.raises(ValueError, match="frontend"):
        validate_compose(tmp_path, release_compose)


@pytest.mark.parametrize("override", [{"build": {"context": "/test"}}, {"pull_policy": "always"}])
def test_effective_compose_must_not_rebuild_or_pull_runtime(tmp_path, release_compose, override):
    bundle(tmp_path)
    release_compose["services"]["rust-backend"].update(override)
    with pytest.raises(ValueError, match="rust-backend"):
        validate_compose(tmp_path, release_compose)


@pytest.mark.parametrize("service", ["frontend", "rust-backend"])
def test_offline_tools_cannot_be_a_runtime_dependency(tmp_path, release_compose, service):
    bundle(tmp_path)
    release_compose["services"][service]["depends_on"] = {"backend": {"condition": "service_healthy"}}
    with pytest.raises(ValueError, match="offline tools"):
        validate_compose(tmp_path, release_compose)


def test_release_requires_native_server_default_command(tmp_path, release_compose):
    bundle(tmp_path)
    release_compose["services"]["rust-backend"]["command"] = ["documentation", "revision"]
    with pytest.raises(ValueError, match="standalone Rust API"):
        validate_compose(tmp_path, release_compose)


@pytest.mark.parametrize("name", SHARED_ENVIRONMENT)
def test_effective_compose_rejects_split_targets_without_revealing_values(tmp_path, release_compose, name):
    bundle(tmp_path)
    distinct_value = "synthetic-different-value"
    release_compose["services"]["rust-backend"]["environment"][name] = distinct_value
    with pytest.raises(ValueError, match=name) as error:
        validate_compose(tmp_path, release_compose)
    assert distinct_value not in str(error.value)
    assert SHARED_ENVIRONMENT[name] not in str(error.value)


def test_modified_upgrade_evidence_cannot_reuse_qualification(tmp_path):
    evidence = bundle(tmp_path)
    evidence["tests_sha256"] = "changed"
    (tmp_path / "UPGRADE_QUALIFICATION.json").write_text(json.dumps(evidence))
    with pytest.raises(ValueError, match="changed after"):
        validate_promotion(tmp_path, "sha256:previous")


def test_working_tree_evidence_cannot_be_promoted(tmp_path):
    bundle(tmp_path)
    (tmp_path / "SOURCE_COMMIT").write_text("working-tree qualification")
    with pytest.raises(ValueError, match="not a committed release"):
        validate_promotion(tmp_path, "sha256:previous")
