//! Import one passive provider page. Unlike live ingress, this must not move a
//! listener cursor, dispatch work, or demote an existing unread observation.
#[cfg(room_polling)]
use super::{
    super::{external_ingress::Scope, remote::Account},
    Tx,
};
use crate::core::http::AppState;
#[cfg(room_polling)]
use crate::bridge::room_polling::history;
#[cfg(room_polling)]
use crate::app::messenger::external_ingress::push::attachments;
#[cfg(room_polling)]
use std::collections::HashMap;
#[cfg(room_polling)]
use std::sync::{Arc, LazyLock, Mutex, Weak};
use uuid::Uuid;

pub(crate) struct Page {
    pub messages: Vec<Uuid>,
    pub has_more: bool,
    pub next_cursor: Option<String>,
}

#[cfg(room_polling)]
fn room_lock(room: Uuid) -> Arc<tokio::sync::Mutex<()>> {
    type Lock = tokio::sync::Mutex<()>;
    static LOCKS: LazyLock<Mutex<HashMap<Uuid, Weak<Lock>>>> = LazyLock::new(Default::default);
    let mut locks = LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(&room).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(Lock::new(()));
    locks.insert(room, Arc::downgrade(&lock));
    lock
}

#[cfg(not(room_polling))]
pub(crate) async fn synchronize(_: &AppState, _: Uuid, _: i32, _: i64, _: Option<&str>) -> Option<Page> {
    None
}

#[cfg(room_polling)]
pub(crate) async fn synchronize(
    state: &AppState,
    room: Uuid,
    connection: i32,
    limit: i64,
    cursor: Option<&str>,
) -> Option<Page> {
    let _guard = room_lock(room).lock_owned().await;
    let (token, service_id, agent_id): (String, i32, i32) = sqlx::query_as(
        "SELECT r.external_id,c.service_id,c.agent_id FROM public.messenger_rooms r
         JOIN public.connections c ON c.id=r.connection_id AND c.active
         WHERE r.id=$1 AND c.id=$2 AND r.deleted_at IS NULL AND r.conversation_type='text'",
    )
    .bind(room)
    .bind(connection)
    .fetch_optional(&state.pool)
    .await
    .ok()??;
    let scope = Scope {
        connection_id: connection,
        service_id,
        agent_id,
        protocol: env!("ROOM_PROTOCOL"),
    };
    let account = Account::load(state, scope).await?;
    let login = account.value("login")?;
    let (rows, next_cursor) = history::fetch(&account, &token, limit, cursor).await?;
    let mut tx = state.pool.begin().await.ok()?;
    if !account.current(&mut tx).await {
        return None;
    }
    sqlx::query(
        "SELECT id FROM public.messenger_rooms WHERE id=$1 AND connection_id=$2 AND external_id=$3
         AND deleted_at IS NULL AND conversation_type='text' FOR NO KEY UPDATE",
    )
    .bind(room)
    .bind(connection)
    .bind(&token)
    .fetch_one(&mut *tx)
    .await
    .ok()?;
    let messages = if rows.is_empty() {
        vec![]
    } else {
        persist(&mut tx, scope, room, &token, &login, &rows)
            .await
            .map_err(|_| tracing::warn!("Provider history journal update failed"))
            .ok()?
    };
    tx.commit().await.ok()?;
    Some(Page {
        messages,
        has_more: next_cursor.is_some(),
        next_cursor,
    })
}

#[cfg(room_polling)]
async fn persist(
    tx: &mut Tx<'_>,
    scope: Scope,
    room: Uuid,
    token: &str,
    login: &str,
    rows: &[history::Message],
) -> Result<Vec<Uuid>, sqlx::Error> {
    let page = sqlx::types::Json(rows);
    let inserted = sqlx::query_as::<_, (Uuid, String)>(
        "WITH observed AS (
             SELECT item->>'sender' AS sender, item->>'label' AS label, n
             FROM jsonb_array_elements($1::jsonb) WITH ORDINALITY AS events(item,n)
             UNION ALL SELECT $2::text,'',0
         )
         INSERT INTO public.messenger_users(id,service_id,external_id,display_name)
         SELECT gen_random_uuid(),$3,sender,left(label,500) FROM (
             SELECT DISTINCT ON(sender) sender,label FROM observed WHERE btrim(sender)<>''
             ORDER BY sender,n DESC
         ) people ORDER BY sender
         ON CONFLICT(service_id,external_id) DO NOTHING RETURNING id,external_id",
    )
    .bind(&page)
    .bind(login)
    .bind(scope.service_id)
    .fetch_all(&mut **tx)
    .await?;
    super::identities::bind_imported_accounts(tx, &inserted).await?;
    // A historical sender is not proof of present access. Never restore a
    // removed Chat grant from a delayed observation of an old participant.
    sqlx::query("INSERT INTO public.messenger_room_users(room_id,user_id,role)
          SELECT $1,id,'member' FROM public.messenger_users
          WHERE service_id=$2 AND deleted_at IS NULL AND galaris_user_id IS NULL
            AND ((agent_id IS NULL AND NOT is_ai) OR id=ANY($5::uuid[])) AND
            (external_id=$3 OR external_id IN (SELECT item->>'sender' FROM jsonb_array_elements($4::jsonb) item))
          ON CONFLICT(room_id,user_id) DO NOTHING")
        .bind(room).bind(scope.service_id).bind(login).bind(&page)
        .bind(inserted.iter().map(|(id, _)| *id).collect::<Vec<_>>())
        .execute(&mut **tx).await?;
    let ids: Vec<Uuid> = sqlx::query_scalar(history::MESSAGES)
        .bind(page)
        .bind(login)
        .bind(scope.connection_id)
        .bind(scope.service_id)
        .bind(room)
        .bind(token)
        .fetch_all(&mut **tx)
        .await?;
    if ids.len() != rows.len() {
        return Err(sqlx::Error::RowNotFound);
    }
    let files: Vec<_> = ids.iter().zip(rows)
        .filter(|(_, row)| !row.files.is_empty())
        .map(|(&id, row)| (id, row.files.iter().map(received_file).collect::<Vec<_>>()))
        .collect();
    let pages: Vec<_> = files.iter().map(|(id, files)| (*id, files.as_slice())).collect();
    attachments(tx, scope.connection_id, token, &pages).await?;
    Ok(ids)
}

#[cfg(test)]
#[path = "../tests/native_history/talk/mod.rs"]
pub(in crate::app::messenger) mod tests;

#[cfg(room_polling)]
pub(crate) fn received_file(file: &history::File) -> galaris_app_messenger::attachment::ReceivedFile {
    galaris_app_messenger::attachment::ReceivedFile {
        id: file.id.clone(),
        name: file.name.clone(),
        mime: file.mime.clone(),
        url: file.url.clone(),
        size: file.size,
        kind: file.kind,
    }
}
