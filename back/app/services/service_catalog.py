"""Bundled service presets and an atomic, opt-in GitHub catalogue snapshot."""

import asyncio
from collections.abc import Awaitable, Callable
import json
from importlib.metadata import version
from pathlib import Path
import re
from typing import Literal

import httpx
from loguru import logger
from pydantic import BaseModel, Field, TypeAdapter, ValidationError
from core import settings
from core.native_runtime import RuntimeFeature, run_core_rule

from .capabilities import supported_capabilities
from .schemas import ServiceCreate

REPOSITORY = "lecluse-net/galaris"
CATALOG_PATH = "back/app/services/service_catalog"
BUNDLED = Path(__file__).with_suffix("")
CACHE = Path("/data/service-catalog/snapshot.json")
MAX_FILE_BYTES = 524_288
MAX_ENTRIES = 100
_YAML_BATCH_SIZE = 16
_refresh_lock = asyncio.Lock()
_DEFINITIONS = TypeAdapter(list[ServiceCreate])
_FILENAMES = TypeAdapter(list[str])


class ServicePreset(BaseModel):
    definition: ServiceCreate
    compatible: bool
    compatibility: Literal["supported", "format", "version", "protocol"]


class ServiceCatalog(BaseModel):
    source: Literal["bundled", "github"] = "bundled"
    revision: str = "bundled"
    entries: list[ServicePreset] = Field(default_factory=lambda: list[ServicePreset]())
    refresh_failed: bool = False


def _version_tuple(value: str) -> tuple[int, ...]:
    return tuple(int(part) for part in value.split("."))


def preset(definition: ServiceCreate, *, declared_protocols: frozenset[str] = frozenset()) -> ServicePreset:
    metadata = definition.catalog
    reason: Literal["supported", "format", "version", "protocol"] = "supported"
    available = {item.value for capability in supported_capabilities() for item in capability.protocols}
    available.update(declared_protocols)
    if metadata is None or metadata.format_version != 1:
        reason = "format"
    elif _version_tuple(metadata.minimum_galaris_version) > _version_tuple(
            settings.APP_VERSION if re.fullmatch(r"\d+\.\d+\.\d+", settings.APP_VERSION) else version("app")):
        reason = "version"
    elif not definition.capabilities or not set(definition.capabilities) <= available:
        reason = "protocol"
    return ServicePreset(definition=definition, compatible=reason == "supported", compatibility=reason)


def validate_catalog_definitions(presets: list[dict[str, object]]) -> list[ServiceCreate]:
    """Apply the shared Service schema to definitions admitted by the Rust catalogue."""
    return _DEFINITIONS.validate_python(presets)


def _read_yaml(operation: dict[str, str | int | list[int]], contents: tuple[bytes, ...]) -> bytes:
    if any(len(content) > MAX_FILE_BYTES for content in contents):
        raise ValueError("Service catalogue YAML is too large")
    try:
        return run_core_rule("service-catalog-yaml", operation,
                             feature=RuntimeFeature.SERVICE_CATALOG_YAML, binary_inputs=contents)
    except RuntimeError as exc:
        raise ValueError(str(exc)) from exc


def _definitions(contents: list[str]) -> list[ServiceCreate]:
    definitions: list[ServiceCreate] = []
    for offset in range(0, len(contents), _YAML_BATCH_SIZE):
        batch = tuple(content.encode("utf-8") for content in contents[offset:offset + _YAML_BATCH_SIZE])
        payload = _read_yaml({"kind": "presets", "sizes": [len(content) for content in batch]}, batch)
        definitions.extend(_DEFINITIONS.validate_json(payload))
    return definitions


def parse_catalog_definition(content: str) -> ServiceCreate:
    return _definitions([content])[0]


def _filenames(content: str) -> list[str]:
    encoded = content.encode("utf-8")
    return _FILENAMES.validate_json(_read_yaml({"kind": "index", "size": len(encoded)}, (encoded,)))


def _catalog(contents: list[str], *, source: Literal["bundled", "github"], revision: str) -> ServiceCatalog:
    entries = [preset(definition) for definition in _definitions(contents)]
    codes = [entry.definition.code for entry in entries]
    if len(set(codes)) != len(codes):
        raise ValueError("Duplicate service code")
    return ServiceCatalog(source=source, revision=revision,
        entries=sorted(entries, key=lambda entry: entry.definition.label.casefold()))


def bundled_catalog() -> ServiceCatalog:
    names = _filenames((BUNDLED / "index.yaml").read_text(encoding="utf-8"))
    return _catalog([(BUNDLED / name).read_text(encoding="utf-8") for name in names],
        source="bundled", revision="bundled")


def read_catalog() -> ServiceCatalog:
    bundled = bundled_catalog()
    try:
        if CACHE.stat().st_size > MAX_FILE_BYTES * MAX_ENTRIES:
            raise ValueError("Catalogue cache is too large")
        cached = ServiceCatalog.model_validate_json(CACHE.read_text(encoding="utf-8"))
        if cached.source != "github" or not re.fullmatch(r"[0-9a-f]{40}", cached.revision):
            raise ValueError("Invalid catalogue cache")
        # Recheck compatibility after every application upgrade; keep bundled entries
        # when main removed an entry or now requires a newer application version.
        merged = {entry.definition.code: entry for entry in bundled.entries}
        for entry in cached.entries:
            checked = preset(entry.definition)
            if checked.compatible or checked.definition.code not in merged:
                merged[checked.definition.code] = checked
        return ServiceCatalog(source="github", revision=cached.revision,
            entries=sorted(merged.values(), key=lambda entry: entry.definition.label.casefold()))
    except FileNotFoundError:
        return bundled
    except (OSError, ValueError, ValidationError):
        logger.warning("Service catalogue cache unavailable; using bundled presets")
        return bundled


_preset_source: Callable[[], Awaitable[list[ServicePreset]]] | None = None


def register_preset_source(source: Callable[[], Awaitable[list[ServicePreset]]]) -> None:
    """Bind installed declarative contributions at the composition boundary."""
    global _preset_source
    _preset_source = source


async def compose_catalog(catalog: ServiceCatalog) -> ServiceCatalog:
    if _preset_source is None:
        return catalog
    entries = {entry.definition.code: entry for entry in catalog.entries}
    for entry in await _preset_source():
        entries.setdefault(entry.definition.code, entry)
    return catalog.model_copy(update={
        "entries": sorted(entries.values(), key=lambda entry: entry.definition.label.casefold()),
    })


async def _download(client: httpx.AsyncClient, url: str) -> str:
    chunks = bytearray()
    async with client.stream("GET", url) as response:
        response.raise_for_status()
        async for chunk in response.aiter_bytes():
            chunks.extend(chunk)
            if len(chunks) > MAX_FILE_BYTES:
                raise ValueError("Catalogue response is too large")
    return chunks.decode("utf-8")


async def refresh_catalog() -> ServiceCatalog:
    async with _refresh_lock:
        try:
            async with asyncio.timeout(60), httpx.AsyncClient(timeout=15, follow_redirects=False,
                    headers={"User-Agent": "Galaris-service-catalog", "Accept": "application/vnd.github+json"}) as client:
                commit = json.loads(await _download(client,
                    f"https://api.github.com/repos/{REPOSITORY}/commits/main"))
                revision = str(commit.get("sha", ""))
                if not re.fullmatch(r"[0-9a-f]{40}", revision):
                    raise ValueError("Invalid GitHub revision")
                base = f"https://raw.githubusercontent.com/{REPOSITORY}/{revision}/{CATALOG_PATH}"
                names = _filenames(await _download(client, f"{base}/index.yaml"))
                semaphore = asyncio.Semaphore(5)

                async def download(name: str) -> str:
                    async with semaphore:
                        return await _download(client, f"{base}/{name}")

                results = await asyncio.gather(*(download(name) for name in names), return_exceptions=True)
                contents: list[str] = []
                for result in results:
                    if isinstance(result, BaseException):
                        raise ValueError("Service preset download failed") from result
                    contents.append(result)
                snapshot = await asyncio.to_thread(_catalog, contents, source="github", revision=revision)
            await asyncio.to_thread(_save_snapshot, snapshot)
            return await asyncio.to_thread(read_catalog)
        except (httpx.HTTPError, OSError, ValueError, TimeoutError):
            logger.warning("Service catalogue refresh failed; retaining the last usable catalogue")
            previous = await asyncio.to_thread(read_catalog)
            previous.refresh_failed = True
            return previous


def _save_snapshot(snapshot: ServiceCatalog) -> None:
    CACHE.parent.mkdir(parents=True, exist_ok=True)
    temporary = CACHE.with_suffix(".tmp")
    try:
        temporary.write_text(snapshot.model_dump_json(), encoding="utf-8")
        temporary.replace(CACHE)
    finally:
        temporary.unlink(missing_ok=True)
