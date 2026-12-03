"""Convergence of source labels persisted in Memory's catalogue projections."""

from sqlalchemy.ext.asyncio import AsyncSession

from core.dbadmin import DbAdminFatalError, DbAdminReconciler, DbAdminRegistry

from .catalogue import reconcile_catalogue_root_titles


_KEY = "app.file_share.catalogue_root_titles"
_GROUP = "app.file_share"


async def _reconcile_root_titles(_session: AsyncSession) -> None:
    await reconcile_catalogue_root_titles()


def register_dbadmin(registry: DbAdminRegistry) -> None:
    keys = registry.native_reconciler_keys(_GROUP)
    if keys:
        if keys != frozenset({_KEY}):
            raise DbAdminFatalError("Compiled File Share catalogue root reconciliation has an unexpected group")
        registry.register_native_reconcilers(_GROUP)
        return
    # Older development binaries do not announce the compiled owner. An
    # error from a registered native owner never falls back to this handler.
    registry.register_reconciler(DbAdminReconciler(
        key=_KEY, handler=_reconcile_root_titles,
        depends_on=("app.services.mandatory.services", "app.memory.catalogue_editability"),
    ))
