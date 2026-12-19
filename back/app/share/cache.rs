//! Effective access is maintained by PostgreSQL in the transaction changing the policy.
use crate::core::dbadmin::{
    model::{Object, Trigger, TriggerTiming},
    module_actions::ModuleReconciler,
};

const fn watch(table: &'static str, events: &'static str) -> Object {
    Object::trigger("refresh_share_access", Trigger::new(
        table, TriggerTiming::After, events,
        "FOR EACH ROW EXECUTE FUNCTION share_access_changed()",
    ))
}

const fn membership_insert(table: &'static str) -> Object {
    Object::trigger("refresh_share_access", Trigger::new(
        table, TriggerTiming::After, "INSERT",
        "REFERENCING NEW TABLE AS new_members FOR EACH STATEMENT EXECUTE FUNCTION share_access_changed()",
    ))
}

const fn membership_delete(table: &'static str) -> Object {
    Object::trigger("refresh_share_access_delete", Trigger::new(
        table, TriggerTiming::After, "DELETE",
        "REFERENCING OLD TABLE AS old_members FOR EACH STATEMENT EXECUTE FUNCTION share_access_changed()",
    ))
}

const fn membership_update(table: &'static str) -> Object {
    Object::trigger("refresh_share_access_update", Trigger::new(
        table, TriggerTiming::After, "UPDATE",
        "REFERENCING OLD TABLE AS old_members NEW TABLE AS new_members FOR EACH STATEMENT EXECUTE FUNCTION share_access_changed()",
    ))
}

pub(super) const OBJECTS: &[&Object] = &[
    // Keep membership live and lockable. Activity and delegation belong to the caller.
    &Object::view("agent_team_peers", "
        SELECT mine.agent_id, team.id AS team_id, peer.agent_id AS peer_id
        FROM agent_teams mine
        JOIN agent_groups team ON team.id=mine.team_id AND team.deleted_at IS NULL
        JOIN agent_teams peer ON peer.team_id=team.id
    "),
    &Object::view("share_sources", include_str!("sources.sql")),
    &Object::function("refresh_share_access", "uuid[]", include_str!("refresh.sql")),
    &Object::function("share_access_changed", "", include_str!("changed.sql")),
    &watch("share_configs", "UPDATE OF global_access, group_access, deleted_at"),
    &Object::function("share_grants_changed", "", include_str!("grants_changed.sql")),
    &Object::trigger("refresh_share_access", Trigger::new(
        "share_grants", TriggerTiming::After, "INSERT",
        "REFERENCING NEW TABLE AS current_grants FOR EACH STATEMENT EXECUTE FUNCTION share_grants_changed()",
    )),
    &Object::trigger("refresh_share_access_update", Trigger::new(
        "share_grants", TriggerTiming::After, "UPDATE",
        "REFERENCING OLD TABLE AS previous_grants NEW TABLE AS current_grants FOR EACH STATEMENT EXECUTE FUNCTION share_grants_changed()",
    )),
    &Object::trigger("refresh_share_access_delete", Trigger::new(
        "share_grants", TriggerTiming::After, "DELETE",
        "REFERENCING OLD TABLE AS previous_grants FOR EACH STATEMENT EXECUTE FUNCTION share_grants_changed()",
    )),
    &watch("connection_resource_shares", "INSERT OR DELETE OR UPDATE OF share_id, connection_id"),
    &watch("projects", "INSERT OR DELETE OR UPDATE OF share_id, owner_user_id, deleted_at"),
    &watch("project_tasks", "INSERT OR DELETE OR UPDATE OF share_id, project_id, owner_user_id, owner_agent_id, deleted_at"),
    &watch("documents", "INSERT OR DELETE OR UPDATE OF share_id, owner_user_id, owner_agent_id, deleted_at"),
    &watch("document_tags", "INSERT OR DELETE OR UPDATE OF share_id, user_id, deleted_at"),
    &watch("datasets", "INSERT OR DELETE OR UPDATE OF share_id, owner_user_id, owner_agent_id, deleted_at"),
    &watch("process_definitions", "INSERT OR DELETE OR UPDATE OF share_id, owner_user_id, agent_id, deleted_at"),
    &watch("agent_groups", "UPDATE OF deleted_at"),
    &membership_insert("agent_teams"),
    &membership_delete("agent_teams"),
    &membership_update("agent_teams"),
    &membership_insert("team_users"),
    &membership_delete("team_users"),
    &membership_update("team_users"),
    &watch("agents", "INSERT OR UPDATE OF deleted_at"),
    &watch("users", "INSERT OR UPDATE OF is_active"),
];

pub(super) static REBUILD: ModuleReconciler = ModuleReconciler {
    key: "app.share.effective_access",
    depends_on: &[],
    required: true,
    apply: |db| Box::pin(async move {
        sqlx::query("SELECT public.refresh_share_access(ARRAY(SELECT id FROM public.share_configs))")
            .execute(db).await?;
        Ok(())
    }),
};
