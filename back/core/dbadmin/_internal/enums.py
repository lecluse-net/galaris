"""Send the admitted ENUM batch to the Rust PostgreSQL transaction owner."""

from typing import TypedDict

from pydantic import TypeAdapter, ValidationError

from ..contracts import DbAdminFatalError, EnumTransition
from ..registry import DbAdminRegistry
from .native_postgres import postgres_operation


class EnumContext(TypedDict):
    database_name: str
    login: str
    role: str


_ACK = TypeAdapter(bool)


async def _run_enum_batch(
    transitions: tuple[EnumTransition, ...], registry: DbAdminRegistry, *,
    apply: bool, context: EnumContext | None,
) -> None:
    if not transitions:
        return
    mappings = {
        transition.name: declared.values
        for transition in transitions
        if (declared := registry.enum_mapping(transition.name)) is not None
    }
    frame = await postgres_operation("prepare-enums", {
        "transitions": [{
            "name": transition.name,
            "live_values": transition.live_values,
            "target_values": transition.target_values,
        } for transition in transitions],
        "mappings": mappings,
        "apply": apply,
        "context": context,
    })
    try:
        if _ACK.validate_json(frame, strict=True):
            return
    except ValidationError:
        pass
    raise DbAdminFatalError("Native DbAdmin did not confirm the ENUM batch")


async def validate_enum_preflight(
    transitions: tuple[EnumTransition, ...], registry: DbAdminRegistry, *, context: EnumContext | None = None,
) -> None:
    await _run_enum_batch(transitions, registry, apply=False, context=context)


async def prepare_enum_transitions(
    transitions: tuple[EnumTransition, ...], registry: DbAdminRegistry, *, context: EnumContext | None = None,
) -> None:
    await _run_enum_batch(transitions, registry, apply=True, context=context)
