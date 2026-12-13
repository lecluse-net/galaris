"""Remember MCP acknowledgements before the harness receives the response."""

from collections.abc import Awaitable, Callable, Mapping
from dataclasses import dataclass
from typing import Literal, cast
from uuid import UUID

from loguru import logger
from sqlalchemy import select
from sqlalchemy.dialects.postgresql import insert

from core.database import get_db, get_db_session
from core.util import complete_await

from .contracts import EXECUTION_META_KEY, ToolCallRejectedError, ToolPermissionRejectedError
from .models import WorkMcpReceipt


@dataclass(frozen=True)
class WorkMcpEffect:
    agent_id: int
    work_id: UUID
    tool_name: str
    operation_id: UUID
    arguments: Mapping[str, object]


type WorkMcpEffectProbe = Callable[[WorkMcpEffect], Awaitable[bool]]
_effect_probes: dict[str, WorkMcpEffectProbe] = {}


def register_work_mcp_effect_probe(tool_names: tuple[str, ...], probe: WorkMcpEffectProbe) -> None:
    """Register read-only evidence owned by the connector for these exact tools."""
    for name in tool_names:
        _effect_probes[name] = probe


async def verify_work_mcp_effect(effect: WorkMcpEffect) -> bool:
    probe = _effect_probes.get(effect.tool_name)
    return probe is not None and await probe(effect)


def mcp_effect_confirmation(operation_id: UUID) -> dict[str, object]:
    return {
        "status": "effect_confirmed",
        "operation_id": str(operation_id),
        "instruction": "The connector verified that the original operation took effect. Do not repeat it.",
    }


def mcp_acknowledgement(operation_id: UUID) -> dict[str, object]:
    return {
        "status": "acknowledged",
        "operation_id": str(operation_id),
        "instruction": "Galaris retained a receipt for the original tool call. Use authorized reads to check the result if needed. "
                       "Do not repeat this operation.",
    }


async def recover_work_mcp_receipt(agent_id: int, work_id: UUID, name: str, operation_id: UUID) -> dict[str, object] | None:
    status = await work_mcp_dispatch_status(agent_id, work_id, name, operation_id)
    return mcp_acknowledgement(operation_id) if status == "acknowledged" else None


async def work_mcp_dispatch_status(agent_id: int, work_id: UUID, name: str, operation_id: UUID) -> Literal[
    "unclaimed", "claimed", "acknowledged",
]:
    row = (await get_db().execute(select(WorkMcpReceipt.agent_id, WorkMcpReceipt.tool_name, WorkMcpReceipt.acknowledged).where(
        WorkMcpReceipt.work_id == work_id, WorkMcpReceipt.operation_uuid == operation_id,
    ))).one_or_none()
    if row is None:
        return "unclaimed"
    # A conflicting operation identity can never be evidence of a safe retry.
    return "acknowledged" if row == (agent_id, name, True) else "claimed"


async def claim_work_mcp_dispatch(agent_id: int, work_id: UUID, authorize: Callable[[], Awaitable[None]],
                                  name: str, operation_id: UUID) -> None:
    """Run inside the authorization transaction immediately before dispatch."""
    try:
        await authorize()
    except PermissionError as exc:
        raise ToolPermissionRejectedError("This Galaris attempt no longer authorizes the action.") from exc
    claimed = await get_db().scalar(insert(WorkMcpReceipt).values(
        work_id=work_id, agent_id=agent_id, operation_uuid=operation_id, tool_name=name, acknowledged=False,
    ).on_conflict_do_nothing(index_elements=["work_id", "operation_uuid"]).returning(WorkMcpReceipt.id))
    if claimed is None:
        raise ToolCallRejectedError("This MCP operation has already been admitted for dispatch.")


async def record_work_mcp_receipt(agent_id: int, work_id: UUID, name: str, operation_id: UUID) -> None:
    await get_db().execute(insert(WorkMcpReceipt).values(
        work_id=work_id, agent_id=agent_id, operation_uuid=operation_id, tool_name=name, acknowledged=True,
    ).on_conflict_do_update(index_elements=["work_id", "operation_uuid"], set_={"acknowledged": True},
        where=(WorkMcpReceipt.agent_id == agent_id) & (WorkMcpReceipt.tool_name == name)
              & WorkMcpReceipt.acknowledged.is_(False)))


async def _persist_forwarded_receipt(agent_id: int, work_id: UUID, name: str, operation_id: UUID) -> None:
    try:
        async with get_db_session():
            await record_work_mcp_receipt(agent_id, work_id, name, operation_id)
    except Exception as exc:
        logger.warning("Could not persist MCP acknowledgement for operation {} ({})", operation_id, type(exc).__name__)


def forwarded_receipt_operation(meta: Mapping[str, object] | None, *, flag: str = "durable_receipt") -> UUID | None:
    raw = meta.get(EXECUTION_META_KEY) if meta else None
    if not isinstance(raw, Mapping) or cast(Mapping[str, object], raw).get(flag) is not True:
        return None
    identifier = cast(Mapping[str, object], raw).get("operation_id")
    if not isinstance(identifier, str):
        return None
    try:
        return UUID(identifier)
    except ValueError:
        return None


async def record_forwarded_receipt(agent_id: int, work_id: UUID, name: str, operation_id: UUID) -> None:
    # Once the provider replied, finish writing its acknowledgement on cancellation.
    await complete_await(_persist_forwarded_receipt(agent_id, work_id, name, operation_id))
