"""Transfer old Process-based analyses and their paid inference in SQLx when eligible."""

from pydantic import BaseModel, ConfigDict

from app.task.facade import CommittedProcessWaits, notify_committed_process_waits
from core import settings
from core.database import run_postgres_command
from core.native_runtime import RuntimeFeature, runtime_binary


class _Receipt(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)

    moved: bool
    tasks: CommittedProcessWaits | None = None


async def move_document_analyses() -> bool:
    """Return False without mutation when the legacy operation must run whole."""

    binary = runtime_binary(RuntimeFeature.PROCESS_DOCUMENT_ANALYSIS_MIGRATION)
    if binary is None:
        return False
    output = await run_postgres_command(
        binary, "process-move-document-analyses", {}, timeout=settings.DBADMIN_COMMAND_TIMEOUT_SECONDS,
    )
    receipt = _Receipt.model_validate_json(output)
    if receipt.moved and receipt.tasks is not None:
        await notify_committed_process_waits(receipt.tasks)
    return receipt.moved
