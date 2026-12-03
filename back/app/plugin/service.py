"""Transactional installation and selection of declarative plugin releases."""

import asyncio
from base64 import b64encode
from collections.abc import Callable
from hashlib import sha256
import re
from time import monotonic
from typing import Literal
from uuid import uuid4

from loguru import logger
from pydantic import TypeAdapter

from app.services import ServiceCreate
from app.services.facade import ServicePreset, preset, read_catalog
from core import settings
from core.update_diagnostics import record_update_failure

from . import catalog, native_registry, runtime
from .bundles import Bundle, bundle_from_verified, publisher_key, read_bundle
from .contracts import (
    Compatibility, FileShareProtocolContribution, InventoryEntry, Manifest, PluginDetail, Preview,
    PresetContribution, Release, SampleRelease, TemplateContribution, version_parts,
)
from .native_registry import (
    PreparedArchive, RegistryRejected, RegistryRelease, RegistryTransaction, WasmQualificationFailure,
    registry_transaction,
)

_PRESETS = TypeAdapter(list[ServiceCreate])
_HOST_VERSION = re.compile(r"(?:0|[1-9][0-9]{0,8})(?:\.(?:0|[1-9][0-9]{0,8})){2}")
_SESSION_REVISION = uuid4().hex
_samples: dict[str, SampleRelease] = {}
_sample_presets: tuple[ServiceCreate, ...] = ()
_disabled_samples: frozenset[str] = frozenset()
_runtime_changes = asyncio.Lock()
_runtime_retry_after: dict[str, float] = {}
RUNTIME_RECONCILE_INTERVAL = 2.0
_RUNTIME_RETRY_INTERVAL = 60.0


def register_development_samples(samples: list[SampleRelease], presets: list[ServiceCreate]) -> None:
    """Bind the reference plugins shipped in the development checkout."""
    global _samples, _sample_presets
    _samples = {sample.manifest.code: sample for sample in samples}
    _sample_presets = tuple(presets)


def development_sample_is_active(code: str) -> bool:
    return settings.is_dev and code in _samples and code not in _disabled_samples


def _sample_release(sample: SampleRelease) -> SampleRelease:
    return sample.model_copy(update={"active": development_sample_is_active(sample.manifest.code)})


class PluginError(ValueError):
    def __init__(self, code: str, status: int = 409) -> None:
        self.code = code
        self.status = status
        super().__init__(code)


def host_identity() -> str:
    revision = settings.APP_BUILD_REVISION
    if not re.fullmatch(r"[0-9a-f]{40,64}", revision):
        revision = _SESSION_REVISION
    return sha256(f"{settings.APP_ENV}:{settings.APP_VERSION}:{revision}".encode()).hexdigest()


def _compatibility(manifest: Manifest, signer: str, presets: list[ServiceCreate]) -> Compatibility:
    key = publisher_key(manifest.publisher)
    if key is None or sha256(key).hexdigest() != signer:
        return "untrusted_publisher"
    if manifest.legacy_executable:
        return "legacy_executable"
    if manifest.executable and manifest.publisher not in settings.PLUGIN_EXECUTABLE_PUBLISHERS:
        return "native_publisher_required"
    declared_protocols = frozenset(f"{item.code}.file_share" for item in manifest.contributions
                                   if isinstance(item, FileShareProtocolContribution))
    if any(not preset(definition, declared_protocols=declared_protocols).compatible for definition in presets):
        return "unsupported_service"
    version = settings.APP_VERSION
    if not _HOST_VERSION.fullmatch(version) or not (
        version_parts(manifest.minimum_galaris_version)
        <= version_parts(version)
        < version_parts(manifest.maximum_galaris_version_exclusive)
    ):
        return "host_version"
    return "supported"


def inspect_bundle(bundle: Bundle) -> Preview:
    compatibility = _compatibility(bundle.manifest, bundle.signer, bundle.presets)
    return Preview(
        manifest=bundle.manifest,
        digest=bundle.digest,
        signer=bundle.signer,
        compatibility=compatibility,
        host_version=settings.APP_VERSION,
        host_identity=host_identity(),
        can_force=settings.is_dev and compatibility == "host_version",
    )


def _release(record: RegistryRelease) -> Release:
    manifest = Manifest.model_validate_json(record.manifest)
    compatibility = "revoked" if record.revoked else _compatibility(manifest, record.signer, _PRESETS.validate_json(record.presets))
    forced = settings.is_dev and record.forced_host == host_identity()
    return Release(
        manifest=manifest,
        digest=record.digest,
        signer=record.signer,
        host_version=settings.APP_VERSION,
        host_identity=host_identity(),
        compatibility=compatibility,
        can_force=settings.is_dev and compatibility == "host_version",
        installed=record.installed,
        selected=record.active,
        active=record.active and (compatibility == "supported" or compatibility == "host_version" and forced)
        and (not manifest.executable or runtime.effective(record.digest)),
        forced=forced,
    )


async def _checked_archive(record: RegistryRelease, *, require_active: bool = False) -> Bundle:
    archive = await native_registry.archive(record, require_active=require_active)
    if archive is None:
        if require_active:
            raise PluginError("not_found", 404)
        raise PluginError("not_installed")
    return _match_bundle(record, await asyncio.to_thread(read_bundle, archive))


def _match_bundle(record: RegistryRelease, bundle: Bundle) -> Bundle:
    if (bundle.digest != record.digest or bundle.signer != record.signer
            or bundle.manifest != Manifest.model_validate_json(record.manifest)):
        raise PluginError("invalid_bundle")
    return bundle


async def _prepare_selected_archive(record: RegistryRelease) -> Bundle | WasmQualificationFailure:
    prepared = await native_registry.prepare_archive(record)
    if prepared is None:
        raise PluginError("not_installed")
    if isinstance(prepared, WasmQualificationFailure):
        return prepared
    if isinstance(prepared, PreparedArchive):
        bundle = await asyncio.to_thread(bundle_from_verified, prepared.bundle, wasm_qualified=True)
    else:
        # Older development runtimes return the undecoded archive.
        bundle = await asyncio.to_thread(read_bundle, prepared)
    return _match_bundle(record, bundle)


async def _record_failure(error: Exception, *, operation: str, stage: str,
                          code: str, version: str, digest: str = "") -> None:
    details = {
        "command": f"plugin:{operation}", "stage": stage, "plugin_code": code,
        "plugin_version": version,
    }
    if digest:
        details["archive_fingerprint"] = digest[:16]
    path = await asyncio.to_thread(record_update_failure, error, details=details)
    logger.error("Plugin operation failed code={} version={} digest={} operation={} stage={} error_type={} diagnostic={}",
                 code, version, digest, operation, stage, type(error).__name__, path or "unavailable")


async def restore_executable_plugins() -> None:
    """Restore enabled checkout samples and compatible signed releases before serving."""
    await _apply_catalogue_revocations(await asyncio.to_thread(catalog.cached_revocations))
    await _reconcile(wait=True)


async def reconcile_executable_plugins() -> None:
    """Converge this process on the database selection, including after missed changes."""
    if _runtime_changes.locked():
        return
    await _reconcile(wait=False)


async def _reconcile(*, wait: bool) -> None:
    async with _runtime_changes:
        operation: dict[str, object] = {"kind": "reconcile", "wait": wait, "samples": settings.is_dev and bool(_samples)}
        async with registry_transaction(operation, host_identity()) as transaction:
            if transaction.locked:
                await _reconcile_selected_plugins(transaction, recheck=wait)
            await transaction.commit()


async def _reconcile_selected_plugins(transaction: RegistryTransaction, *, recheck: bool) -> None:
    global _disabled_samples
    _disabled_samples = transaction.disabled_samples
    selected: dict[str, RegistryRelease] = {}
    for record in transaction.selected:
        release = _release(record)
        if release.manifest.executable and (
            release.compatibility == "supported" or release.compatibility == "host_version" and release.forced
        ):
            selected[record.digest] = record
    active = runtime.active_bundles()
    retained = tuple(bundle for bundle in active if bundle.digest in selected and not recheck)
    if retained != active:
        # Withdraw obsolete contributions before probing any replacements.
        runtime.prepare_generation(retained)()
    for digest in _runtime_retry_after.keys() - selected.keys():
        del _runtime_retry_after[digest]
    operation = "startup" if recheck else "reconcile"
    for digest, record in selected.items():
        if runtime.effective(digest) or (not recheck and _runtime_retry_after.get(digest, 0) > monotonic()):
            continue
        stage = "verify_archive"
        try:
            bundle = await _prepare_selected_archive(record)
            stage = "publish_registries"
            if isinstance(bundle, WasmQualificationFailure):
                raise ValueError(bundle.reason)
            runtime.prepare_change(record.code, bundle)()
            _runtime_retry_after.pop(digest, None)
        except Exception as exc:
            _runtime_retry_after[digest] = monotonic() + _RUNTIME_RETRY_INTERVAL
            await _record_failure(exc, operation=operation, stage=stage,
                                  code=record.code, version=record.version, digest=record.digest)


async def refresh_catalogue_revocations() -> None:
    """Apply signed catalogue revocations to local releases and preserve saved resources."""
    remote = await asyncio.to_thread(catalog.remote_snapshot)
    if remote is not None:
        await _apply_catalogue_revocations(frozenset(remote[1].revoked))


async def _apply_catalogue_revocations(digests: frozenset[str]) -> None:
    if not digests:
        return
    async with _runtime_changes:
        async with registry_transaction({"kind": "revoke", "digests": sorted(digests)}, host_identity()) as transaction:
            active = runtime.active_bundles()
            retained = tuple(bundle for bundle in active if bundle.digest not in transaction.revoked)
            publish = runtime.prepare_generation(retained) if retained != active else None
            await transaction.commit()
        if publish is not None:
            publish()


async def install(bundle: Bundle, content: bytes, digest: str, force: bool, expected_host: str) -> Release:
    async with _runtime_changes:
        try:
            return await _install(bundle, content, digest, force, expected_host)
        except RegistryRejected as exc:
            raise PluginError(exc.code) from exc
        except PluginError:
            raise
        except Exception as exc:
            await _record_failure(exc, operation="install", stage="store_release", code=bundle.manifest.code,
                                  version=bundle.manifest.version, digest=bundle.digest)
            raise


async def _install(bundle: Bundle, content: bytes, digest: str, force: bool, expected_host: str) -> Release:
    if digest != bundle.digest:
        raise PluginError("preview_changed")
    if force and not settings.is_dev:
        raise PluginError("force_forbidden", 403)
    report = inspect_bundle(bundle)
    if report.compatibility != "supported":
        if not (force and report.can_force and expected_host == report.host_identity):
            raise PluginError(report.compatibility)
    forced_host = report.host_identity if report.compatibility == "host_version" else None
    code, version = bundle.manifest.code, bundle.manifest.version
    if settings.is_dev and (sample := _samples.get(code)) is not None and sample.target == "documents":
        raise PluginError("development_sample")
    request: dict[str, object] = {
        "kind": "install", "code": code, "version": version, "digest": bundle.digest, "signer": bundle.signer,
        "manifest": bundle.manifest.model_dump_json(), "presets": _PRESETS.dump_json(bundle.presets).decode(),
        "archive": b64encode(content).decode("ascii"), "forced_host": forced_host,
    }
    async with registry_transaction(request, report.host_identity) as transaction:
        if bundle.digest in await asyncio.to_thread(catalog.cached_revocations):
            raise PluginError("revoked")
        previous = transaction.release
        publish = runtime.prepare_change(code, None) if (
            previous is not None and previous.forced_host != forced_host and runtime.effective(previous.digest)
        ) else None
        record = await transaction.commit()
        if record is None:
            raise RuntimeError("The native plugin registry returned no installed release")
    if publish is not None:
        publish()
    return _release(record)


async def list_plugins() -> list[InventoryEntry]:
    releases = await native_registry.inventory()
    inventory: dict[str, InventoryEntry] = {
        code: _sample_release(sample) for code, sample in _samples.items()
    } if settings.is_dev else {}
    inventory.update((record.code, _release(record)) for record in releases)
    return [inventory[code] for code in sorted(inventory)]


async def plugin_detail(code: str) -> PluginDetail:
    detail = await native_registry.detail(code)
    if not detail.releases:
        if settings.is_dev and (sample := _samples.get(code)) is not None:
            return PluginDetail(code=code, releases=[_sample_release(sample)], events=[])
        raise PluginError("not_found", 404)
    return PluginDetail(code=code, releases=[_release(record) for record in detail.releases], events=detail.events)


async def active_presets() -> list[ServicePreset]:
    """Publish only effective declarations, with today's compatibility and trust."""
    samples = list(_samples) if settings.is_dev and _sample_presets else []
    snapshot = await native_registry.presets(samples)
    current = [preset(definition) for record in snapshot.releases if _release(record).active
               for definition in _PRESETS.validate_json(record.presets)]
    if samples:
        managed = set(snapshot.managed_samples)
        current.extend(preset(definition) for definition in _sample_presets
                       if definition.catalog and definition.catalog.plugin_code not in managed
                       and development_sample_is_active(definition.catalog.plugin_code or ""))
    return current


async def active_template(code: str, template_code: str) -> bytes:
    record = await native_registry.selected(code)
    if record is not None and (release := _release(record)).active:
        for item in release.manifest.contributions:
            if isinstance(item, TemplateContribution) and item.code == template_code:
                bundle = await _checked_archive(record, require_active=True)
                return bundle.assets[item.path]
    raise PluginError("not_found", 404)


async def change_state(
    code: str, version: str, operation: Literal["activate", "deactivate", "remove"], expected_host: str | None,
) -> InventoryEntry:
    async with _runtime_changes:
        try:
            return await _change_state(code, version, operation, expected_host)
        except RegistryRejected as exc:
            if exc.code == "not_found":
                if settings.is_dev and code in _samples:
                    raise PluginError("development_sample") from exc
                raise PluginError("not_found", 404) from exc
            raise PluginError(exc.code) from exc
        except PluginError:
            raise
        except Exception as exc:
            await _record_failure(exc, operation=operation, stage="commit_selection", code=code, version=version)
            raise


async def _check_preset_conflicts(code: str, contributions: set[str]) -> None:
    if not contributions:
        return
    base = await asyncio.to_thread(read_catalog)
    occupied = {entry.definition.code for entry in base.entries}
    occupied.update(entry.definition.code for entry in await active_presets()
                    if entry.definition.catalog and entry.definition.catalog.plugin_code != code)
    if occupied.intersection(contributions):
        raise PluginError("preset_conflict")


async def _change_sample(sample: SampleRelease, operation: Literal["activate", "deactivate", "remove"]) -> SampleRelease:
    global _disabled_samples
    if operation == "remove":
        raise PluginError("development_sample")
    code = sample.manifest.code
    active = operation == "activate"
    async with registry_transaction({"kind": "sample", "code": code, "active": active}, host_identity()) as transaction:
        if transaction.sample_active is None:
            raise RuntimeError("The native plugin registry did not return the sample selection")
        if active and not transaction.sample_active:
            await _check_preset_conflicts(code, {item.code for item in sample.manifest.contributions
                                                  if item.family == "service_preset"})
        await transaction.commit()
    _disabled_samples = _disabled_samples - {code} if active else _disabled_samples | {code}
    return _sample_release(sample)


async def _change_state(
    code: str, version: str, operation: Literal["activate", "deactivate", "remove"], expected_host: str | None,
) -> InventoryEntry:
    if expected_host is None:
        sample = _samples.get(code) if settings.is_dev else None
        if sample is None or sample.manifest.version != version:
            raise PluginError("not_found", 404)
        return await _change_sample(sample, operation)

    request: dict[str, object] = {"kind": "change", "code": code, "version": version, "action": operation}
    publish: Callable[[], None] | None = None
    async with registry_transaction(request, host_identity()) as transaction:
        record = transaction.release
        if record is None:
            raise RuntimeError("The native plugin registry did not return the selected release")
        summary = _release(record)
        if operation == "activate":
            if record.digest in await asyncio.to_thread(catalog.cached_revocations):
                raise PluginError("revoked")
            if summary.compatibility != "supported" and not (
                summary.compatibility == "host_version" and summary.forced and expected_host == summary.host_identity
            ):
                raise PluginError(summary.compatibility)
            if summary.active:
                return summary
            await _check_preset_conflicts(code, {item.code for item in summary.manifest.contributions
                                                 if isinstance(item, PresetContribution)})
            previous = transaction.previous_digest
            if summary.manifest.executable or previous is not None and runtime.effective(previous):
                stage = "verify_archive"
                try:
                    replacement = await _prepare_selected_archive(record) if summary.manifest.executable else None
                    stage = "prepare_registries"
                    if isinstance(replacement, WasmQualificationFailure):
                        raise ValueError(replacement.reason)
                    publish = runtime.prepare_change(code, replacement)
                    if replacement is not None:
                        stage = "verify_browser_modules"
                        await runtime.verify_document_modules(replacement)
                except Exception as exc:
                    await _record_failure(exc, operation="activate", stage=stage,
                                          code=record.code, version=record.version, digest=record.digest)
                    try:
                        await transaction.commit(activation_error=True)
                    except Exception as receipt_error:
                        await _record_failure(receipt_error, operation="activate", stage="store_failure_event",
                                              code=summary.manifest.code, version=summary.manifest.version, digest=summary.digest)
                    raise PluginError("activation_error") from None
        elif operation == "deactivate" and record.active and runtime.effective(record.digest):
            publish = runtime.prepare_change(code, None)
        updated = await transaction.commit(forced=operation == "activate" and summary.compatibility == "host_version")
        if updated is None:
            raise RuntimeError("The native plugin registry did not confirm the selected release")
    if publish is not None:
        publish()
    return _release(updated)
