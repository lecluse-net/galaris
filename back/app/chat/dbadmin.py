"""Register the compiled Chat schema transitions."""

from core.dbadmin import DbAdminFatalError, DbAdminRegistry


_GROUP = "app.chat"
_ENABLE_ACTION = "app.chat.enable_native_channel_by_default"
_GRANT_ACTION = "app.chat.migrate_internal_messenger_privilege_grants"
_UNREAD_ACTION = "app.chat.baseline_durable_unread_state"


def register_dbadmin(registry: DbAdminRegistry) -> None:
    compiled = registry.native_action_keys(_GROUP)
    if _ENABLE_ACTION not in compiled:
        raise DbAdminFatalError(f"Native Chat DbAdmin catalogue is missing {_ENABLE_ACTION}")
    registry.register_native_actions(_GROUP)
    if not {_GRANT_ACTION, _UNREAD_ACTION}.issubset(compiled):
        from ._dbadmin_legacy import register_missing_actions

        register_missing_actions(registry, compiled)
