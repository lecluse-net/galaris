"""DbAdmin owns the additive Dataset transfer and its postconditions."""

from sqlalchemy.ext.asyncio import AsyncSession

from core.dbadmin import DbAdminAction, DbAdminFatalError, DbAdminPhase, DbAdminReconciler, DbAdminRegistry, SchemaTransitionSet

_CURRENT_SUMMARIES = "app.dataset.current_summaries"


async def transfer(_session: AsyncSession, _delta: SchemaTransitionSet) -> None:
    from app.share import transfer_legacy_sharing as transfer_shares
    await transfer_shares(_session)
    from .migration import migrate_legacy
    await migrate_legacy()


async def complete(_session: AsyncSession, _delta: SchemaTransitionSet) -> bool:
    from .migration import migration_complete
    return await migration_complete()


def register_dbadmin(registry: DbAdminRegistry) -> None:
    compiled = registry.native_reconciler_keys(_CURRENT_SUMMARIES)
    if compiled:
        if compiled != frozenset({_CURRENT_SUMMARIES}):
            raise DbAdminFatalError("Compiled Data Document summary reconciliation group is unexpected")
        registry.register_native_reconcilers(_CURRENT_SUMMARIES)
    else:
        async def summaries(_session: AsyncSession) -> None:
            from .resource_summaries import reconcile
            await reconcile()
        registry.register_reconciler(DbAdminReconciler(key=_CURRENT_SUMMARIES, handler=summaries))
    if registry.native_action_keys("app.dataset.legacy_documents"):
        registry.register_native_actions("app.dataset.legacy_documents")
        return
    registry.register_action(DbAdminAction(key="app.dataset.legacy_documents", phase=DbAdminPhase.AFTER_EXPAND,
        checksum="dataset-additive-authority-v1", predicate=lambda delta: delta.table_added("datasets"),
        handler=transfer, postcondition=complete))
