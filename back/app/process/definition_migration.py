"""Transfer former BPMN Documents into Process tables, atomically per batch."""

from app.share import ShareGrant

from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy.orm import undefer
from pydantic import BaseModel, ConfigDict

from app.document import legacy_process_snapshot, retire_legacy_process_document
from core import settings
from core.database import run_postgres_command
from core.dbadmin import SchemaTransitionSet
from core.native_runtime import RuntimeFeature, runtime_binary

from .bpmn import compile_bpmn
from .models import ProcessDefinition, ProcessDefinitionRevision
from .document_format_migration import rename_bpmn


def needs_transfer(delta: SchemaTransitionSet) -> bool:
    return delta.column_added("process_definitions", "bpmn_xml")


class _TransferReceipt(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)

    transferred: bool


async def transfer_native_definitions() -> bool:
    """Use Rust only for a complete compatible cohort, with no writes on refusal."""
    binary = runtime_binary(RuntimeFeature.PROCESS_LEGACY_DEFINITION_STORAGE)
    if binary is None:
        return False
    response = await run_postgres_command(binary, "process-legacy-definition-storage", {"operation": "transfer"},
                                          timeout=settings.DBADMIN_COMMAND_TIMEOUT_SECONDS)
    return _TransferReceipt.model_validate_json(response).transferred


async def transfer_with_compatibility(session: AsyncSession, delta: SchemaTransitionSet) -> None:
    if not await transfer_native_definitions():
        await transfer_definitions(session, delta)


async def transfer_complete(session: AsyncSession, _delta: SchemaTransitionSet) -> bool:
    return await session.scalar(select(ProcessDefinition.id).where(ProcessDefinition.code.is_not(None),
        ProcessDefinition.document_id.is_not(None)).limit(1).execution_options(include_historized=True)) is None


async def transfer_definitions(session: AsyncSession, _delta: SchemaTransitionSet) -> None:
    from app.share import transfer_legacy_sharing as transfer_shares
    await transfer_shares(session)
    while True:
        rows = list(await session.scalars(select(ProcessDefinition).options(undefer(ProcessDefinition.bpmn_xml)).where(ProcessDefinition.code.is_not(None),
            ProcessDefinition.document_id.is_not(None)).order_by(ProcessDefinition.id).limit(50).with_for_update()
            .execution_options(include_historized=True, populate_existing=True)))
        if not rows:
            return
        for record in rows:
            assert record.document_id is not None
            source_id = record.document_id
            source = await legacy_process_snapshot(source_id)
            content = rename_bpmn(source["content"])
            compile_bpmn(content)
            if record.bpmn_xml is not None:
                raise ValueError("Process already owns content; refusing to overwrite it with a legacy source")
            record.bpmn_xml = content
            record.label = source["title"]
            record.revision, record.lock_version = source["revision"], source["lock_version"]
            record.agent_id, record.owner_user_id = source["owner_agent_id"], source["owner_user_id"]
            record.global_access, record.group_access = source["global_access"], source["group_access"]
            if source["deleted_at"] is not None:
                record.archived = True
            for entry in source["revisions"]:
                session.add(ProcessDefinitionRevision(id=entry["id"], process_id=record.id, revision=entry["revision"],
                    bpmn_xml=rename_bpmn(entry["content"]), author_agent_id=entry["author_agent_id"], created_at=entry["created_at"]))
            for grant in source["grants"]:
                session.add(ShareGrant(share_id=record.share_id, **grant))
            record.document_id = None
            await session.flush()
            await retire_legacy_process_document(source_id)
        await session.flush()
        await session.commit()
