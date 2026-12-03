"""Programmatic datasets compiled from bundled and installed skill sources."""

from __future__ import annotations

import json
from typing import cast

from loguru import logger
from sqlalchemy import Table, select, func
from sqlalchemy.ext.asyncio import AsyncSession

from app.agent import Agent, list_driver_specs
from core import settings
from core.dbadmin import DbAdminAction, DbAdminPhase, SchemaTransitionSet, DbAdminDataSource, DbAdminDataset, DbAdminRegistry, DbAdminReconciler
from core.native_runtime import RuntimeFeature, runtime_binary
from core.params import Param, Params

from . import storage
from .models import AgentSkill, Skill, SkillCategory
from .contracts import SKILL_CATALOGUE_LOCK


INITIAL_CATEGORY_LABEL = "Galaris"
_OWNERSHIP_RECOVERY = "app.skill.ownership_recovery"
_RENAME_TOOL = "app.skill.rename_tool"


async def _tool_renamed(session: AsyncSession, _delta: SchemaTransitionSet) -> bool:
    from app.services import ServiceModel
    reserved = await session.scalar(select(Skill.id).where(Skill.owner_agent_id.is_(None), Skill.code == "personnal"))
    return reserved is None and await session.scalar(select(ServiceModel.id).where(ServiceModel.code == "skill_management")) is None


async def _rename_tool(session: AsyncSession, _delta: SchemaTransitionSet) -> None:
    from app.services import ServiceModel
    from app.connection import Connection, ConnectionParam
    from app.services.contracts import MANAGEMENT_SCOPE_PARAM
    if await session.scalar(select(Skill.id).where(Skill.owner_agent_id.is_(None), Skill.code == "personnal")) is not None:
        raise RuntimeError("Historical generic skill 'personnal' must be renamed explicitly before reserving that URI branch; its files and record are preserved")
    legacy = await session.scalar(select(ServiceModel).where(ServiceModel.code == "skill_management").with_for_update())
    if legacy is None:
        return
    if await session.scalar(select(ServiceModel.id).where(ServiceModel.code == "skills")) is not None:
        raise RuntimeError("Conflicting Skills Tool identities; migration requires review")
    for connection_id in await session.scalars(select(Connection.id).where(
        Connection.service_id == legacy.id, Connection.active.is_(True),
    )):
        if await session.scalar(select(ConnectionParam.id).where(
            ConnectionParam.connection_id == connection_id, ConnectionParam.param_name == MANAGEMENT_SCOPE_PARAM)) is None:
            session.add(ConnectionParam(connection_id=connection_id, param_name=MANAGEMENT_SCOPE_PARAM, param_value="all"))
    # Keep the PK: connections, function settings and approval references survive.
    legacy.code = "skills"
    await session.flush()


async def _recover_releases(session: AsyncSession) -> None:
    from .ownership_recovery import recover_pending_ownership
    await session.execute(select(func.pg_advisory_xact_lock(SKILL_CATALOGUE_LOCK)))
    await recover_pending_ownership(session)


def compile_skill_rows() -> tuple[
    tuple[dict[str, object], ...],
    tuple[dict[str, object], ...],
    tuple[str, ...],
]:
    """Compile every filesystem source without touching the database."""

    system_rows: list[dict[str, object]] = []
    installed_rows: list[dict[str, object]] = []
    invalid: list[str] = []
    root = storage.ensure_root()
    pending_codes = {str(item["target_code"] if item.get("direction", "release") == "release" else item["code"])
                     for item in storage.pending_ownership_releases()}
    for definition in storage.SYSTEM_SKILLS:
        if not storage.inspect(definition.code).valid:
            invalid.append(definition.code)
        system_rows.append(
            {
                "code": definition.code,
                "owner_agent_id": None,
                "label": definition.label,
                "system": True,
                "global_enabled": definition.default_enabled,
            }
        )
    for directory in sorted(root.iterdir()):
        if directory.name.startswith(".") or not directory.is_dir() or directory.is_symlink():
            continue
        try:
            code = storage.validate_code(directory.name)
        except ValueError:
            invalid.append(directory.name)
            continue
        if storage.is_system_code(code):
            continue
        if code in pending_codes:
            continue
        if code == "personnal":
            raise RuntimeError("Legacy generic skill 'personnal' conflicts with the reserved URI branch; preserve and rename it explicitly")
        if not storage.inspect(code).valid:
            invalid.append(code)
        installed_rows.append({"code": code, "owner_agent_id": None, "label": code, "system": False})
    if invalid:
        logger.warning("DbAdmin found invalid skill directories: {}", invalid)
    return tuple(system_rows), tuple(installed_rows), tuple(invalid)


async def _system_skill_rows(
    _session: AsyncSession,
) -> tuple[dict[str, object], ...]:
    rows, _installed, _invalid = compile_skill_rows()
    return rows


async def _installed_skill_rows(
    _session: AsyncSession,
) -> tuple[dict[str, object], ...]:
    await _session.execute(select(func.pg_advisory_xact_lock(SKILL_CATALOGUE_LOCK)))
    _system, rows, _invalid = compile_skill_rows()
    return rows


async def _assignment_rows(
    session: AsyncSession,
) -> tuple[dict[str, object], ...]:
    await session.execute(select(func.pg_advisory_xact_lock(SKILL_CATALOGUE_LOCK)))
    driver_codes = tuple(spec.code for spec in list_driver_specs())
    agent_ids = tuple(
        int(value)
        for value in (
            await session.scalars(
                select(Agent.id).where(Agent.agent_driver.in_(driver_codes))
            )
        ).all()
    )
    skills = (await session.execute(
        select(Skill.id, Skill.code).where(Skill.owner_agent_id.is_(None))
    )).tuples().all()
    galaris_agent_id = await session.scalar(select(Param.value).where(Param.name == Params.GALARIS_AGENT_ID))
    return tuple(
        {
            "agent_id": agent_id,
            "skill_id": skill_id,
            "active": True if code == storage.PLUGIN_DEVELOPMENT_SKILL_CODE and str(agent_id) == galaris_agent_id else None,
        }
        for skill_id, code in skills
        for agent_id in agent_ids
    )


async def _galaris_category_rows(
    session: AsyncSession,
) -> tuple[dict[str, object], ...]:
    category_id = await session.scalar(
        select(SkillCategory.id).where(SkillCategory.label == INITIAL_CATEGORY_LABEL)
    )
    if category_id is None:
        raise RuntimeError("DbAdmin could not resolve the Galaris skill category")
    return tuple(
        {"code": definition.code, "owner_agent_id": None, "category_id": category_id}
        for definition in storage.SYSTEM_SKILLS
        if definition.code == "galaris" or definition.code.startswith("galaris-")
    )


def datasets() -> tuple[DbAdminDataset, ...]:
    return (
        DbAdminDataset(
            key="app.skill.system",
            table=cast(Table, Skill.__table__),
            natural_key=("owner_agent_id", "code"),
            rows=_system_skill_rows,
            # global_enabled is an installation default and remains admin-owned.
            update_columns=("label", "system"),
            depends_on=("app.services.mandatory.connections",),
        ),
        DbAdminDataset(
            key="app.skill.installed",
            table=cast(Table, Skill.__table__),
            natural_key=("owner_agent_id", "code"),
            rows=_installed_skill_rows,
            # User labels and activation policy remain untouched.
            update_columns=(),
            depends_on=("app.skill.system",),
        ),
        DbAdminDataset(
            key="app.skill.galaris_category",
            table=cast(Table, SkillCategory.__table__),
            natural_key=("label",),
            rows=({"label": INITIAL_CATEGORY_LABEL},),
            update_columns=(),
            depends_on=("app.skill.installed",),
        ),
        DbAdminDataset(
            key="app.skill.galaris_category_assignments",
            table=cast(Table, Skill.__table__),
            natural_key=("owner_agent_id", "code"),
            rows=_galaris_category_rows,
            update_columns=("category_id",),
            # Fill missing defaults while preserving administrator classifications.
            update_only_null=True,
            depends_on=("app.skill.galaris_category",),
        ),
        DbAdminDataset(
            key="app.skill.assignments",
            table=cast(Table, AgentSkill.__table__),
            natural_key=("agent_id", "skill_id"),
            rows=_assignment_rows,
            update_columns=(),
            depends_on=("app.skill.galaris_category_assignments", "core.params.declarations"),
        ),
    )


DATA_SOURCE = DbAdminDataSource(key="app.skill", factory=datasets)


def _native_environment() -> dict[str, str]:
    # Keep hybrid driver extensions and the configured storage mount consistent
    # with the Python APIs while the dedicated worker owns the transaction.
    return {
        **_skills_root_environment(),
        "GALARIS_DBADMIN_SKILL_DRIVERS": json.dumps([spec.code for spec in list_driver_specs()]),
    }


def _skills_root_environment() -> dict[str, str]:
    return {"GALARIS_DBADMIN_SKILLS_ROOT": settings.GALARIS_SKILLS_ROOT}


def _personal_learning_action() -> DbAdminAction:
    from .learning_upgrade import needs_personal_learning, personal_learning_complete, transfer_with_compatibility

    return DbAdminAction(
        key="app.skill.personal_learning", phase=DbAdminPhase.AFTER_EXPAND,
        checksum="personal-files-evidence-and-suspension-v1",
        predicate=needs_personal_learning, handler=transfer_with_compatibility,
        postcondition=personal_learning_complete,
    )


def register_dbadmin(registry: DbAdminRegistry) -> None:
    native_skill = runtime_binary(RuntimeFeature.SKILL_BOOTSTRAP) is not None
    if native_skill:
        registry.register_native_datasets("app.skill", protected_environment=_native_environment)
    else:
        registry.register_data_source(DATA_SOURCE)
    native_actions = registry.native_action_keys("app.skill")
    if "app.skill.personal_learning" not in native_actions:
        registry.register_action(_personal_learning_action())
    if native_actions:
        registry.register_native_actions("app.skill", protected_environment=_skills_root_environment)
    if _RENAME_TOOL not in native_actions:
        registry.register_action(DbAdminAction(
            key=_RENAME_TOOL, phase=DbAdminPhase.AFTER_EXPAND,
            checksum="same-tool-id-explicit-legacy-active-all-v1",
            predicate=lambda _delta: True, handler=_rename_tool, postcondition=_tool_renamed,
        ))
    if native_skill and _OWNERSHIP_RECOVERY in registry.native_reconciler_keys("app.skill"):
        registry.register_native_reconcilers("app.skill", protected_environment=_skills_root_environment)
    else:
        registry.register_reconciler(DbAdminReconciler(
            key=_OWNERSHIP_RECOVERY, handler=_recover_releases,
            depends_on=("app.skill.assignments",),
        ))
