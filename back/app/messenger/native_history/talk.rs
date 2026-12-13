//! Import one passive provider page. Unlike live ingress, this must not move a
//! listener cursor, dispatch work, or demote an existing unread observation.
use super::{
    super::{external_ingress::Scope, remote::Account},
    Tx,
};
use crate::{bridge::nextcloud::history, core::http::AppState};
use sqlx::Acquire;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use uuid::Uuid;

pub(crate) struct Page {
    pub messages: Vec<Uuid>,
    pub has_more: bool,
    pub next_cursor: Option<String>,
}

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
        protocol: "nextcloud_talk",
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
            .map_err(|_| tracing::warn!("Talk history journal update failed"))
            .ok()?
    };
    tx.commit().await.ok()?;
    Some(Page {
        messages,
        has_more: next_cursor.is_some(),
        next_cursor,
    })
}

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
    super::identities::bind_new_talk_accounts(tx, &inserted).await?;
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
    let ids: Vec<Uuid> = sqlx::query_scalar(include_str!("talk/messages.sql"))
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
    for (row, &id) in rows.iter().zip(&ids) {
        for (position, file) in row.files.iter().enumerate() {
            attachment(tx, scope.connection_id, token, id, position as i32, file).await?;
        }
    }
    Ok(ids)
}

pub(in crate::app::messenger) async fn attachment(
    tx: &mut Tx<'_>,
    connection: i32,
    token: &str,
    id: Uuid,
    position: i32,
    file: &history::File,
) -> Result<(), sqlx::Error> {
    let stored: Uuid = sqlx::query_scalar(include_str!("talk/file.sql"))
        .bind(connection)
        .bind(id)
        .bind(position)
        .bind(&file.id)
        .bind(&file.name)
        .bind(&file.mime)
        .bind(file.size)
        .bind(file.kind)
        .bind(&file.url)
        .fetch_one(&mut **tx)
        .await?;
    let mut projection = tx.begin().await?;
    if crate::app::file_share::observe_received_resource(
        &mut projection,
        connection,
        token,
        stored,
        &file.name,
        &file.mime,
    )
    .await
    .is_ok()
    {
        projection.commit().await?;
    } else {
        projection.rollback().await?;
        tracing::warn!("Talk attachment catalogue observation failed");
    }
    Ok(())
}

#[cfg(test)]
pub(in crate::app::messenger) mod tests;
