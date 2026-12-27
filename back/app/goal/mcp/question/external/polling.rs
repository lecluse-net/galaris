//! Poll only explicit replies to outstanding Talk prompts. Cursor changes and
//! the canonical inbox observation are committed together.
use super::*;
use crate::app::messenger::external_ingress::{ObservedText, RoomKind, push};

pub(super) async fn poll(state: &AppState) -> Result<bool, InferenceError> {
    let key = state.encryption.as_deref().ok_or(DENIED)?;
    let mut tx = state.pool.begin().await.map_err(storage)?;
    let candidate = sqlx::query_as::<_, (Uuid, Uuid, i32, String, Value)>(concat!(
        "SELECT i.id,w.id,i.agent_id,coalesce(i.metadata->>'talk_cursor',p.remote_message_id),
                i.metadata->'native_referrer' ",
        include_str!("talk.sql"),
        " AND (i.metadata->>'talk_poll_at' IS NULL OR (i.metadata->>'talk_poll_at')::timestamptz<=clock_timestamp())
         ORDER BY i.metadata->>'talk_poll_at' NULLS FIRST,i.id LIMIT 1 FOR NO KEY UPDATE OF i SKIP LOCKED",
    ))
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage)?;
    let Some((id, work, agent, after, signature)) = candidate else {
        return Ok(false);
    };
    if super::super::super::super::windows::paused(&mut tx)
        .await
        .map_err(storage)?
    {
        return Ok(false);
    }
    let lease:Value=sqlx::query_scalar("UPDATE messenger_interactions SET metadata=metadata||
        jsonb_build_object('talk_poll_at',clock_timestamp()+interval '90 seconds') WHERE id=$1 RETURNING metadata->'talk_poll_at'")
        .bind(id).fetch_one(&mut *tx).await.map_err(storage)?;
    tx.commit().await.map_err(storage)?;
    let mut tx = state.pool.begin().await.map_err(storage)?;
    let q = Question::lock(&mut tx, work, agent, false, 2).await?;
    if q.scope.platform != "nextcloud_talk" || json!(q.signature()) != signature {
        return Err(DENIED);
    }
    let Destination::External(route) = &q.recipient else {
        return Err(DENIED);
    };
    let scope = route.channel();
    let proof = route.binding(&mut tx, key).await?;
    tx.commit().await.map_err(storage)?;
    let (cursor, replies) = talk::replies(
        state,
        scope,
        route.source,
        proof,
        after.parse().map_err(|_| DENIED)?,
    )
    .await
    .map_err(|_| DENIED)?;
    let mut tx = state.pool.begin().await.map_err(storage)?;
    let current = Question::lock(&mut tx, work, agent, false, 2).await?;
    if current.signature() != q.signature() || route.binding(&mut tx, key).await? != proof {
        return Err(DENIED);
    }
    // Talk can return a reply before its reminder receipt is linked locally.
    // Revisit that page until the delivery settles. Earlier prompts remain answerable.
    let held=sqlx::query("UPDATE messenger_interactions SET metadata=metadata||
        jsonb_build_object('talk_poll_at',clock_timestamp()+interval '5 seconds')||
        CASE WHEN metadata ? 'nextcloud_talk_delivery' THEN '{}'::jsonb
             ELSE jsonb_build_object('talk_cursor',$3::text) END
        WHERE id=$1 AND status='PENDING' AND metadata->'talk_poll_at'=$2 AND metadata->'native_referrer'=$4
          AND NOT metadata ? 'nextcloud_talk_answer' AND (expires_at IS NULL OR expires_at>clock_timestamp())")
        .bind(id).bind(lease).bind(cursor.to_string()).bind(signature).execute(&mut *tx).await.map_err(storage)?;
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
