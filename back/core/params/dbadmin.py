"""Programmatic DbAdmin data source for declared application parameters."""

from __future__ import annotations

import os
import secrets
from typing import cast

import yaml
from sqlalchemy import Table, select, update
from sqlalchemy.ext.asyncio import AsyncSession

from core import settings
from core.dbadmin import (
    DbAdminDataSource,
    DbAdminDataset,
    DbAdminDatasetResult,
    DbAdminRegistry,
)
from core.native_runtime import RuntimeFeature, runtime_binary

from . import params_service
from ._bootstrap_policy import LEGACY_OPERATION_PARAMS, MOVED_SKILL_PARAMS, SIZE_DEFAULT_UPGRADES
from .access import parameter_privileges
from .models import Param
from .consts import DEFAULT_PARAMS, Params
from core.util import encrypt_value
from .web_push import create_vapid_keys, deserialize_vapid_keys, serialize_vapid_keys


async def _declared_rows(
    session: AsyncSession, *, native_identity: bool = False,
) -> tuple[dict[str, object], ...]:
    """Seed missing preferences from the supported legacy configuration."""
    legacy = await session.scalar(select(Param.value).where(Param.name == "hermes.default.compose"))
    rows = params_service.declared_rows()
    skill_values = {
        MOVED_SKILL_PARAMS[name]: value
        for name, value in (await session.execute(
            select(Param.name, Param.value).where(Param.name.in_(MOVED_SKILL_PARAMS))
        )).tuples()
    }
    existing = set(await session.scalars(select(Param.name).where(
        Param.name.in_(LEGACY_OPERATION_PARAMS)
    )))
    for row in rows:
        name = str(row["name"])
        parameter_privileges(name)  # New declarations must also declare their functional policy.
        if name in skill_values:
            row["value"] = skill_values[name]
        if name == Params.WEB_PUSH_VAPID_KEYS:
            stored = await session.scalar(select(Param).where(Param.name == name))
            if stored is not None:
                deserialize_vapid_keys(params_service.reveal(name, stored.value) or "")
            elif native_identity:
                raise ValueError("The compiled DbAdmin Web Push identity is missing")
            else:
                keys = create_vapid_keys()
                row["value"] = encrypt_value(serialize_vapid_keys(keys))
        if name == Params.AUTH_SECRET_KEY:
            stored = await session.scalar(select(Param).where(Param.name == name))
            if stored is not None:
                # A missing/corrupt stored value must stop startup, never rotate the key.
                params_service.reveal(name, stored.value)
            elif native_identity:
                raise ValueError("The compiled DbAdmin authentication identity is missing")
            else:
                row["value"] = encrypt_value(secrets.token_hex(32))
        if name in LEGACY_OPERATION_PARAMS and name not in existing:
            value = os.environ.get(name)
            if value is not None and value.strip():
                normalized = params_service.normalize(name, value)
                row["value"] = encrypt_value(normalized) if normalized and params_service.is_secret(name) else normalized
    if legacy is not None:
        for row in rows:
            if row["name"] == Params.HARNESS_DEFAULT_COMPOSE:
                row["value"] = legacy
    # update_columns=() preserves an existing common value, including an explicit reset.
    return rows


def _without_legacy_harness_mounts(value: str | None) -> str | None:
    """Remove the old Hermes template mounts copied into shared preferences.

    The provider templates already own these mounts. Keeping them in the common
    override replaces other providers' storage and references an undeclared volume.
    Only the exact inherited pair is repaired; deliberate custom mounts are kept.
    """
    if not value:
        return value
    try:
        parsed: object = yaml.safe_load(value)
    except yaml.YAMLError:
        return value
    if not isinstance(parsed, dict):
        return value
    compose = cast(dict[str, object], parsed)
    services = compose.get("services")
    if not isinstance(services, dict):
        return value
    agent = cast(dict[str, object], services).get("agent")
    if not isinstance(agent, dict):
        return value
    overrides = cast(dict[str, object], agent)
    mounts = overrides.get("volumes")
    if mounts not in (
        ["hermes-bin:/opt/hermes", "./data:/opt/data"],
        ["./data:/opt/data", "hermes-bin:/opt/hermes"],
    ):
        return value
    declared_volumes = compose.get("volumes")
    if isinstance(declared_volumes, dict) and "hermes-bin" in declared_volumes:
        return value
    del overrides["volumes"]
    return str(yaml.safe_dump(compose, allow_unicode=True, sort_keys=False))


async def _reload_runtime_params(
    session: AsyncSession,
    _result: DbAdminDatasetResult,
) -> None:
    shared_compose = await session.scalar(
        select(Param).where(Param.name == Params.HARNESS_DEFAULT_COMPOSE)
    )
    if shared_compose is not None:
        previous = shared_compose.value
        repaired = _without_legacy_harness_mounts(previous)
        if repaired != previous:
            await session.execute(
                update(Param).where(
                    Param.name == Params.HARNESS_DEFAULT_COMPOSE,
                    Param.value == previous,
                ).values(value=repaired)
            )
    # Advance packaged size defaults only. Other administrator values and NULL
    # resets remain untouched; repeated synchronization is a no-op.
    for name, old_values in SIZE_DEFAULT_UPGRADES.items():
        await session.execute(
            update(Param).where(Param.name == name, Param.value.in_(old_values))
            .values(value=DEFAULT_PARAMS[name]["value"])
        )
    prompts = list(
        (
            await session.scalars(
                select(Param).where(Param.name.in_(params_service.prompt_names()))
            )
        ).all()
    )
    for prompt in prompts:
        current_digest = params_service.prompt_default_digest(prompt.name)
        # Followers always advance.  Existing custom values receive their
        # initial baseline once; later packaged changes deliberately leave a
        # stale digest for the UI to resolve.
        if prompt.value is None or prompt.default_digest is None:
            prompt.default_digest = current_digest
    await session.flush()
    await params_service.refresh()


def datasets(*, native_identity: bool = False) -> tuple[DbAdminDataset, ...]:
    async def rows(session: AsyncSession) -> tuple[dict[str, object], ...]:
        return await _declared_rows(session, native_identity=native_identity)

    return (
        DbAdminDataset(
            key="core.params.declarations",
            table=cast(Table, Param.__table__),
            natural_key=("name",),
            rows=rows,
            # The declaration owns existence, never an administrator value.
            update_columns=(),
            delete_missing=True,
            after_merge=_reload_runtime_params,
            depends_on=("core.params.identity",) if native_identity else ("core.authorize.admin_grants",),
        ),
    )


DATA_SOURCE = DbAdminDataSource(key="core.params", factory=datasets)


async def _refresh_committed_params(_session: AsyncSession, _result: DbAdminDatasetResult) -> None:
    await params_service.refresh()


def _declaration_environment() -> dict[str, str]:
    # Do not hand over AUTH_SECRET_KEY, VAPID values or the rest of the environment.
    # The compiled transaction inspects these legacy values only for missing rows.
    return {
        "ENCRYPTION_MASTER_KEY": settings.ENCRYPTION_MASTER_KEY,
        **{name: os.environ[name] for name in LEGACY_OPERATION_PARAMS if name in os.environ},
    }


def register_dbadmin(registry: DbAdminRegistry) -> None:
    if runtime_binary(RuntimeFeature.PARAMETER_BOOTSTRAP_IDENTITY) is None:
        registry.register_data_source(DATA_SOURCE)
        return
    registry.register_native_datasets("core.params.identity", protected_environment=lambda: {
        "ENCRYPTION_MASTER_KEY": settings.ENCRYPTION_MASTER_KEY,
    })
    if runtime_binary(RuntimeFeature.PARAMETER_BOOTSTRAP_DECLARATIONS) is not None:
        registry.register_native_datasets(
            "core.params",
            protected_environment=_declaration_environment,
            after_commit=lambda _: _refresh_committed_params,
        )
        return
    registry.register_data_source(DbAdminDataSource(key="core.params", factory=lambda: datasets(native_identity=True)))
