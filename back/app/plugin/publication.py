"""Invoke the native signed catalogue publication command."""

import argparse
import asyncio
from pathlib import Path
from typing import Annotated, Literal, cast

from cryptography.exceptions import InvalidSignature
from pydantic import BaseModel, Field, TypeAdapter

from core import settings
from core.native_runtime import RuntimeFeature, native_process, runtime_binary

from .bundles import validate_presets
from .native_verification import BundleError, BundleErrorCode
from .remote_catalog import CatalogueIndex


class _Validation(BaseModel):
    kind: Literal["validate_presets"]
    presets: list[dict[str, object]]


class _Staged(BaseModel):
    kind: Literal["staged"]
    index_json: str


class _Rejected(BaseModel):
    kind: Literal["rejected"]
    code: Literal["invalid", "invalid_signature", "archive", "exists", "io"]
    reason: str


_REPLY = TypeAdapter(Annotated[_Validation | _Staged | _Rejected, Field(discriminator="kind")])
_BUNDLE_ERROR = TypeAdapter[BundleErrorCode](BundleErrorCode)


async def _stage_catalogue(
    candidates: Path, output: Path, catalogue_key: Path, qualification_key: Path,
    previous: Path | None, revoke: tuple[str, ...],
) -> CatalogueIndex:
    binary = runtime_binary(RuntimeFeature.SERVICE_CATALOG_YAML)
    if binary is None:
        raise RuntimeError("The native plugin publication runtime is unavailable")
    async with native_process(binary, "plugin-stage-catalogue") as process:
        await process.send({
            "candidates": str(candidates), "output": str(output),
            "catalogue_key": str(catalogue_key), "qualification_key": str(qualification_key),
            "previous": str(previous) if previous is not None else None, "revoke": revoke,
            "publishers": settings.PLUGIN_TRUSTED_PUBLISHERS,
        })
        validation_error: BundleError | None = None
        while True:
            reply = _REPLY.validate_python(await process.receive("validate_presets", "staged", "rejected", timeout=30))
            if not isinstance(reply, _Validation):
                break
            # Only earlier development binaries request the former host validation.
            try:
                validate_presets(reply.presets)
            except BundleError as exc:
                validation_error = exc
                await process.send({"kind": "invalid_assets"})
            else:
                await process.send({"kind": "validated"})
        if await process.wait():
            raise RuntimeError("The native plugin publication process failed") from validation_error
        if validation_error is not None:
            raise validation_error
        if isinstance(reply, _Staged):
            return CatalogueIndex.model_validate_json(reply.index_json)
        if reply.code == "invalid_signature":
            raise InvalidSignature()
        if reply.code == "archive":
            raise BundleError(_BUNDLE_ERROR.validate_python(reply.reason))
        if reply.code == "exists":
            raise FileExistsError(output)
        if reply.code == "io":
            raise OSError(reply.reason)
        raise ValueError(reply.reason)


def stage_catalogue(
    candidates: Path, output: Path, catalogue_key: Path, qualification_key: Path,
    *, previous: Path | None = None, revoke: tuple[str, ...] = (),
) -> CatalogueIndex:
    return asyncio.run(_stage_catalogue(candidates, output, catalogue_key, qualification_key, previous, revoke))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("candidates", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--catalogue-key", required=True, type=Path, help="Ed25519 private key in PEM format")
    parser.add_argument("--qualification-key", required=True, type=Path, help="Ed25519 public key in raw hexadecimal form")
    parser.add_argument("--previous", type=Path, help="Previous signed catalogue directory")
    parser.add_argument("--revoke", action="append", default=[], help="Archive digest to revoke")
    args = parser.parse_args()
    stage_catalogue(
        cast(Path, args.candidates), cast(Path, args.output), cast(Path, args.catalogue_key),
        cast(Path, args.qualification_key), previous=cast(Path | None, args.previous),
        revoke=tuple(cast(list[str], args.revoke)),
    )


if __name__ == "__main__":
    main()
