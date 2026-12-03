"""Remove obsolete technical workflows during database convergence."""

from sqlalchemy import delete, select
from sqlalchemy.ext.asyncio import AsyncSession

from app.services import ServiceModel
from core.dbadmin import DbAdminAction, DbAdminPhase, DbAdminReconciler, DbAdminRegistry

from .document_analysis_migration import move_document_analyses
from .models import ProcessDefinition, ProcessRun
from .process_service import TERMINAL_STATUSES, apply_engine_snapshot, refresh_run
from .schemas import EngineError, EngineRunSnapshot
from .technical_retirement import retire_technical

_AVATAR_KEY = "app.process.remove_avatar_workflows"
_TECHNICAL_RETIREMENT = "app.process.technical_retirement"
_DOCUMENT_ANALYSIS_MIGRATION = "app.process.document_analysis_migration"
_MOVE_ANALYSES = "app.process.move_document_analyses"


async def _purge_avatar_processes(session: AsyncSession) -> None:
    if await retire_technical("avatar"):
        return
    await _purge_technical_processes(session, "agent", "agent_admin", "avatar",
        "Avatar generation now uses a direct function; this obsolete workflow was removed.")


async def _purge_catalog_refresh_processes(session: AsyncSession) -> None:
    if await retire_technical("catalog_refresh"):
        return
    await _purge_technical_processes(session, "service", "service_admin", "catalog_refresh",
        "Catalogue refresh now uses direct app.services functions; retry the unfinished agents there.")


async def _purge_technical_processes(session: AsyncSession, service_code: str, engine_code: str, operation: str,
                                     message: str) -> None:
    definitions = list((await session.scalars(select(ProcessDefinition).where(
        ProcessDefinition.service_id.in_(select(ServiceModel.id).where(ServiceModel.code == service_code)),
        ProcessDefinition.engine_process_id.regexp_match(rf"^{engine_code}:[0-9]+:{operation}$"),
    ).execution_options(include_historized=True))).all())
    for definition in definitions:
        runs = list((await session.scalars(select(ProcessRun).where(
            ProcessRun.process_id == definition.id,
        ).with_for_update().execution_options(include_historized=True))).all())
        for run in runs:
            if run.deleted_at is None:
                if run.status not in TERMINAL_STATUSES:
                    await apply_engine_snapshot(run, EngineRunSnapshot(status="error", error=EngineError(
                        code=f"{operation}_process_removed", message=message,
                    )), f"{operation}.workflow.removed")
                # Settle existing approval receipts and wake any waiting Task before purging.
                if permit := run.launch_snapshot.get("authorization_permit"):
                    from uuid import UUID
                    from app.services.facade import finish_action
                    await finish_action(UUID(str(permit)), deferred=True,
                        outcome="completed" if run.status == "success" else "failed")
                await refresh_run(run.id)
        # This targeted hard purge is intentional. FK cascades remove jobs, events and
        # conversation links; LLM calls and incidents retain their history with a null FK.
        await session.execute(delete(ProcessRun).where(ProcessRun.process_id == definition.id)
                              .execution_options(synchronize_session=False))
        await session.execute(delete(ProcessDefinition).where(ProcessDefinition.id == definition.id)
                              .execution_options(synchronize_session=False))


def register_dbadmin(registry: DbAdminRegistry) -> None:
    from .document_format_migration import register as register_document_formats
    register_document_formats(registry)
    from .definition_migration import needs_transfer, transfer_complete, transfer_with_compatibility
    registry.register_action(DbAdminAction(
        key="app.process.native_definition_storage", phase=DbAdminPhase.AFTER_EXPAND,
        checksum="process-owned-bpmn-and-history-v1", predicate=needs_transfer,
        handler=transfer_with_compatibility, postcondition=transfer_complete,
    ))
    registry.register_native_reconcilers("app.process.participants")
    compiled = registry.native_reconciler_keys(_TECHNICAL_RETIREMENT)
    if compiled:
        registry.register_native_reconcilers(_TECHNICAL_RETIREMENT)
    if "app.process.remove_catalog_refresh_workflows" not in compiled:
        registry.register_reconciler(DbAdminReconciler(
            key="app.process.remove_catalog_refresh_workflows", handler=_purge_catalog_refresh_processes,
            depends_on=("app.services.mandatory.services",),
        ))
    if _AVATAR_KEY not in compiled:
        registry.register_reconciler(DbAdminReconciler(
            key=_AVATAR_KEY, handler=_purge_avatar_processes,
            depends_on=("app.services.mandatory.services",),
        ))
    if _MOVE_ANALYSES in registry.native_reconciler_keys(_DOCUMENT_ANALYSIS_MIGRATION):
        registry.register_native_reconcilers(_DOCUMENT_ANALYSIS_MIGRATION)
    else:
        registry.register_reconciler(DbAdminReconciler(
            key=_MOVE_ANALYSES, handler=_move_document_analyses,
            depends_on=("app.services.mandatory.services",),
        ))


async def _move_document_analyses(session: AsyncSession) -> None:
    """Transfer exact internal workflows atomically, leaving business workflows alone."""
    if await move_document_analyses():
        return
    await _move_document_analyses_legacy(session)


async def _move_document_analyses_legacy(session: AsyncSession) -> None:
    from app.llm.facade import import_document_analysis

    definitions = list(await session.scalars(select(ProcessDefinition).where(
        ProcessDefinition.service_id.in_(select(ServiceModel.id).where(ServiceModel.code == "galaris")),
        ProcessDefinition.engine_process_id.regexp_match(r"^galaris:[0-9]+:document_analysis$"),
    ).execution_options(include_historized=True)))
    for definition in definitions:
        runs = list(await session.scalars(select(ProcessRun).where(
            ProcessRun.process_id == definition.id,
        ).with_for_update().execution_options(include_historized=True)))
        for run in runs:
            await import_document_analysis(run.id, agent_id=run.launcher_agent_id, task_id=run.task_id,
                input_data=run.input, checkpoint=run.engine_metadata,
                status=run.status if run.status in TERMINAL_STATUSES | {"unknown", "cancelling"} else "running",
                output=run.output, error={"code": run.error_code, "message": run.error_message or "Analysis failed"}
                    if run.error_code else None,
                dispatch={**run.launch_snapshot, "claimed": run.engine_run_id is not None},
                idempotency_key=run.idempotency_key if definition.deleted_at is None and run.deleted_at is None else None)
            if run.await_task_id is not None and run.deleted_at is None:
                # Generic Process waiters cannot remain attached to deleted rows.
                if run.status not in TERMINAL_STATUSES:
                    await apply_engine_snapshot(run, EngineRunSnapshot(status="error", error=EngineError(
                        code="document_analysis_moved",
                        message="Analysis moved to document_analysis_get with the same run identifier.",
                    )), "document.analysis.moved")
                await refresh_run(run.id)
        await session.execute(delete(ProcessRun).where(ProcessRun.process_id == definition.id)
            .execution_options(synchronize_session=False))
        await session.execute(delete(ProcessDefinition).where(ProcessDefinition.id == definition.id)
            .execution_options(synchronize_session=False))
