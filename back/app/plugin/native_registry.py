"""Transactions owned by the Rust plugin registry during backend migration."""

from collections.abc import AsyncGenerator
from contextlib import asynccontextmanager
from typing import Annotated, Literal

from pydantic import Base64Bytes, BaseModel, Field, TypeAdapter

from core import settings
from core.database import NativePostgresError, postgres_process, run_postgres_command
from core.native_runtime import NativeProcess, RuntimeFeature, runtime_binary
from core.user import get_current_user_id

from .contracts import Digest, PluginEventRead
from .native_verification import BundleError, BundleErrorCode, VerifiedArchive


class RegistryRejected(ValueError):
    def __init__(self, code: str) -> None:
        self.code = code
        super().__init__(code)


class RegistryRelease(BaseModel):
    id: int
    code: str
    version: str
    digest: Digest
    signer: Digest
    manifest: str
    presets: str
    active: bool
    revoked: bool
    installed: bool
    forced_host: Digest | None


class RegistryDetail(BaseModel):
    releases: list[RegistryRelease]
    events: list[PluginEventRead]


class RegistryPresets(BaseModel):
    releases: list[RegistryRelease]
    managed_samples: list[str]


class PreparedArchive(BaseModel):
    kind: Literal["prepared"]
    bundle: VerifiedArchive


class WasmQualificationFailure(BaseModel):
    kind: Literal["wasm_rejected"]
    reason: str


class _ArchiveRejected(BaseModel):
    kind: Literal["rejected"]
    code: BundleErrorCode


class _Prepared(BaseModel):
    kind: Literal["ready"]
    release: RegistryRelease | None = None
    previous_digest: Digest | None = None
    revoked: list[Digest] = Field(default_factory=list)
    sample_active: bool | None = None
    locked: bool = True
    disabled_samples: list[str] = Field(default_factory=list)


class _Selection(BaseModel):
    kind: Literal["selection"]
    release: RegistryRelease


class _Finished(BaseModel):
    kind: Literal["finished"]
    release: RegistryRelease | None


class _Rejected(BaseModel):
    kind: Literal["rejected"]
    code: Literal[
        "publisher_conflict", "version_conflict", "revoked", "not_installed",
        "not_found", "deactivate_first", "preview_changed", "legacy_executable",
    ]


class _Failed(BaseModel):
    kind: Literal["failed"]
    reason: str


_REPLY = TypeAdapter(Annotated[_Prepared | _Selection | _Finished | _Rejected | _Failed, Field(discriminator="kind")])
_INVENTORY = TypeAdapter(list[RegistryRelease])
_DETAIL = TypeAdapter(RegistryDetail)
_PRESETS = TypeAdapter(RegistryPresets)
_SELECTED = TypeAdapter(RegistryRelease | None)
_ARCHIVE = TypeAdapter(Base64Bytes | None)
_PREPARED_ARCHIVE = TypeAdapter(
    Annotated[PreparedArchive | WasmQualificationFailure | _ArchiveRejected, Field(discriminator="kind")]
    | Base64Bytes | None
)


async def _read[T](operation: dict[str, object], response: TypeAdapter[T]) -> T:
    binary = runtime_binary(RuntimeFeature.PLUGIN_REGISTRY_READ)
    if binary is None:
        raise NativePostgresError("The native plugin registry reader is unavailable")
    raw = await run_postgres_command(binary, "plugin-registry-read", {"operation": operation},
                                     timeout=15 + settings.DB_STATEMENT_TIMEOUT_MS / 1000)
    return response.validate_json(raw)


async def inventory() -> list[RegistryRelease]:
    return await _read({"kind": "inventory"}, _INVENTORY)


async def detail(code: str) -> RegistryDetail:
    return await _read({"kind": "detail", "code": code}, _DETAIL)


async def presets(sample_codes: list[str]) -> RegistryPresets:
    return await _read({"kind": "presets", "sample_codes": sample_codes}, _PRESETS)


async def selected(code: str) -> RegistryRelease | None:
    return await _read({"kind": "selected", "code": code}, _SELECTED)


async def archive(record: RegistryRelease, *, require_active: bool) -> bytes | None:
    return await _read({
        "kind": "archive", "id": record.id, "digest": record.digest, "require_active": require_active,
    }, _ARCHIVE)


async def prepare_archive(record: RegistryRelease) -> PreparedArchive | WasmQualificationFailure | bytes | None:
    result = await _read({
        "kind": "archive", "id": record.id, "digest": record.digest, "require_active": False,
        "wasm_qualification": {
            "publishers": settings.PLUGIN_TRUSTED_PUBLISHERS,
            "executable_publishers": settings.PLUGIN_EXECUTABLE_PUBLISHERS,
        },
    }, _PREPARED_ARCHIVE)
    if isinstance(result, _ArchiveRejected):
        raise BundleError(result.code)
    return result


async def _reply(
    process: NativeProcess, phase: Literal["ready", "finished"],
) -> _Prepared | _Selection | _Finished:
    timeout = 15 + (settings.DB_LOCK_TIMEOUT_MS + settings.DB_STATEMENT_TIMEOUT_MS) / 1000
    expected = ("selection", phase) if phase == "ready" else (phase,)
    try:
        reply = _REPLY.validate_python(await process.receive(*expected, "rejected", "failed", timeout=timeout))
    except TimeoutError as exc:
        raise NativePostgresError(f"The native plugin registry timed out before {phase}") from exc
    if isinstance(reply, _Rejected):
        raise RegistryRejected(reply.code)
    if isinstance(reply, _Failed):
        raise NativePostgresError(reply.reason)
    return reply


class RegistryTransaction:
    def __init__(self, process: NativeProcess, prepared: _Prepared, selected: list[RegistryRelease]) -> None:
        self._process = process
        self.release = prepared.release
        self.previous_digest = prepared.previous_digest
        self.revoked = frozenset(prepared.revoked)
        self.sample_active = prepared.sample_active
        self.locked = prepared.locked
        self.selected = selected
        self.disabled_samples = frozenset(prepared.disabled_samples)

    async def commit(self, *, forced: bool = False, activation_error: bool = False) -> RegistryRelease | None:
        await self._process.send({"kind": "activation_error"} if activation_error else {"kind": "apply", "forced": forced})
        reply = await _reply(self._process, "finished")
        if not isinstance(reply, _Finished) or await self._process.wait():
            raise NativePostgresError("The native plugin registry did not confirm its commit")
        return reply.release


@asynccontextmanager
async def registry_transaction(
    operation: dict[str, object], host_identity: str,
) -> AsyncGenerator[RegistryTransaction, None]:
    binary = runtime_binary(RuntimeFeature.PLUGIN_NATIVE_EXECUTION)
    if binary is None:
        raise NativePostgresError("The native plugin registry runtime is unavailable")
    actor = {
        "user_id": get_current_user_id(),
        "host_version": settings.APP_VERSION,
        "host_revision": settings.APP_BUILD_REVISION,
        "host_identity": host_identity,
    }
    async with postgres_process(binary, "plugin-registry", {"actor": actor, "operation": operation}) as process:
        selected: list[RegistryRelease] = []
        prepared = await _reply(process, "ready")
        while isinstance(prepared, _Selection):
            selected.append(prepared.release)
            prepared = await _reply(process, "ready")
        if not isinstance(prepared, _Prepared):
            raise NativePostgresError("The native plugin registry did not prepare a transaction")
        yield RegistryTransaction(process, prepared, selected)
