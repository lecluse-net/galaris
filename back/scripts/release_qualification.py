"""Bind local qualification evidence to immutable images and the upgrade source."""

import argparse
import hashlib
import json
import re
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any


def image_ids(directory: Path) -> dict[str, str]:
    images: dict[str, str] = {}
    for line in (directory / "IMAGE_IDS").read_text().splitlines():
        digest, tag = line.split()
        if tag in images or not digest.startswith("sha256:"):
            raise ValueError("Invalid or duplicate release image identity")
        images[tag] = digest
    return images


def backend_image(directory: Path, prefix: str) -> str:
    candidates = [digest for tag, digest in image_ids(directory).items() if tag.startswith(prefix)]
    if len(candidates) != 1:
        raise ValueError(f"Release must contain exactly one {prefix.removesuffix(':')} image")
    return candidates[0]


def validate_upgrade(directory: Path) -> dict[str, Any]:
    evidence: dict[str, Any] = json.loads((directory / "UPGRADE_QUALIFICATION.json").read_text())
    if evidence.get("candidate_rust_image") != backend_image(directory, "galaris-release-rust-back:"):
        raise ValueError("Upgrade evidence does not match the candidate Rust companion")
    reference = directory / "REFERENCE_IMAGE_ID"
    if not reference.is_file() or any(tag.startswith("galaris-release-back:") for tag in image_ids(directory)):
        raise ValueError("Legacy release format. Rebuild and requalify a standalone Rust bundle.")
    reference_id = reference.read_text().strip()
    if not reference_id.startswith("sha256:") or evidence.get("candidate_image") != reference_id:
        raise ValueError("Upgrade evidence does not match the candidate reference fixture")
    if not evidence.get("previous_image", "").startswith("sha256:"):
        raise ValueError("Upgrade evidence requires the previous immutable image")
    previous_rust = evidence.get("previous_rust_image", "")
    if previous_rust and not previous_rust.startswith("sha256:"):
        raise ValueError("Upgrade evidence must identify the previous Rust companion by immutable image")
    if evidence.get("convergence") != "passed" or evidence.get("restoration") != "passed":
        raise ValueError("Upgrade and coordinated restoration must both have passed")
    if not evidence.get("tests_commit") or not evidence.get("tests_sha256"):
        raise ValueError("Upgrade test provenance is missing")
    return evidence


def validate_promotion(directory: Path, installed: str, installed_rust: str = "") -> None:
    if re.fullmatch(r"[0-9a-f]{40}", (directory / "SOURCE_COMMIT").read_text().strip()) is None:
        raise ValueError("A working-tree qualification is not a committed release")
    upgrade = validate_upgrade(directory)
    qualification = json.loads((directory / "QUALIFICATION.json").read_text())
    if qualification.get("images") != image_ids(directory):
        raise ValueError("Qualification belongs to different images")
    if qualification.get("standalone") != "rust-only-v1":
        raise ValueError("Release lacks standalone Rust qualification. Rebuild and requalify the bundle before upgrading.")
    digest = hashlib.sha256((directory / "UPGRADE_QUALIFICATION.json").read_bytes()).hexdigest()
    if qualification.get("upgrade_sha256") != digest:
        raise ValueError("Upgrade evidence changed after qualification")
    qualified_pairs = {
        (upgrade["previous_image"], upgrade.get("previous_rust_image", "")),
        ("", upgrade["candidate_rust_image"]),
    }
    # A standalone installation has no persistent Python tools container.
    # The caller verifies the installed deployment label before using this path.
    qualified_pairs.update({("", rust) for _, rust in qualified_pairs if rust})
    if (installed or installed_rust) and (installed, installed_rust) not in qualified_pairs:
        raise ValueError("Installed backend images differ from the qualified previous pair; rehearse this upgrade first")


def validate_compose(directory: Path, config: dict[str, Any]) -> None:
    services = config.get("services", {})
    required = {"rust-backend": "rust-back", "frontend": "front"}
    optional = {"browser-executor": "browser-executor", "browser-secrets": "browser-executor",
                "ssh-executor": "ssh-executor", "code-executor": "code-executor", "code-secrets": "code-executor"}
    for service, component in (required | optional).items():
        if service in optional and service not in services:
            continue
        selected = services.get(service, {})
        if (selected.get("image") != backend_image(directory, f"galaris-release-{component}:")
                or selected.get("build") is not None or selected.get("pull_policy") != "never"):
            raise ValueError(f"Effective Compose must select the qualified immutable image for {service}")
    if services["rust-backend"].get("command") != []:
        raise ValueError("The release must start the standalone Rust API without arguments")
    for service in ("rust-backend", "frontend"):
        if "backend" in services[service].get("depends_on", {}):
            raise ValueError(f"{service} must not depend on the offline tools")
    validate_backend_environment(config)


def validate_backend_environment(config: dict[str, Any]) -> None:
    services = config.get("services", {})
    python = services.get("backend", {}).get("environment", {})
    rust = services.get("rust-backend", {}).get("environment", {})
    # Offline configuration checks must inspect the same settings as the live server.
    # Empty values are significant, including APP_ENV where only "dev" enables development.
    allow_empty = {
        "POSTGRES_PASSWORD", "APP_ENV", "APP_HOST", "WEBRTC_ICE_URLS", "WEBRTC_TURN_HOST",
        "WEBRTC_TURN_RELAY_IP_RESOLVED", "WEBRTC_TURN_SHARED_SECRET",
    }
    for name in (
        "POSTGRES_HOST", "POSTGRES_PORT", "POSTGRES_DB", "POSTGRES_USER", "POSTGRES_PASSWORD", "ENCRYPTION_MASTER_KEY",
        "APP_ENV", "APP_HOST", "WEBRTC_TURN_MODE", "WEBRTC_ICE_URLS", "WEBRTC_TURN_HOST", "WEBRTC_TURN_PORT",
        "WEBRTC_TURN_RELAY_IP_RESOLVED", "WEBRTC_TURN_SHARED_SECRET", "WEBRTC_TURN_TTL_SECONDS",
    ):
        value = python.get(name)
        if not isinstance(value, str) or (not value and name not in allow_empty) or value != rust.get(name):
            raise ValueError(f"Effective Compose must supply the same {name} to the storage model and Rust server")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("mode", choices=("record-upgrade", "check-upgrade", "qualify", "promote"))
    parser.add_argument("directory", type=Path)
    parser.add_argument("--previous", default="")
    parser.add_argument("--previous-rust", default="")
    parser.add_argument("--candidate", default="")
    parser.add_argument("--candidate-rust", default="")
    parser.add_argument("--tests-commit", default="")
    parser.add_argument("--tests-sha256", default="")
    parser.add_argument("--installed", default="")
    parser.add_argument("--installed-rust", default="")
    parser.add_argument("--compose-config", action="store_true", help="Validate the effective Compose JSON on stdin")
    parser.add_argument("--standalone-tested", action="store_true")
    args = parser.parse_args()
    directory: Path = args.directory
    if args.mode == "record-upgrade":
        evidence = {
            "version": 2, "created_at": datetime.now(timezone.utc).isoformat(),
            "previous_image": args.previous, "candidate_image": args.candidate,
            "previous_rust_image": args.previous_rust, "candidate_rust_image": args.candidate_rust,
            "tests_commit": args.tests_commit, "tests_sha256": args.tests_sha256,
            "convergence": "passed", "restoration": "passed",
            "dataset": "restore_probe synthetic nonempty fixture; not a production-volume qualification",
            "backup": "quiescent coordinated database/files/keys", "external_harnesses": "not exercised",
        }
        (directory / "UPGRADE_QUALIFICATION.json").write_text(json.dumps(evidence, indent=2) + "\n")
        validate_upgrade(directory)
        for marker in ("QUALIFICATION.json", "TESTED_IMAGE_IDS"):
            (directory / marker).unlink(missing_ok=True)
        checksums: list[str] = []
        for name in ("SOURCE_COMMIT", "REFERENCE_IMAGE_ID", "IMAGE_IDS", "compose.release.yaml", "images.tar.gz", "UPGRADE_QUALIFICATION.json"):
            with (directory / name).open("rb") as source:
                checksums.append(f"{hashlib.file_digest(source, 'sha256').hexdigest()}  {name}\n")
        (directory / "SHA256SUMS").write_text("".join(checksums))
    elif args.mode == "promote":
        validate_promotion(directory, args.installed, args.installed_rust)
        if args.compose_config:
            validate_compose(directory, json.load(sys.stdin))
    else:
        validate_upgrade(directory)
        if args.mode == "qualify":
            if not args.standalone_tested:
                raise ValueError("Standalone Rust qualification is required")
            evidence = {
                "version": 2, "images": image_ids(directory), "standalone": "rust-only-v1",
                "tests_commit": args.tests_commit, "tests_sha256": args.tests_sha256,
                "upgrade_sha256": hashlib.sha256((directory / "UPGRADE_QUALIFICATION.json").read_bytes()).hexdigest(),
                "browser_workflows": "passed", "image_checks": "passed",
            }
            (directory / "QUALIFICATION.json").write_text(json.dumps(evidence, indent=2) + "\n")


if __name__ == "__main__":
    main()
