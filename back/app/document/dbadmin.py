"""Canonical documentary transfers; historical action identities remain resumable."""
import asyncio
import json
from typing import Literal
from pydantic import BaseModel, ConfigDict, Field, ValidationError
from sqlalchemy.ext.asyncio import AsyncSession
from core import settings
from core.database import run_postgres_command
from core.dbadmin import DbAdminAction, DbAdminFatalError, DbAdminPhase, DbAdminReconciler, DbAdminRegistry, SchemaTransitionSet
from core.native_runtime import RuntimeFeature, runtime_binary
from .independence import register_independence, transfer_complete, needs_independence
from . import document_thumbnail_cache

_INHERITANCE = "app.document.sharing_inheritance"
_EFFECTIVE_ACCESS = "app.document.effective_access"
_HISTORICAL_SPLIT_GROUP = "app.document.historical_split"
_HISTORICAL_SPLIT = "app.memory.document_split"
_THUMBNAILS_GROUP = "app.document.thumbnails"
_THUMBNAILS = "app.memory.document_thumbnail_pointer"
_CURRENT_SUMMARIES = "app.document.current_summaries"


def _summary_format_policy() -> dict[str, str]:
    # Native data workers inherit only the deployment policy needed for this
    # contribution. The signed registry remains the source of active formats.
    return {"APP_ENV": settings.APP_ENV,
            "PLUGIN_TRUSTED_PUBLISHERS": json.dumps(settings.PLUGIN_TRUSTED_PUBLISHERS),
            "PLUGIN_EXECUTABLE_PUBLISHERS": json.dumps(settings.PLUGIN_EXECUTABLE_PUBLISHERS)}


def needs_thumbnails(delta: SchemaTransitionSet) -> bool:
    return delta.table_added("documents") or delta.column_added("documents","thumbnail_id")


async def clean_thumbnails(_session: AsyncSession,_delta: SchemaTransitionSet) -> None:
    await asyncio.to_thread(document_thumbnail_cache.discard_all_legacy)


async def thumbnails_clean(_session: AsyncSession,_delta: SchemaTransitionSet) -> bool:
    return await asyncio.to_thread(lambda: next(document_thumbnail_cache.legacy_files(),None) is None)


def register_thumbnail_migration(registry: DbAdminRegistry) -> None:
    keys = registry.native_action_keys(_THUMBNAILS_GROUP)
    if keys:
        if keys != frozenset({_THUMBNAILS}):
            raise DbAdminFatalError("Compiled Document thumbnail migration has an unexpected catalogue group")
        registry.register_native_actions(_THUMBNAILS_GROUP)
        return
    registry.register_action(DbAdminAction(key=_THUMBNAILS, phase=DbAdminPhase.AFTER_EXPAND,
        checksum="single-document-thumbnail-without-revision-sidecars-v1", predicate=needs_thumbnails,
        handler=clean_thumbnails, postcondition=thumbnails_clean))


class _Reconciled(BaseModel):
    model_config = ConfigDict(extra="forbid")

    status: Literal["reconciled"]


class _InheritanceReconciled(_Reconciled):
    changed: int = Field(ge=0)


async def _run_legacy_document_command(
    feature: RuntimeFeature, command: str, receipt: type[_Reconciled],
) -> bool:
    binary = runtime_binary(feature)
    if binary is None:
        return False
    result = await run_postgres_command(binary, command, {}, timeout=settings.DBADMIN_COMMAND_TIMEOUT_SECONDS)
    try:
        receipt.model_validate_json(result, strict=True)
    except ValidationError:
        raise RuntimeError(f"The native {command} reconciler returned an invalid receipt") from None
    return True


async def _reconcile_sharing_at_startup(_session: AsyncSession) -> None:
    if not await _run_legacy_document_command(
        RuntimeFeature.DOCUMENT_SHARING_INHERITANCE, "document-reconcile-sharing-inheritance", _InheritanceReconciled,
    ):
        from .sharing_inheritance import reconcile_sharing
        await reconcile_sharing()


async def _reconcile_effective_access_at_startup(session: AsyncSession) -> None:
    if not await _run_legacy_document_command(
        RuntimeFeature.DOCUMENT_EFFECTIVE_ACCESS, "document-reconcile-effective-access", _Reconciled,
    ):
        from .effective_sharing import project_document_access
        await project_document_access(session)


def register_sharing_reconcilers(registry: DbAdminRegistry) -> None:
    if runtime_binary(RuntimeFeature.DOCUMENT_SHARING_CATALOGUE) is not None:
        registry.register_native_reconcilers("app.document.sharing")
        return
    # Protocol 87 takes these as individual commands. Older hot-reloaded
    # images keep the contextual Python transactions. Do not retry a failing
    # compiled action through either of these compatibility routes.
    registry.register_reconciler(DbAdminReconciler(key=_INHERITANCE, handler=_reconcile_sharing_at_startup))
    registry.register_reconciler(DbAdminReconciler(
        key=_EFFECTIVE_ACCESS, handler=_reconcile_effective_access_at_startup, depends_on=(_INHERITANCE,),
    ))


async def verify_historical_transfer(session: AsyncSession, delta: SchemaTransitionSet) -> None:
    if not await transfer_complete(session, delta):
        raise RuntimeError("The canonical Document transfer must complete before retiring the historical split action")


def register_historical_transfer(registry: DbAdminRegistry) -> None:
    keys = registry.native_action_keys(_HISTORICAL_SPLIT_GROUP)
    if keys:
        if keys != frozenset({_HISTORICAL_SPLIT}):
            raise DbAdminFatalError("Compiled historical Document transfer verifier has an unexpected catalogue group")
        registry.register_native_actions(_HISTORICAL_SPLIT_GROUP)
        return
    registry.register_action(DbAdminAction(key=_HISTORICAL_SPLIT, phase=DbAdminPhase.AFTER_EXPAND,
        checksum="autonomous-documents-preserve-historical-split-obligations-v1",
        compatible_checksums=frozenset({"documents-from-verified-immutable-archive-v1","separate-documents-preserve-resource-identities-and-history"}),
        predicate=needs_independence, handler=verify_historical_transfer, postcondition=transfer_complete))


def register_dbadmin(registry: DbAdminRegistry) -> None:
    # The remaining Python Memory projection reads Goal tracking content.
    # DbAdmin's native title reconciliation itself does not use this adapter.
    from .goal_document_adapter import register_goal_document_adapter
    register_goal_document_adapter()
    registry.register_native_reconcilers("app.document.goal_tracking")
    register_sharing_reconcilers(registry)
    registry.register_native_actions("app.document.formats")
    from .unification import register as register_typed_documents
    register_typed_documents(registry)
    from .summary_retirement import register
    register(registry)
    compiled_summaries = registry.native_reconciler_keys(_CURRENT_SUMMARIES)
    if not compiled_summaries:
        # A development checkout can still be mounted on an earlier runtime.
        from .resource_summaries import reconcile

        async def summaries(_session: AsyncSession) -> None:
            await reconcile()

        registry.register_reconciler(DbAdminReconciler(key=_CURRENT_SUMMARIES, handler=summaries))
    elif compiled_summaries == {_CURRENT_SUMMARIES}:
        registry.register_native_reconcilers(_CURRENT_SUMMARIES, protected_environment=_summary_format_policy)
    else:
        raise DbAdminFatalError("Compiled current Document summaries catalogue does not match this backend version")
    from .tool_migration import register_tool_migration
    registry.register_native_actions("app.document.role_capabilities")
    register_tool_migration(registry)
    register_independence(registry)
    registry.register_native_actions("app.document.historical_split_archive")
    register_historical_transfer(registry)
    register_thumbnail_migration(registry)
    registry.register_native_actions("app.document.goal_filing")
