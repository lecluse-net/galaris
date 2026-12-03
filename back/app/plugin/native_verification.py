"""Use the packaged Rust verifier for signed bundles and catalogue indexes."""

from base64 import b64encode
from typing import Annotated, Literal

from cryptography.exceptions import InvalidSignature
from pydantic import Base64Bytes, BaseModel, Field, TypeAdapter

from core.native_runtime import RuntimeFeature, run_core_rule


BundleErrorCode = Literal["invalid_bundle", "archive_too_large", "untrusted_publisher", "invalid_signature"]


class BundleError(ValueError):
    def __init__(self, code: BundleErrorCode) -> None:
        self.code = code
        super().__init__(code)


class VerifiedArchive(BaseModel):
    manifest: Base64Bytes
    signer: str
    digest: str
    files: dict[str, Base64Bytes]
    presets: list[dict[str, object]]


class _VerifiedArchiveResponse(BaseModel):
    kind: Literal["verified"]
    bundle: VerifiedArchive


class _RejectedArchiveResponse(BaseModel):
    kind: Literal["rejected"]
    code: BundleErrorCode


class _VerifiedIndexResponse(BaseModel):
    kind: Literal["verified"]


class _RejectedIndexResponse(BaseModel):
    kind: Literal["rejected"]
    code: Literal["invalid_signature", "invalid_bundle"]


_ARCHIVE = TypeAdapter(Annotated[_VerifiedArchiveResponse | _RejectedArchiveResponse, Field(discriminator="kind")])
_INDEX = TypeAdapter(Annotated[_VerifiedIndexResponse | _RejectedIndexResponse, Field(discriminator="kind")])


def verify_archive(content: bytes, publishers: dict[str, str]) -> VerifiedArchive:
    reply = _ARCHIVE.validate_json(run_core_rule(
        "plugin-verify-archive",
        {"archive": b64encode(content).decode("ascii"), "publishers": publishers},
        feature=RuntimeFeature.SERVICE_CATALOG_YAML,
    ))
    if isinstance(reply, _RejectedArchiveResponse):
        raise BundleError(reply.code)
    return reply.bundle


def validate_signed_index(envelope: bytes, key: bytes) -> None:
    reply = _INDEX.validate_json(run_core_rule(
        "plugin-verify-index",
        {"envelope": b64encode(envelope).decode("ascii"), "public_key": key.hex()},
        feature=RuntimeFeature.PLUGIN_MANIFEST,
    ))
    if isinstance(reply, _RejectedIndexResponse):
        if reply.code == "invalid_signature":
            raise InvalidSignature()
        raise ValueError("Invalid signed catalogue index")
