"""Programmatic datasets for built-in services and their default connections."""

from __future__ import annotations

from collections.abc import Mapping
from functools import lru_cache
import json
from pathlib import Path
from typing import cast

from sqlalchemy import Table, select
from sqlalchemy.ext.asyncio import AsyncSession

from app.agent import Agent
from app.connection import Connection, ConnectionParam
from core.dbadmin import (
    DbAdminDataSource,
    DbAdminDataset,
    DbAdminFatalError,
    DbAdminReconciler,
    DbAdminRegistry,
)
from core.native_runtime import RuntimeFeature, runtime_binary

from .mandatory_services import (
    AUTO_CONNECTED_INTEGRATED_SERVICE_CODES,
    DEFAULT_ACTIVE_INTEGRATED_SERVICE_CODES,
    mandatory_service_rows,
    SYSTEM_SERVICE_CODES,
)
from .builtin_seed import LEGACY_NAMES
from .models import Service
from .descriptions import bridge_description
from .contracts import FILE_INDEXING_PARAM, MANAGEMENT_SCOPE_PARAM


def _legacy_indexing_defaults(record: Service, schema: dict[str, object]) -> dict[str, object]:
    from .service import default_global_params

    defaults: dict[str, object] = dict(default_global_params(schema))
    mail_only = record.mail_config is not None and (not record.file_share_config or record.file_share_config.get("service") == "mail")
    # Mail previously had no indexing preference. Its old column default did not express a user choice.
    if not mail_only and FILE_INDEXING_PARAM in defaults and FILE_INDEXING_PARAM not in (record.global_params or {}):
        defaults[FILE_INDEXING_PARAM] = {"value": record.file_indexing_mode or "excluded", "forced": False}
    return defaults


def _merge_global_defaults(existing: object | None, desired: object) -> object:
    """Add software defaults without overwriting administrator-owned values."""

    merged: dict[str, object] = {}
    if isinstance(existing, Mapping):
        existing_mapping = cast(Mapping[object, object], existing)
        merged.update({str(name): value for name, value in existing_mapping.items()})
    if isinstance(desired, Mapping):
        desired_mapping = cast(Mapping[object, object], desired)
        for name, value in desired_mapping.items():
            merged.setdefault(str(name), value)
    return merged


async def _service_name_rows(session: AsyncSession) -> tuple[dict[str, object], ...]:
    """Rename installed Services without changing their identities.

    The primary key is deliberately used for this dataset: the code itself is
    being renamed, while connections, function policies and credentials refer
    to the existing Service identity.
    """
    rows: list[dict[str, object]] = []
    for old_code, code, label in LEGACY_NAMES:
        legacy = await session.scalar(select(Service.id).where(Service.code == old_code))
        if legacy is None:
            continue
        if await session.scalar(select(Service.id).where(Service.code == code)) is not None:
            raise ValueError(f"Cannot rename the {old_code} Service: {code} already exists")
        rows.append({"id": legacy, "code": code, "label": label})
    return tuple(rows)


async def _legacy_calendar_provider_rows(session: AsyncSession) -> tuple[dict[str, object], ...]:
    """Free the Calendar code without replacing a historical external provider."""
    provider = await session.scalar(select(Service).where(Service.code == "calendar", Service.can_disable.is_(True)))
    if provider is None:
        return ()
    used = set(await session.scalars(select(Service.code).where(Service.code.like("calendar-provider%"))))
    code = "calendar-provider"
    suffix = 2
    while code in used:
        code = f"calendar-provider-{suffix}"
        suffix += 1
    return ({"id": provider.id, "code": code},)


async def _legacy_default_connection_rows(session: AsyncSession) -> tuple[dict[str, object], ...]:
    """Activate previously default-inactive connections before the Service is renamed."""
    has_scope_override = (
        select(ConnectionParam.id).where(
            ConnectionParam.connection_id == Connection.id,
            ConnectionParam.param_name == MANAGEMENT_SCOPE_PARAM,
            ConnectionParam.param_value.is_not(None),
        ).exists()
    )
    ids = await session.scalars(select(Connection.id).join(Service).join(Agent).where(
        Service.code.in_(("process_admin", "goal_management", "agent_admin", "service_admin")),
        Connection.active.is_(False),
        Agent.deleted_at.is_(None), ~has_scope_override,
    ))
    return tuple({"id": identity, "active": True} for identity in ids)


@lru_cache(maxsize=1)
def _policy_transfer_routes() -> dict[str, dict[str, list[str]]]:
    path = Path(__file__).with_name("policy_transfer_catalog.json")
    return cast(dict[str, dict[str, list[str]]], json.loads(path.read_text(encoding="utf-8")))


@lru_cache
def _policy_transfer_sql(stem: str) -> str:
    return Path(__file__).with_name(f"policy_transfer_{stem}.sql").read_text(encoding="utf-8")


async def move_galaris_function_policies(session: AsyncSession) -> None:
    """Compatibility path for explicit Service repair in the caller's transaction."""
    from .builtin_merge import rebind_action_history

    moves = _policy_transfer_routes()
    codes = set(moves) | {code for targets in moves.values() for code in targets}
    ids = dict((await session.execute(select(Service.code, Service.id).where(
        Service.code.in_(codes),
    ).order_by(Service.id).with_for_update())).tuples().all())
    for source, targets in moves.items():
        if source not in ids:
            continue
        for code, names in targets.items():
            if code not in ids:
                continue
            await move_function_policies(session, ids[source], ids[code], f"{source} and {code}", tuple(names))
        destinations = {(row.service_id, row.agent_id): row for row in await session.scalars(select(Connection).where(
            Connection.service_id.in_({ids[code] for code in targets if code in ids}), Connection.singleton_key == 0,
        ))}
        await rebind_action_history(session, ids[source],
            {name: ids[code] for code, names in targets.items() if code in ids for name in names}, destinations)


async def move_function_policies(
    session: AsyncSession, origin: int, destination: int, description: str, names: tuple[str, ...],
) -> None:
    """Run the same policy transfers for a caller-owned compatibility transaction."""
    await session.flush()
    connection = await session.connection()
    args = (origin, destination, list(names))
    await connection.exec_driver_sql(_policy_transfer_sql("connections"), args)
    for scope, reference in (("service", "service_id"), ("local", "connection_id")):
        result = await connection.exec_driver_sql(_policy_transfer_sql(scope), args)
        if result.scalar_one():
            raise ValueError(f"Conflicting {reference} function policies between {description}")


async def _service_rows(
    session: AsyncSession,
) -> tuple[dict[str, object], ...]:
    rows: list[dict[str, object]] = []
    # The preceding naming dataset updates the table directly. Refresh any Service
    # already present in this session before deriving administrator-owned defaults.
    existing = {
        record.code: record
        for record in await session.scalars(select(Service).execution_options(populate_existing=True))
    }
    for raw in mandatory_service_rows():
        row = dict(raw)
        messenger_config = row.get("messenger_config")
        if messenger_config is None:
            # Absence means "not owned by this source". An administrator or a
            # previously installed integration may legitimately own this value.
            row.pop("messenger_config", None)
        code = str(row["code"])
        if code in existing:
            if code in {"contact", "task"} and existing[code].can_disable:
                raise ValueError(f"Cannot install the mandatory {code} Service over an existing custom Service")
            row["global_params"] = _legacy_indexing_defaults(existing[code], cast(dict[str, object], row["connection_schema"]))
        rows.append(row)
    return tuple(rows)


async def _connection_rows(
    session: AsyncSession,
) -> tuple[dict[str, object], ...]:
    tool_rows = (
        await session.execute(
            select(Service.id, Service.code).where(Service.code.in_(AUTO_CONNECTED_INTEGRATED_SERVICE_CODES))
        )
    ).all()
    agent_query = Agent.histo_filter(select(Agent.id))
    agent_ids = tuple(int(value) for value in (await session.scalars(agent_query)).all())
    existing = set((await session.execute(select(Connection.service_id, Connection.agent_id))).all())
    legacy_conversation = await session.scalar(select(Service.id).where(Service.code == "conversation"))
    # The merge reads the old per-agent Chat activation before making Chat mandatory.
    mandatory_codes = SYSTEM_SERVICE_CODES - {"chat"} if legacy_conversation is not None else SYSTEM_SERVICE_CODES
    return tuple(
        {
            "service_id": int(service_id),
            "agent_id": agent_id,
            **(
                {
                    "active": str(service_code) in SYSTEM_SERVICE_CODES
                    or str(service_code) in DEFAULT_ACTIVE_INTEGRATED_SERVICE_CODES
                }
                if str(service_code) in mandatory_codes or (int(service_id), agent_id) not in existing
                else {}
            ),
        }
        for service_id, service_code in tool_rows
        for agent_id in agent_ids
    )


async def _bridge_description_rows(session: AsyncSession) -> tuple[dict[str, object], ...]:
    rows: list[dict[str, object]] = []
    for tool in (await session.scalars(select(Service))).all():
        previous_default = bridge_description(
            tool.messenger_config,
            tool.file_share_config,
            overview_only=True,
        )
        if tool.description and tool.description.strip() and tool.description != previous_default:
            continue
        description = bridge_description(tool.messenger_config, tool.file_share_config)
        if description:
            rows.append({"code": tool.code, "description": description})
    return tuple(rows)


def datasets(*, agent_id: int | None = None) -> tuple[DbAdminDataset, ...]:
    """Compile the Service datasets; ``agent_id`` scopes runtime connection repair."""

    connection_rows = _connection_rows
    if agent_id is not None:

        async def scoped_connection_rows(
            session: AsyncSession,
        ) -> tuple[dict[str, object], ...]:
            rows = await _connection_rows(session)
            return tuple(row for row in rows if row["agent_id"] == agent_id)

        connection_rows = scoped_connection_rows

    return (
        DbAdminDataset(
            key="app.services.legacy_default_connections",
            table=cast(Table, Connection.__table__),
            natural_key=("id",),
            rows=_legacy_default_connection_rows,
            update_columns=("active",),
        ),
        DbAdminDataset(
            key="app.services.legacy_calendar_provider",
            table=cast(Table, Service.__table__),
            natural_key=("id",),
            rows=_legacy_calendar_provider_rows,
            update_columns=("code",),
        ),
        DbAdminDataset(
            key="app.services.builtin_names",
            table=cast(Table, Service.__table__),
            natural_key=("id",),
            rows=_service_name_rows,
            update_columns=("code", "label"),
            depends_on=("app.services.legacy_default_connections", "app.services.legacy_calendar_provider"),
        ),
        DbAdminDataset(
            key="app.services.mandatory.services",
            table=cast(Table, Service.__table__),
            natural_key=("code",),
            rows=_service_rows,
            update_columns=(
                "label",
                "description",
                "capabilities",
                "can_disable",
                "mcp_config",
                "file_share_config",
                "messenger_config",
                "listener_config",
                "connection_schema",
                "global_params",
                "task_config",
            ),
            column_mergers={"global_params": _merge_global_defaults},
            depends_on=("core.params.declarations", "app.services.builtin_names"),
        ),
        DbAdminDataset(
            key="app.services.mandatory.connections",
            table=cast(Table, Connection.__table__),
            natural_key=("service_id", "agent_id"),
            rows=connection_rows,
            # Optional activation remains administrator-owned; system services converge active.
            update_columns=("active",),
            depends_on=("app.services.mandatory.services",),
        ),
        DbAdminDataset(
            key="app.services.bridge_descriptions",
            table=cast(Table, Service.__table__),
            natural_key=("code",),
            rows=_bridge_description_rows,
            update_columns=("description",),
            depends_on=("app.services.mandatory.services",),
        ),
    )


DATA_SOURCE = DbAdminDataSource(key="app.services", factory=datasets)
_NATIVE_BUILTIN_GROUP = "app.services.builtin"
_NATIVE_BUILTIN_KEYS = frozenset({
    "app.services.legacy_default_connections",
    "app.services.legacy_calendar_provider",
    "app.services.builtin_names",
    "app.services.mandatory.services",
})
_NATIVE_CONNECTION_KEYS = _NATIVE_BUILTIN_KEYS | {"app.services.mandatory.connections"}
_NATIVE_FULL_KEYS = _NATIVE_CONNECTION_KEYS | {"app.services.bridge_descriptions"}
_TOOL_RENAME_KEYS = frozenset({"app.services.rename_chat_tools", "app.services.rename_domain_tools"})
_BUILTIN_RETIREMENT_KEY = "app.services.merge_builtin_services"
_CONVERSATION_MERGE_KEY = "app.services.merge_conversation_into_chat"
_MEDIA_RETIREMENT_KEY = "app.services.merge_media_and_search"


def _register_builtin_datasets(registry: DbAdminRegistry) -> None:
    # Explicit contextual reconciliation keeps its transaction. Only DbAdmin
    # startup selects the compiled transactional implementation.
    native_keys: frozenset[str]
    allowed: tuple[frozenset[str], ...]
    if runtime_binary(RuntimeFeature.BUILTIN_SERVICE_CONNECTIONS) is not None:
        native_keys = registry.native_dataset_keys(_NATIVE_BUILTIN_GROUP)
        allowed = (_NATIVE_FULL_KEYS, _NATIVE_CONNECTION_KEYS)
    elif runtime_binary(RuntimeFeature.BUILTIN_SERVICE_DATASETS) is not None:
        # Early v87 carried no Service datasets. Later builds added the four
        # identity datasets without taking ownership of agent connections.
        native_keys = registry.native_dataset_keys(_NATIVE_BUILTIN_GROUP)
        allowed = (frozenset(), _NATIVE_BUILTIN_KEYS)
    else:
        native_keys = frozenset()
        allowed = (native_keys,)
    if native_keys not in allowed:
        raise DbAdminFatalError("Compiled DbAdmin built-in Service datasets do not match this backend version")
    if not native_keys:
        registry.register_data_source(DATA_SOURCE)
        return
    registry.register_native_datasets(_NATIVE_BUILTIN_GROUP)
    if native_keys != _NATIVE_FULL_KEYS:
        registry.register_data_source(DbAdminDataSource(
            key=DATA_SOURCE.key,
            factory=lambda: tuple(dataset for dataset in datasets() if dataset.key not in native_keys),
        ))


def register_dbadmin(registry: DbAdminRegistry) -> None:
    registry.register_native_reconcilers("app.services")
    registry.register_native_reconcilers("app.services.parameters")
    registry.register_native_reconcilers("app.services.policy_transfer")
    from .naming_migration import register_naming_migration
    register_naming_migration(registry)
    registry.register_native_actions("app.services.capabilities")
    registry.register_native_actions("app.services.protocols")
    _register_builtin_datasets(registry)
    compiled_builtin_retirement = registry.native_reconciler_keys("app.services.builtin_retirement")
    if not compiled_builtin_retirement:
        # A development checkout can still be mounted on an earlier runtime.
        from .builtin_merge import merge_builtin_services

        registry.register_reconciler(DbAdminReconciler(
            key=_BUILTIN_RETIREMENT_KEY, handler=merge_builtin_services,
            depends_on=("app.services.mandatory.connections",),
        ))
    elif compiled_builtin_retirement != frozenset({_BUILTIN_RETIREMENT_KEY}):
        raise DbAdminFatalError("Compiled DbAdmin built-in Service retirement catalogue is incomplete")
    else:
        registry.register_native_reconcilers("app.services.builtin_retirement")
    compiled_conversation_merge = registry.native_reconciler_keys("app.services.conversation_merge")
    if not compiled_conversation_merge:
        # A development checkout can still be mounted on an earlier runtime.
        from .builtin_merge import merge_conversation_into_chat

        registry.register_reconciler(DbAdminReconciler(
            key=_CONVERSATION_MERGE_KEY, handler=merge_conversation_into_chat,
            depends_on=("app.services.galaris_function_policies", _BUILTIN_RETIREMENT_KEY),
        ))
    elif compiled_conversation_merge != frozenset({_CONVERSATION_MERGE_KEY}):
        raise DbAdminFatalError("Compiled DbAdmin Conversation merge catalogue is incomplete")
    else:
        registry.register_native_reconcilers("app.services.conversation_merge")
    compiled_renames = registry.native_reconciler_keys("app.services.tool_renames")
    if not compiled_renames:
        # A development checkout can still be mounted on an earlier runtime.
        # Explicit runtime repair also keeps its caller-owned transaction.
        from .builtin_merge import rename_chat_tools, rename_domain_tools

        registry.register_reconciler(DbAdminReconciler(
            key="app.services.rename_chat_tools", handler=rename_chat_tools,
            depends_on=(_CONVERSATION_MERGE_KEY,),
        ))
        registry.register_reconciler(DbAdminReconciler(
            key="app.services.rename_domain_tools", handler=rename_domain_tools,
            depends_on=("app.services.rename_chat_tools",),
        ))
    elif compiled_renames != _TOOL_RENAME_KEYS:
        raise DbAdminFatalError("Compiled DbAdmin Service tool rename family is incomplete")
    else:
        registry.register_native_reconcilers("app.services.tool_renames")
    compiled_media_retirement = registry.native_reconciler_keys("app.services.media_retirement")
    if not compiled_media_retirement:
        # A development checkout can still be mounted on an earlier runtime.
        from .builtin_merge import merge_media_and_search_services

        registry.register_reconciler(DbAdminReconciler(
            key=_MEDIA_RETIREMENT_KEY, handler=merge_media_and_search_services,
            depends_on=("app.services.mandatory.connections",),
        ))
    elif compiled_media_retirement != frozenset({_MEDIA_RETIREMENT_KEY}):
        raise DbAdminFatalError("Compiled DbAdmin media and search Service retirement catalogue is incomplete")
    else:
        registry.register_native_reconcilers("app.services.media_retirement")
