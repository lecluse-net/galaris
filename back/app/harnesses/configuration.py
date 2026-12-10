"""Provider-neutral, revisioned execution configuration and capability negotiation."""

from sqlalchemy import select
from sqlalchemy.dialects.postgresql import insert
from pydantic import BaseModel, ConfigDict, Field

from app.agent import (
    HarnessCapability, HarnessCapabilityDescriptor, HarnessExecutionPolicy, driver_capabilities,
    list_driver_specs, negotiate_capabilities, DriverPipelinePolicy,
)
from core.database import get_db

from .models import HarnessExecutionConfiguration
from .openai_provider import provider

_INTERNAL = "internal"
_CLAUDE = "claude_embedded"
_EMBEDDED = (_INTERNAL, _CLAUDE)


class HarnessConfigurationConflict(RuntimeError):
    pass


class HarnessConfigurationUpdate(BaseModel):
    model_config = ConfigDict(extra="forbid")
    expected_revision: int = Field(ge=0)
    policy: HarnessExecutionPolicy


class HarnessConfigurationRead(BaseModel):
    provider_code: str
    label: str
    revision: int
    descriptor: HarnessCapabilityDescriptor
    pipeline_policy: DriverPipelinePolicy


class HarnessPipelineOption(BaseModel):
    provider_code: str
    label: str
    pipeline_policy: DriverPipelinePolicy


def pipeline_options() -> list[HarnessPipelineOption]:
    return [HarnessPipelineOption(provider_code=code, label=label, pipeline_policy=pipeline)
        for code, (label, _capabilities, pipeline) in _declarations().items()]


def _declarations() -> dict[str, tuple[str, frozenset[HarnessCapability], DriverPipelinePolicy]]:
    specs = {spec.code: spec for spec in list_driver_specs()}
    declarations = {code: (spec.label_key, driver_capabilities(spec), spec.pipeline_policy) for code, spec in specs.items()}
    spec = specs[provider.driver_code]
    declarations[provider.code] = (
        provider.label, driver_capabilities(spec) | provider.capabilities(), provider.pipeline_policy,
    )
    return declarations


def _stored_policy(row: HarnessExecutionConfiguration | None) -> HarnessExecutionPolicy:
    if row is None:
        return HarnessExecutionPolicy()
    values = dict(row.policy)
    if "max_parallel_tasks" in values:
        values.setdefault("max_parallel_work_items", values.pop("max_parallel_tasks"))
    return HarnessExecutionPolicy.model_validate(values)


async def _policy_rows(
    codes: tuple[str, ...], *, lock: bool = False,
) -> dict[str, HarnessExecutionConfiguration]:
    model = HarnessExecutionConfiguration
    query = select(model).where(model.provider_code.in_(codes), model.deleted_at.is_(None)).order_by(model.provider_code)
    if lock:
        query = query.with_for_update().execution_options(populate_existing=True)
    return {row.provider_code: row for row in await get_db().scalars(query)}


def _effective_policy(
    provider_code: str, rows: dict[str, HarnessExecutionConfiguration],
) -> tuple[HarnessExecutionPolicy, int]:
    own = rows.get(provider_code)
    # Keep restrictions scoped to the driver. Only the numeric limits and
    # their revision are shared, with the old Claude row as a fallback.
    limits = (rows.get(_INTERNAL) or rows.get(_CLAUDE)) if provider_code in _EMBEDDED else own
    policy = _stored_policy(limits).model_copy(update={
        "disabled_capabilities": _stored_policy(own).disabled_capabilities,
    })
    return policy, limits.revision if limits is not None else 0


async def read_policy(provider_code: str) -> tuple[HarnessExecutionPolicy, int]:
    codes = _EMBEDDED if provider_code in _EMBEDDED else (provider_code,)
    return _effective_policy(provider_code, await _policy_rows(codes))


async def describe_configuration(provider_code: str) -> HarnessConfigurationRead:
    declarations = _declarations()
    if provider_code not in declarations:
        raise LookupError(f"Unknown Harness provider: {provider_code!r}.")
    label, capabilities, pipeline_policy = declarations[provider_code]
    policy, revision = await read_policy(provider_code)
    return HarnessConfigurationRead(
        provider_code=provider_code, label=label, revision=revision,
        descriptor=negotiate_capabilities(capabilities, policy=policy, revision=revision),
        pipeline_policy=pipeline_policy,
    )


async def list_configurations() -> list[HarnessConfigurationRead]:
    declarations = _declarations()
    rows = await _policy_rows(tuple(declarations))
    result: list[HarnessConfigurationRead] = []
    for code, (label, capabilities, pipeline_policy) in declarations.items():
        policy, revision = _effective_policy(code, rows)
        result.append(HarnessConfigurationRead(
            provider_code=code, label=label, revision=revision,
            descriptor=negotiate_capabilities(capabilities, policy=policy, revision=revision),
            pipeline_policy=pipeline_policy,
        ))
    return result


async def update_configuration(
    provider_code: str, update: HarnessConfigurationUpdate,
) -> HarnessConfigurationRead:
    declarations = _declarations()
    if provider_code not in declarations:
        raise LookupError(f"Unknown Harness provider: {provider_code!r}.")
    _, capabilities, _ = declarations[provider_code]
    unknown = update.policy.disabled_capabilities - capabilities
    if unknown:
        raise ValueError(f"Capabilities not implemented by this Harness: {sorted(unknown)}")
    codes = _EMBEDDED if provider_code in _EMBEDDED else (provider_code,)
    rows = await _policy_rows(codes, lock=True)
    _, revision = _effective_policy(provider_code, rows)
    if update.expected_revision != revision:
        raise HarnessConfigurationConflict("The Harness configuration changed; reload it before saving.")
    db = get_db()
    storage_code = _INTERNAL if provider_code == _CLAUDE else provider_code
    row = rows.get(storage_code)
    shared = update.policy
    if provider_code == _CLAUDE:
        shared = shared.model_copy(update={"disabled_capabilities": _stored_policy(row).disabled_capabilities})
    if row is None:
        inserted = await db.scalar(insert(HarnessExecutionConfiguration).values(
            provider_code=storage_code, revision=revision + 1, policy=shared.model_dump(mode="json"),
        ).on_conflict_do_nothing(index_elements=[HarnessExecutionConfiguration.provider_code])
            .returning(HarnessExecutionConfiguration.id))
        if inserted is None:
            raise HarnessConfigurationConflict("The Harness configuration changed; reload it before saving.")
    else:
        row.revision = revision + 1
        row.policy = shared.model_dump(mode="json")
    if provider_code == _CLAUDE:
        claude = rows.get(_CLAUDE)
        if claude is None:
            claude = HarnessExecutionConfiguration(provider_code=_CLAUDE)
            db.add(claude)
        claude.revision = revision + 1
        claude.policy = update.policy.model_dump(mode="json")
    await db.commit()
    return await describe_configuration(provider_code)
