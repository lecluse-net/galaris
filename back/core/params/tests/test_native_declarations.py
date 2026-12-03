"""Qualify the compiled declaration merge against independent PostgreSQL commits."""

import pytest
import yaml
from sqlalchemy import delete, select, text, update

from core.authorize.dbadmin import register_dbadmin as register_authorize
from core.dbadmin import DbAdminDatasetResult, DbAdminFatalError, DbAdminNativeDataset, DbAdminRegistry
from core.dbadmin._internal.dataset_merge import merge_native_dataset
from core.native_runtime import RuntimeFeature, runtime_binary
from core.params import params_service
from core.params._bootstrap_policy import LEGACY_OPERATION_PARAMS
from core.params.consts import Params
from core.params.dbadmin import register_dbadmin
from core.params.models import Param
from core.util import decrypt_value


_IDENTITY = ("core.params.identity", Params.AUTH_SECRET_KEY, Params.WEB_PUSH_VAPID_KEYS)
_DECLARATIONS = "core.params.declarations"


def _datasets() -> tuple[DbAdminNativeDataset, DbAdminNativeDataset]:
    assert runtime_binary(RuntimeFeature.PARAMETER_BOOTSTRAP_DECLARATIONS) is not None
    registry = DbAdminRegistry()
    register_authorize(registry)
    register_dbadmin(registry)
    keys = [dataset.key for dataset in registry.datasets]
    assert keys.index(_IDENTITY[0]) < keys.index(_DECLARATIONS)
    identity = next(dataset for dataset in registry.datasets if dataset.key == _IDENTITY[0])
    declarations = next(dataset for dataset in registry.datasets if dataset.key == _DECLARATIONS)
    assert isinstance(identity, DbAdminNativeDataset) and identity.required
    assert isinstance(declarations, DbAdminNativeDataset) and declarations.required
    return identity, declarations


async def _snapshot(factory):
    async with factory() as connection:
        return {
            name: (value, default_digest, xmin)
            for name, value, default_digest, xmin in (
                await connection.execute(text("SELECT name, value, default_digest, xmin::text FROM public.params"))
            ).tuples()
        }


@pytest.mark.asyncio
async def test_native_declarations_materialize_exact_packaged_defaults_on_blank_postgres(
    committed_database, monkeypatch,
):
    for name in LEGACY_OPERATION_PARAMS:
        monkeypatch.delenv(name, raising=False)

    async with committed_database.begin() as connection:
        await connection.execute(delete(Param))

    identity, declarations = _datasets()
    with pytest.raises(DbAdminFatalError, match="identities are missing"):
        await merge_native_dataset(declarations)
    assert await _snapshot(committed_database) == {}
    assert await merge_native_dataset(identity) == DbAdminDatasetResult(inserted=2)
    installed = await _snapshot(committed_database)
    expected = {str(row["name"]): row["value"] for row in params_service.declared_rows()}
    assert await merge_native_dataset(declarations) == DbAdminDatasetResult(inserted=len(expected) - 2)
    first = await _snapshot(committed_database)
    assert set(first) == set(expected)
    assert {name: first[name] for name in _IDENTITY[1:]} == installed
    assert {name: value for name, (value, _, _) in first.items() if name not in _IDENTITY[1:]} == {
        name: value for name, value in expected.items() if name not in _IDENTITY[1:]
    }
    assert {name: digest for name, (_, digest, _) in first.items() if digest is not None} == {
        name: params_service.prompt_default_digest(name) for name in params_service.prompt_names()
    }
    assert await merge_native_dataset(declarations) == DbAdminDatasetResult()
    assert await _snapshot(committed_database) == first


@pytest.mark.asyncio
@pytest.mark.parametrize(("name", "expected"), [
    (Params.AUTH_SECRET_KEY, "authentication signing key"),
    (Params.WEB_PUSH_VAPID_KEYS, "Web Push identity"),
])
async def test_native_declarations_never_write_after_corrupt_identity(
    committed_database, name, expected,
):
    bogus = "synthetic-corrupted-encrypted-value"
    async with committed_database.begin() as connection:
        await connection.execute(update(Param).where(Param.name == name).values(value=bogus))
        await connection.execute(delete(Param).where(Param.name == Params.ALLOW_USER_REGISTRATION))
        connection.add(Param(name="RETIRED_SYNTHETIC_PARAMETER", value="untouched"))
    previous = await _snapshot(committed_database)
    with pytest.raises(DbAdminFatalError, match=expected) as failure:
        await merge_native_dataset(_datasets()[1])
    assert bogus not in str(failure.value)
    assert await _snapshot(committed_database) == previous


@pytest.mark.asyncio
async def test_native_declarations_import_only_allowed_missing_environment_and_converge_legacy_rows(
    committed_database, monkeypatch,
):
    import base64

    fernet = base64.urlsafe_b64encode(bytes(range(32))).decode().rstrip("=")
    overrides = {
        Params.MESSENGER_MAX_INLINE_MB: "8e0",
        Params.PYDANTIC_AI_BINARY_INPUT_MAX_BYTES: " 40_000_000 ",
        Params.LOGFIRE_TOKEN: " synthetic-private-logfire-token ",
        Params.HARNESS_MANAGER_URL: " https://[::1]:8080/management/// ",
        Params.HARNESS_MANAGER_GALARIS_API_URL: "https://api.example.test/v1/",
        Params.HARNESS_MANAGER_SECRET: f"{fernet[:16]}\r\n{fernet[16:]}",
        Params.GALARIS_INTERNAL_MESSENGER_MAX_BYTES: "18446744073709551616000",
        Params.MEMORY_RESOURCE_MAX_BYTES: "100000.00",
        Params.BROWSER_EXECUTOR_TIMEOUT_SECONDS: "3.5e+1",
        Params.BROWSER_SESSION_TTL_SECONDS: "+500",
        Params.BROWSER_MAX_SESSIONS: "050",
        Params.BROWSER_CONTENT_MAX_CHARS: "20_001",
        Params.BROWSER_HTML_MAX_BYTES: "550000",
        Params.BROWSER_SCREENSHOT_TILE_HEIGHT: "3300",
        Params.BROWSER_SCREENSHOT_MAX_TILES: "12",
        Params.BROWSER_SCREENSHOT_MAX_TOTAL_BYTES: "1100000",
        Params.BROWSER_VIEWPORT_WIDTH: "1920",
        Params.BROWSER_VIEWPORT_HEIGHT: "\u00a01080\u00a0",
    }
    assert set(overrides) == set(LEGACY_OPERATION_PARAMS)
    preserve = {Params.BROWSER_SESSION_TTL_SECONDS: None, Params.BROWSER_MAX_SESSIONS: "64"}
    legacy_compose = """\
services:
  agent:
    volumes:
      - ./data:/opt/data
      - hermes-bin:/opt/hermes
    environment: { ENABLED: 'yes', DISABLED: 'no' }
    networks: [synthetic-net]
networks:
  synthetic-net: {external: true}
"""
    obsolete = {
        "hermes.default.compose": legacy_compose,
        "DREAM_SKILL_MIN_EVIDENCE": "5",
        "DREAM_SKILL_ACTIVATION_SCORE": None,
        "DREAM_SKILL_MAX_ACTIVE": "100",
        "RETIRED_SYNTHETIC_PARAMETER": "obsolete",
    }
    follower = Params.AI_PLANNER_SYSTEM_PROMPT
    customized = Params.AI_TOPIC_CONTINUITY_SYSTEM_PROMPT
    new_baseline = Params.AI_TOPIC_RESOLUTION_SYSTEM_PROMPT
    for name, value in overrides.items():
        monkeypatch.setenv(name, "invalid-request" if name in preserve else value)
    monkeypatch.setenv("ALLOW_USER_REGISTRATION", "true")
    monkeypatch.setenv("AUTH_SECRET_KEY", "synthetic-legacy-signing-secret-not-read")
    monkeypatch.setenv("WEB_PUSH_VAPID_KEYS", "synthetic-legacy-vapid-not-read")
    async with committed_database.begin() as connection:
        await connection.execute(delete(Param).where(Param.name.in_(set(overrides) | {
            Params.HARNESS_DEFAULT_COMPOSE, Params.SKILL_LEARNING_MIN_EVIDENCE,
            Params.SKILL_LEARNING_ACTIVATION_SCORE, Params.ALLOW_USER_REGISTRATION,
        })))
        connection.add_all(Param(name=name, value=value) for name, value in (obsolete | preserve).items())
        for name, value, digest in (
            (follower, None, "retired"),
            (customized, "keep custom prompt", "retired"),
            (new_baseline, "initialize baseline once", None),
        ):
            await connection.execute(update(Param).where(Param.name == name).values(
                value=value, default_digest=digest,
            ))
        for name, value in (
            (Params.MESSENGER_WHATSAPP_WEBHOOK_MAX_BYTES, "1048576"),
            (Params.PROCESS_SANITIZE_MAX_BYTES, "65537"),
            (Params.SKILL_LEARNING_MAX_ACTIVE, "42"),
        ):
            await connection.execute(update(Param).where(Param.name == name).values(value=value))

    before = await _snapshot(committed_database)
    _, declarations = _datasets()
    scope = declarations.protected_environment
    assert scope is not None and set(scope()) == {"ENCRYPTION_MASTER_KEY", *overrides}
    assert (await merge_native_dataset(declarations)).removed == len(obsolete)
    first = await _snapshot(committed_database)
    assert not set(obsolete) & first.keys()
    for name in _IDENTITY[1:]:
        assert first[name] == before[name]
    for name, raw in overrides.items():
        value = first[name][0]
        if name in preserve:
            assert first[name] == before[name] and value == preserve[name]
        elif params_service.is_secret(name):
            assert value is not None and value != raw
            assert decrypt_value(value) == params_service.normalize(name, raw)
        else:
            assert value == params_service.normalize(name, raw)
    assert first[Params.ALLOW_USER_REGISTRATION][0] == "false"
    assert first[Params.SKILL_LEARNING_MIN_EVIDENCE][0] == "5"
    assert first[Params.SKILL_LEARNING_ACTIVATION_SCORE][0] is None
    assert first[Params.SKILL_LEARNING_MAX_ACTIVE] == before[Params.SKILL_LEARNING_MAX_ACTIVE]
    assert first[Params.MESSENGER_WHATSAPP_WEBHOOK_MAX_BYTES][0] == "1000000"
    assert first[Params.PROCESS_SANITIZE_MAX_BYTES] == before[Params.PROCESS_SANITIZE_MAX_BYTES]
    assert first[follower][1] == params_service.prompt_default_digest(follower)
    assert first[customized] == before[customized]
    assert first[new_baseline][:2] == (before[new_baseline][0], params_service.prompt_default_digest(new_baseline))
    expected_compose = yaml.safe_load(legacy_compose)
    del expected_compose["services"]["agent"]["volumes"]
    assert yaml.safe_load(first[Params.HARNESS_DEFAULT_COMPOSE][0]) == expected_compose

    for name in overrides:
        monkeypatch.setenv(name, "invalid-new-setting-never-reparsed")
    assert await merge_native_dataset(declarations) == DbAdminDatasetResult()
    assert await _snapshot(committed_database) == first


@pytest.mark.asyncio
@pytest.mark.parametrize(("name", "invalid"), [
    (Params.BROWSER_VIEWPORT_WIDTH, "319"),
    (Params.MESSENGER_MAX_INLINE_MB, "nan"),
    (Params.HARNESS_MANAGER_URL, "https://user:synthetic-url-secret@host.example.test"),
    (Params.HARNESS_MANAGER_GALARIS_API_URL, "https://host.example.test:65536"),
    (Params.HARNESS_MANAGER_SECRET, "synthetic-invalid-fernet-key"),
    (Params.LOGFIRE_TOKEN, "synthetic private logfire token"),
])
async def test_invalid_missing_legacy_environment_stops_atomic_merge_without_echoing_input(
    committed_database, monkeypatch, name, invalid,
):
    for known in LEGACY_OPERATION_PARAMS:
        monkeypatch.delenv(known, raising=False)
    monkeypatch.setenv(name, invalid)
    async with committed_database.begin() as connection:
        await connection.execute(delete(Param).where(Param.name.in_((name, Params.ALLOW_USER_REGISTRATION))))
        connection.add(Param(name="RETIRED_SYNTHETIC_PARAMETER", value="untouched"))
    previous = await _snapshot(committed_database)
    with pytest.raises(DbAdminFatalError, match=name) as failure:
        await merge_native_dataset(_datasets()[1])
    assert invalid not in str(failure.value)
    assert await _snapshot(committed_database) == previous
