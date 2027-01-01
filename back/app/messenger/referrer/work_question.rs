//! Direct Work questions share the durable external delivery journal with Goal.
use super::*;
use crate::app::messenger::{native_history::encode_locator, questions};
use sha2::{Digest, Sha256};

impl Route {
    pub(crate) async fn for_work(
        tx: &mut Tx<'_>,
        work: Uuid,
        agent: i32,
        user: i32,
    ) -> Result<Option<Self>, InferenceError> {
        let row = sqlx::query_as::<_, (Uuid, i32, String, String)>(
            "SELECT m.id,m.connection_id,m.user_id,m.platform
            FROM work w JOIN messenger_messages m ON m.id=w.messenger_message_id
              AND m.connection_id=w.messenger_connection_id AND m.platform=w.message_platform
            WHERE w.id=$1 AND w.agent_id=$2 AND w.requester_user_id=$3 AND m.requester_user_id=$3
              AND w.deleted_at IS NULL AND NOT w.cancel_requested AND m.platform=ANY($4::text[])",
        )
        .bind(work)
        .bind(agent)
        .bind(user)
        .bind(PROTOCOLS)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?;
        let Some((source, account, peer, platform)) = row else {
            return Ok(None);
        };
        Self::lock_source(
            tx,
            agent,
            work,
            Recipient {
                account,
                peer: &peer,
                platform: &platform,
                user,
            },
            Some(source),
        )
        .await
        .map(Some)
    }

    fn signature(&self) -> [u8; 32] {
        Sha256::digest(json!(self).to_string().as_bytes()).into()
    }

    pub(crate) async fn stage_question(
        &self,
        tx: &mut Tx<'_>,
        id: Uuid,
        title: &str,
        body: &str,
        mut data: Value,
        options: Value,
    ) -> Result<Uuid, InferenceError> {
        data["native_referrer"] = json!(self.signature());
        data["external_requester"] = json!(self.user);
        self.stage_prompt(
            tx,
            id,
            title,
            &render(body, &options),
            data,
            "question",
            options,
        )
        .await
    }
}

pub(super) fn render(body: &str, options: &Value) -> String {
    let mut text = body.to_owned();
    for o in options.as_array().into_iter().flatten() {
        text.push_str(&format!(
            "\n{}. {}",
            o["id"].as_str().unwrap_or_default(),
            o["label"].as_str().unwrap_or_default()
        ));
    }
    text
}

async fn current(tx: &mut Tx<'_>, work: Uuid, agent: i32) -> Result<Pending, InferenceError> {
    let user=sqlx::query_scalar("SELECT w.requester_user_id FROM work w
        JOIN work_attempts a ON a.work_id=w.id AND a.attempt_number=w.attempt_count
        JOIN messenger_interactions i ON to_jsonb(i.id)=a.data->'pending_question' AND i.kind='question'
          AND i.status='PENDING' AND i.metadata->'work_id'=to_jsonb(w.id)
        WHERE w.id=$1 AND w.agent_id=$2 AND w.status='EXEC' AND a.status='CLAIMED'
          AND (w.lease_token=a.lease_token OR w.data->'parked_question'=to_jsonb(i.id))
          AND i.metadata->'external_requester'=to_jsonb(w.requester_user_id) FOR SHARE OF w,a")
        .bind(work).bind(agent).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    let route = Route::for_work(tx, work, agent, user)
        .await?
        .ok_or(DENIED)?;
    Ok(Pending {
        signature: route.signature(),
        platform: route.channel().protocol.to_owned(),
        route,
        active: true,
    })
}

pub(super) async fn pending<H: Handler>(
    tx: &mut Tx<'_>,
    work: Uuid,
    agent: i32,
    generic: bool,
) -> Result<Pending, InferenceError> {
    if generic {
        current(tx, work, agent).await
    } else {
        H::lock(tx, work, agent).await
    }
}

pub(super) async fn answer(
    tx: &mut Tx<'_>,
    key: &Encryption,
    id: Uuid,
    work: Uuid,
    agent: i32,
    message: Uuid,
) -> Result<(), InferenceError> {
    let q = current(tx, work, agent).await?;
    let (options, kind): (Value, String) = sqlx::query_as(
        "SELECT options,metadata->>'answer_type' FROM messenger_interactions
        WHERE id=$1 AND kind='question' AND status='PENDING' AND metadata->'native_referrer'=$2
          AND metadata->'work_id'=to_jsonb($3::uuid) FOR UPDATE",
    )
    .bind(id)
    .bind(json!(q.signature))
    .bind(work)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?
    .ok_or(DENIED)?;
    let text = q.route.answer(tx, key, id, message).await?;
    let files=sqlx::query_as::<_,(String,Uuid)>("SELECT r.external_id,f.id FROM messenger_messages m
        JOIN messenger_rooms r ON r.id=m.messenger_room_id
        JOIN messenger_message_files l ON l.message_id=m.id
        JOIN messenger_files f ON f.id=l.file_id AND f.connection_id=m.connection_id AND f.deleted_at IS NULL
        WHERE m.id=$1 ORDER BY l.position")
        .bind(message).fetch_all(&mut **tx).await.map_err(storage)?.into_iter()
        .map(|(room,file)|format!("chat://{}/{file}",encode_locator(&room))).collect::<Vec<_>>();
    let inferred: Option<String> = sqlx::query_scalar(
        "SELECT metadata->>'question_option' FROM messenger_messages
        WHERE id=$1 AND reply_to IS NULL AND metadata->'native_goal_reply'=to_jsonb($2::uuid)",
    )
    .bind(message)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?
    .flatten();
    let option = inferred
        .filter(|id| {
            options
                .as_array()
                .is_some_and(|items| items.iter().any(|o| o["id"] == id.as_str()))
        })
        .or_else(|| questions::option_id(&options, &text));
    if (kind == "choice" && option.is_none())
        || (kind == "attachment" && files.is_empty())
        || (kind == "text" && text.trim().is_empty())
    {
        sqlx::query("UPDATE messenger_interactions SET metadata=metadata-($2::text||'_answer')-($2::text||'_retry_at') WHERE id=$1")
            .bind(id).bind(q.platform).execute(&mut **tx).await.map_err(storage)?;
        return Ok(());
    }
    let response =
        json!({"text":questions::model_text(&text),"option_id":option,"attachments":files});
    if !crate::app::messenger::clarification::resolve(tx, id, message)
        .await
        .map_err(storage)?
    {
        return Err(DENIED);
    }
    sqlx::query("UPDATE messenger_interactions SET resolution=resolution||jsonb_build_object('answer',$2::jsonb) WHERE id=$1")
        .bind(id).bind(&response).execute(&mut **tx).await.map_err(storage)?;
    if !questions::ANSWER
        .emit((tx, id, agent, q.route.user, &response))
        .await
        .map_err(|_| InferenceError::Storage)?
        .map_err(storage)?
    {
        return Err(DENIED);
    }
    Ok(())
}

#[cfg(test)]
#[path = "../tests/referrer/work_question.rs"]
mod tests;
