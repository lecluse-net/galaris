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

/// Project has checked the task. Confirm this exact file is still bound to
/// it and that the caller has task-derived access throughout the read.
pub(crate) async fn lock_task_access(
    db: &mut sqlx::PgConnection,
    task: i32,
    file: uuid::Uuid,
    user: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.task_file_bindings b
         JOIN public.file_user_access a USING(file_id)
         WHERE b.task_id=$1 AND b.file_id=$2 AND a.user_id=$3 AND a.via_task FOR SHARE OF a)",
    )
    .bind(task)
    .bind(file)
    .bind(user)
    .fetch_one(db)
    .await
}

/// A previous gain/change event carries no grant. Delivery must consult
/// the recipient's current projection, including private agent ownership.
pub(crate) async fn has_event_access(
    db: &mut sqlx::PgConnection,
    file: uuid::Uuid,
    user: Option<i32>,
    agent: Option<i32>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.file_user_access WHERE file_id=$1 AND user_id=$2
           AND (via_task OR via_document OR via_chat))
         OR EXISTS(SELECT FROM public.file_agent_access WHERE file_id=$1 AND agent_id=$3
           AND (via_task OR via_document OR via_chat OR EXISTS (
             SELECT FROM public.file_owners WHERE file_id=$1 AND agent_id=$3)))",
    )
    .bind(file)
    .bind(user)
    .bind(agent)
    .fetch_one(db)
    .await
}

/// Check the exact principal while holding the file lock until the destination
/// alias commits. A project permission alone cannot authorize another domain.
pub(crate) async fn can_reshare(
    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    file: uuid::Uuid,
    user: Option<i32>,
    role: Option<i32>,
    agent: Option<i32>,
) -> Result<bool, crate::core::http::ApiError> {
    can_reshare_all(db, &[file], user, role, agent).await
}

/// Take locks in identity order before reading access projections. Waiting on
/// a concurrent file mutation must precede the snapshot used to authorize it.
pub(crate) async fn can_reshare_all(
    db: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    files: &[uuid::Uuid],
    user: Option<i32>,
    role: Option<i32>,
    agent: Option<i32>,
) -> Result<bool, crate::core::http::ApiError> {
    use crate::core::authorize::lock_granted_codes_in;
    if files.is_empty() {
        return Ok(true);
    }
    let mut ids = files.to_vec();
    ids.sort_unstable();
    ids.dedup();
    use crate::core::storage::{FileLock, lock_files};
    if !lock_files(db, &ids, FileLock::NoKeyUpdate).await? {
        return Ok(false);
    }
    if let (None, Some(agent)) = (user, agent) {
        return Ok(super::managed_metadata(db, agent, &ids).await?.len() == ids.len());
    }
    let Some(user) = user else { return Ok(false) };
    const TASK: &[&str] = &["PROJECT_ACCESS", "PROJECT_EDIT"];
    const DOCUMENT: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];
    const CHAT: &[&str] = &["CHAT_ACCESS"];
    let codes = [TASK, DOCUMENT, CHAT].concat();
    let grants = lock_granted_codes_in(db, user, role, &codes).await?;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.file_user_access WHERE file_id=ANY($1) AND user_id=$2
         AND (via_task AND $3 OR via_document AND $4 OR via_chat AND $5)",
    )
    .bind(&ids)
    .bind(user)
    .bind(super::access::any(&grants, TASK))
    .bind(super::access::any(&grants, DOCUMENT))
    .bind(super::access::any(&grants, CHAT))
    .fetch_one(&mut **db)
    .await?;
    Ok(count == ids.len() as i64)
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
