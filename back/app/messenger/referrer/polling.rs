//! Poll only explicit replies to outstanding prompts. Cursor changes and
//! the canonical inbox observation are committed together.
use super::*;
use crate::app::messenger::external_ingress::{ObservedText, RoomKind, push};

pub(super) async fn poll<H: Handler>(state: &AppState) -> Result<bool, InferenceError> {
    let adapter = external_reply::POLLING;
    let key = state.encryption.as_deref().ok_or(DENIED)?;
    let mut tx = state.pool.begin().await.map_err(storage)?;
    let candidate = sqlx::query_as::<_, (Uuid, Uuid, i32, String, Value,bool)>(concat!(
        "SELECT i.id,w.id,i.agent_id,coalesce(i.metadata->>($3::text),p.remote_message_id),
                i.metadata->'native_referrer',i.kind='question' ",
        include_str!("polling.sql"),
        " AND (i.metadata->>($2::text) IS NULL OR (i.metadata->>($2::text))::timestamptz<=clock_timestamp())
         ORDER BY i.metadata->>($2::text) NULLS FIRST,i.id LIMIT 1 FOR NO KEY UPDATE OF i SKIP LOCKED",
    ))
    .bind(adapter.protocol).bind(adapter.deadline).bind(adapter.cursor)
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage)?;
    let Some((id, work, agent, after, signature,generic)) = candidate else {
        return Ok(false);
    };
    if !generic && H::paused(&mut tx)
        .await
        .map_err(storage)?
    {
        return Ok(false);
    }
    let lease:Value=sqlx::query_scalar("UPDATE messenger_interactions SET metadata=metadata||
        jsonb_build_object(($2::text),clock_timestamp()+interval '90 seconds') WHERE id=$1 RETURNING metadata->($2::text)")
        .bind(id).bind(adapter.deadline).fetch_one(&mut *tx).await.map_err(storage)?;
    tx.commit().await.map_err(storage)?;
    let mut tx = state.pool.begin().await.map_err(storage)?;
    let q = work_question::pending::<H>(&mut tx,work,agent,generic).await?;
    if q.platform != adapter.protocol || json!(q.signature) != signature {
        return Err(DENIED);
    }
    let route = &q.route;
    let scope = route.channel();
    let proof = route.binding(&mut tx, key).await?;
    tx.commit().await.map_err(storage)?;
    let (cursor, replies) = external_reply::poll_replies(
        state,
        scope,
        route.source,
        proof,
        after.parse().map_err(|_| DENIED)?,
    )
    .await
    .map_err(|_| DENIED)?;
    let mut tx = state.pool.begin().await.map_err(storage)?;
    let current = work_question::pending::<H>(&mut tx,work,agent,generic).await?;
    if current.signature != q.signature || route.binding(&mut tx, key).await? != proof {
        return Err(DENIED);
    }
    // A provider can return a reply before its reminder receipt is linked locally.
    // Revisit that page until the delivery settles. Earlier prompts remain answerable.
    let held=sqlx::query("UPDATE messenger_interactions SET metadata=metadata||
        jsonb_build_object(($5::text),clock_timestamp()+interval '5 seconds')||
        CASE WHEN metadata ? ($7::text||'_delivery') THEN '{}'::jsonb
             ELSE jsonb_build_object(($6::text),$3::text) END
        WHERE id=$1 AND status='PENDING' AND metadata->($5::text)=$2 AND metadata->'native_referrer'=$4
          AND NOT metadata ? ($7::text||'_answer') AND (expires_at IS NULL OR expires_at>clock_timestamp())")
        .bind(id).bind(lease).bind(cursor.to_string()).bind(signature)
        .bind(adapter.deadline).bind(adapter.cursor).bind(adapter.protocol).execute(&mut *tx).await.map_err(storage)?;
    if held.rows_affected() != 1 {
        return Err(DENIED);
    }
    if replies.is_empty() {
        tx.commit().await.map_err(storage)?;
        return Ok(true);
    }
    let anchor = resolve_referrer(&mut tx, scope, route.source)
        .await
        .map_err(|_| DENIED)?;
    let parents: Vec<_> = replies.iter().map(|item| item.parent.as_str()).collect();
    let prompts = sqlx::query_scalar::<_, String>(
        "SELECT DISTINCT remote_message_id FROM messenger_messages
         WHERE connection_id=$1 AND messenger_room_id=$2 AND direction='outbound' AND status='sent'
           AND remote_message_id=ANY($3) AND metadata->'native_goal_question'=to_jsonb($4::uuid)
           AND deleted_at IS NULL",
    )
    .bind(scope.connection_id)
    .bind(route.room)
    .bind(parents)
    .bind(id)
    .fetch_all(&mut *tx)
    .await
    .map_err(storage)?
    .into_iter()
    .collect::<std::collections::BTreeSet<_>>();
    for item in replies {
        if !prompts.contains(&item.parent) {
            continue;
        }
        let message = push::record(
            &mut tx,
            scope,
            ObservedText {
                remote_id: &item.remote,
                room_id: anchor.room_id(),
                room_kind: RoomKind::Direct,
                room_label: "",
                sender_id: anchor.sender_id(),
                sender_label: &item.label,
                sender_profile: &Value::Null,
                recipient_id: anchor.bot_id(),
                recipient_label: "",
                text: &item.text,
                reply_to: Some(&item.parent),
                observed_at: item.observed,
            },
            None,
        )
        .await
        .map_err(|_| DENIED)?;
        // A passive history import may have reached the same provider ID first.
        let matched = sqlx::query(
            "UPDATE messenger_messages SET reply_to=$2 WHERE id=$1 AND text=$3
            AND status='received' AND (reply_to IS NULL OR reply_to=$2) AND requester_user_id=$4",
        )
        .bind(message)
        .bind(&item.parent)
        .bind(&item.text)
        .bind(route.user)
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
        if matched.rows_affected() != 1 {
            continue;
        }
        let input = input::lock_input(&mut tx, scope, message)
            .await
            .map_err(|_| DENIED)?;
        capture(&mut tx, scope, &input).await.map_err(storage)?;
    }
    tx.commit().await.map_err(storage)?;
    Ok(true)
}
