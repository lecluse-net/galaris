"""Validate the application contracts of Rust-verified plugin bundle members."""

from dataclasses import dataclass
import re

from app.services.facade import validate_catalog_definitions
from app.services import ServiceCreate
from core import settings

from .contracts import Manifest
from .native_verification import BundleError as BundleError, VerifiedArchive, verify_archive


MAX_UPLOAD_BYTES = 2 * 1024 * 1024


@dataclass(frozen=True, slots=True)
class Bundle:
    manifest: Manifest
    signer: str
    digest: str
    presets: list[ServiceCreate]
    assets: dict[str, bytes]
    wasm_qualified: bool = False


def publisher_key(publisher: str) -> bytes | None:
    configured = settings.PLUGIN_TRUSTED_PUBLISHERS.get(publisher, "")
    if not re.fullmatch(r"[0-9a-fA-F]{64}", configured):
        return None
    return bytes.fromhex(configured)


def validate_presets(presets: list[dict[str, object]]) -> list[ServiceCreate]:
    try:
        return validate_catalog_definitions(presets)
    except ValueError as exc:
        raise BundleError("invalid_bundle") from exc


def read_bundle(content: bytes) -> Bundle:
    if len(content) > MAX_UPLOAD_BYTES:
        raise BundleError("archive_too_large")
    return bundle_from_verified(verify_archive(content, settings.PLUGIN_TRUSTED_PUBLISHERS))


def bundle_from_verified(verified: VerifiedArchive, *, wasm_qualified: bool = False) -> Bundle:
    try:
        manifest = Manifest.model_validate_json(verified.manifest)
    except ValueError as exc:
        raise BundleError("invalid_bundle") from exc
    return Bundle(manifest, verified.signer, verified.digest, validate_presets(verified.presets), verified.files,
                  wasm_qualified=wasm_qualified)
