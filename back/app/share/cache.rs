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

pub(super) const OBJECTS: &[&Object] = &[
    &Object::view("share_sources", include_str!("sources.sql")),
    &Object::function("refresh_share_access", "uuid[]", include_str!("refresh.sql")),
    &Object::function("share_access_changed", "", include_str!("changed.sql")),
    &watch("share_configs", "UPDATE OF global_access, group_access, deleted_at"),
    &watch("share_grants", "INSERT OR UPDATE OR DELETE"),
    &watch("projects", "INSERT OR DELETE OR UPDATE OF share_id, owner_user_id, deleted_at"),
    &watch("project_tasks", "INSERT OR DELETE OR UPDATE OF share_id, project_id, owner_user_id, owner_agent_id, deleted_at"),
    &watch("documents", "INSERT OR DELETE OR UPDATE OF share_id, owner_user_id, owner_agent_id, deleted_at"),
    &watch("document_tags", "INSERT OR DELETE OR UPDATE OF share_id, user_id, deleted_at"),
    &watch("datasets", "INSERT OR DELETE OR UPDATE OF share_id, owner_user_id, owner_agent_id, deleted_at"),
    &watch("process_definitions", "INSERT OR DELETE OR UPDATE OF share_id, owner_user_id, agent_id, deleted_at"),
    &watch("agent_groups", "UPDATE OF deleted_at"),
    &watch("agent_teams", "INSERT OR DELETE OR UPDATE"),
    &watch("team_users", "INSERT OR DELETE OR UPDATE"),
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
