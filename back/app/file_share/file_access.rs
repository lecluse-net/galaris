//! Transactional read projections. Source-specific write and service checks stay live.
use crate::core::dbadmin::{
    model::{Object, Trigger, TriggerTiming},
    module_actions::ModuleReconciler,
};

const fn watch(table: &'static str, events: &'static str) -> Object {
    Object::trigger("refresh_file_access", Trigger::new(
        table, TriggerTiming::After, events,
        "FOR EACH ROW EXECUTE FUNCTION file_access_changed()",
    ))
}

pub(super) const OBJECTS: &[&Object] = &[
    &Object::view("file_context_access", "SELECT file_id,user_id,NULL::integer AS agent_id,in_document,in_chat,in_process FROM file_user_access
        UNION ALL SELECT file_id,NULL::integer,agent_id,in_document,in_chat,in_process FROM file_agent_access"),
    &Object::view("task_file_bindings", include_str!("file_access/tasks.sql")),
    &Object::function("refresh_file_access", "uuid[]", include_str!("file_access/refresh.sql")),
    &Object::function("file_access_changed", "", include_str!("file_access/changed.sql")),
    &watch("files", "INSERT OR UPDATE OF deleted_at, purged_at, backend, sha256"),
    &watch("file_aliases", "INSERT OR DELETE OR UPDATE OF uri, file_id"),
    &watch("file_owners", "INSERT OR DELETE OR UPDATE"),
    &watch("project_task_attachments", "INSERT OR DELETE OR UPDATE OF deleted_at, task_id, comment_id, resource_uri"),
    &watch("project_task_comments", "UPDATE OF deleted_at"),
    &watch("project_tasks", "UPDATE OF deleted_at, parent_id, project_id, share_id"),
    &watch("projects", "UPDATE OF deleted_at, share_id"),
    // A public share can add or revoke many readers of the same files at once.
    &Object::trigger("refresh_file_access", Trigger::new(
        "share_effective_access", TriggerTiming::After, "INSERT",
        "REFERENCING NEW TABLE AS changed_readers FOR EACH STATEMENT EXECUTE FUNCTION file_access_changed()",
    )),
    &Object::trigger("refresh_file_access_delete", Trigger::new(
        "share_effective_access", TriggerTiming::After, "DELETE",
        "REFERENCING OLD TABLE AS changed_readers FOR EACH STATEMENT EXECUTE FUNCTION file_access_changed()",
    )),
    &Object::trigger("refresh_file_access_move", Trigger::new(
        "share_effective_access", TriggerTiming::After, "UPDATE OF share_id, user_id, agent_id",
        "FOR EACH ROW EXECUTE FUNCTION file_access_changed()",
    )),
    &watch("document_attachments", "INSERT OR DELETE OR UPDATE OF active, document_id"),
    &watch("dataset_attachments", "INSERT OR DELETE OR UPDATE OF file_id, dataset_id, deleted_at, uri, sha256"),
    &watch("documents", "UPDATE OF deleted_at, share_id, metadata, document_format"),
    &watch("process_run_files", "INSERT OR DELETE OR UPDATE OF run_id, file_id, deleted_at, uri"),
    &watch("process_runs", "UPDATE OF deleted_at, engine_code, process_id"),
    &watch("process_definitions", "UPDATE OF deleted_at, share_id, code"),
    &watch("messenger_message_files", "INSERT OR DELETE OR UPDATE"),
    &watch("messenger_files", "UPDATE OF deleted_at, connection_id"),
    &watch("messenger_messages", "UPDATE OF deleted_at, metadata, service_id, platform, connection_id, messenger_room_id"),
    &watch("messenger_room_users", "INSERT OR DELETE OR UPDATE OF user_id, room_id"),
    &watch("messenger_users", "UPDATE OF deleted_at, galaris_user_id, agent_id, is_ai, service_id, external_id"),
    &watch("messenger_rooms", "UPDATE OF deleted_at, connection_id, conversation_type, external_id"),
    &watch("connections", "UPDATE OF active, service_id, agent_id"),
    &watch("services", "UPDATE OF code, messenger_config"),
    &watch("users", "UPDATE OF is_active"),
    &watch("agents", "UPDATE OF deleted_at"),
];

/// Check the exact principal while holding the file lock until the destination
/// alias commits. A project permission alone cannot authorize another domain.
pub(crate) async fn can_reshare(
    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    file: uuid::Uuid,
    user: Option<i32>,
    role: Option<i32>,
    agent: Option<i32>,
) -> Result<bool, crate::core::http::ApiError> {
    use crate::core::authorize::lock_any;
    if sqlx::query_scalar::<_, uuid::Uuid>(
        "SELECT id FROM files WHERE id=$1 AND backend='disk' AND deleted_at IS NULL
         AND purged_at IS NULL FOR NO KEY UPDATE",
    ).bind(file).fetch_optional(&mut **db).await?.is_none() {
        return Ok(false);
    }
    if let (None, Some(agent)) = (user, agent) {
        return Ok(super::managed_metadata(db, agent, &[file]).await?.contains_key(&file));
    }
    let Some(user) = user else { return Ok(false) };
    let grant = sqlx::query_as::<_, (bool, bool, bool)>(
        "SELECT via_task,via_document,via_chat FROM file_user_access WHERE file_id=$1 AND user_id=$2",
    ).bind(file).bind(user).fetch_optional(&mut **db).await?;
    let Some((task, document, chat)) = grant else { return Ok(false) };
    Ok(task && lock_any(db, user, role, &["PROJECT_ACCESS", "PROJECT_EDIT"]).await?
        || document && lock_any(db, user, role, &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"]).await?
        || chat && lock_any(db, user, role, &["CHAT_ACCESS"]).await?)
}

pub(super) static REBUILD: ModuleReconciler = ModuleReconciler {
    key: "app.file_share.file_access",
    depends_on: &["app.share.effective_access"],
    required: true,
    apply: |db| Box::pin(async move {
        let mut cursor: Option<uuid::Uuid> = None;
        loop {
            let ids = sqlx::query_scalar::<_, uuid::Uuid>(
                "SELECT id FROM public.files WHERE $1::uuid IS NULL OR id > $1 ORDER BY id LIMIT 500",
            ).bind(cursor).fetch_all(&mut *db).await?;
            let Some(last) = ids.last() else { break };
            cursor = Some(*last);
            sqlx::query("SELECT public.refresh_file_access($1)").bind(&ids).execute(&mut *db).await?;
        }
        Ok(())
    }),
};
