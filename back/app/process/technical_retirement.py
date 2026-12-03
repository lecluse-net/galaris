"""Retire obsolete Process runs and their approvals in one SQLx transaction."""

from typing import Literal

from pydantic import BaseModel, ConfigDict

from app.task.facade import CommittedProcessWaits, notify_committed_process_waits
from core import settings
from core.database import run_postgres_command
from core.native_runtime import RuntimeFeature, runtime_binary


class _Receipt(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)

    retired: bool
    tasks: CommittedProcessWaits | None = None


async def retire_technical(workflow: Literal["avatar", "catalog_refresh"]) -> bool:
    """Return False only before any writes when the entire workflow needs compatibility."""

    binary = runtime_binary(RuntimeFeature.PROCESS_TECHNICAL_RETIREMENT)
    if binary is None:
        return False
    output = await run_postgres_command(
        binary, "process-retire-technical", {"workflow": workflow},
        timeout=settings.DBADMIN_COMMAND_TIMEOUT_SECONDS,
    )
    receipt = _Receipt.model_validate_json(output)
    if receipt.retired and receipt.tasks is not None:
        await notify_committed_process_waits(receipt.tasks)
    return receipt.retired
