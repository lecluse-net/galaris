"""A signed curated catalogue served from one operator-configured HTTPS origin."""

from datetime import datetime
from typing import Any, Literal

from pydantic import AwareDatetime, Field

from core import settings
from core.native_runtime import RuntimeFeature, run_core_rule

from .bundles import Bundle, read_bundle
from .contracts import Digest, Manifest, ManifestModel
from .native_verification import validate_signed_index

MAX_INDEX_BYTES = 1024 * 1024
SIGNATURE_BYTES = 64


class CatalogueRelease(ManifestModel):
    manifest: Manifest
    digest: Digest
    signer: Digest

    def preview(self) -> Bundle:
        return Bundle(self.manifest, self.signer, self.digest, [], {})


class CatalogueIndex(ManifestModel):
    format_version: Literal[1]
    sequence: int = Field(ge=1, le=2**53 - 1)
    issued_at: AwareDatetime
    expires_at: AwareDatetime
    releases: list[CatalogueRelease] = Field(max_length=128)
    revoked: list[Digest] = Field(max_length=2048)

    def current(self, now: datetime) -> bool:
        return self.issued_at <= now < self.expires_at


def _origin() -> tuple[str, str] | None:
    base, key = settings.PLUGIN_CATALOG_REMOTE_URL, settings.PLUGIN_CATALOG_REMOTE_PUBLIC_KEY
    if not (base or key):
        return None
    return base.rstrip("/") + "/", key


def _native(origin: str, action: dict[str, Any], *, timeout: float = 5) -> bytes:
    try:
        return run_core_rule(
            "plugin-remote-catalogue", {"origin": origin, **action},
            feature=RuntimeFeature.PLUGIN_MANIFEST, timeout=timeout,
        )
    except RuntimeError as exc:
        raise ValueError("Remote plugin catalogue command failed") from exc


def verify_signed_index(envelope: bytes, key: bytes) -> CatalogueIndex:
    if not SIGNATURE_BYTES < len(envelope) <= SIGNATURE_BYTES + MAX_INDEX_BYTES:
        raise ValueError("Invalid signed catalogue size")
    if len(key) != 32:
        raise ValueError("Invalid catalogue public key size")
    validate_signed_index(envelope, key)
    return CatalogueIndex.model_validate_json(envelope[SIGNATURE_BYTES:])


def _read_index(base: str, key: str, *, refresh: bool) -> CatalogueIndex | None:
    envelope = _native(base, {
        "kind": "snapshot" if refresh else "read_cache", "key": key,
        "directory": str(settings.PLUGIN_CATALOG_DIRECTORY),
    }, timeout=30 if refresh else 5)
    return CatalogueIndex.model_validate_json(envelope[SIGNATURE_BYTES:]) if envelope else None


def cached_revocations() -> frozenset[str]:
    """Read the last signed watermark, including after expiry or an upstream outage."""
    location = _origin()
    if location is None:
        return frozenset()
    cached = _read_index(*location, refresh=False)
    return frozenset(cached.revoked) if cached is not None else frozenset()


def snapshot() -> tuple[str, CatalogueIndex] | None:
    location = _origin()
    if location is None:
        return None
    base, key = location
    index = _read_index(base, key, refresh=True)
    return (base, index) if index is not None else None


def archive(base: str, entry: CatalogueRelease) -> bytes:
    content = _native(base, {"kind": "fetch_archive", "digest": entry.digest}, timeout=14)
    bundle = read_bundle(content)
    if (bundle.digest, bundle.signer, bundle.manifest) != (entry.digest, entry.signer, entry.manifest):
        raise ValueError("Archive differs from the signed catalogue declaration")
    return content
