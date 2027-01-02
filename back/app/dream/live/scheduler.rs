use super::*;
use crate::app::inference::model_admission::AdmissionError;
use chrono::{DateTime, Utc};

type Advance = (bool, Option<DateTime<Utc>>);

pub(crate) async fn tick(
    pool: &PgPool,
    store: &InferenceStore,
    key: Option<&Encryption>,
) -> Result<Advance, StoreError> {
    let mut tx = pool.begin().await?;
    let projected = project(&mut tx, store, key).await?;
    // A settled result must survive a later reservation failure. An empty
    // projection has no effects to publish and needs no second transaction.
    if projected {
        tx.commit().await?;
        tx = pool.begin().await?;
    }
    let (reserved, deadline) = reserve(&mut tx, store, key).await?;
    tx.commit().await?;
    Ok((projected || reserved, deadline))
}

fn admission(error: InferenceError) -> StoreError {
    StoreError::Admission(AdmissionError::Inference(error))
}

async fn reserve(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    key: Option<&Encryption>,
) -> Result<Advance, StoreError> {
    // The durable inference owns the receipt until projection. Its own
    // worker lease handles loss and recovery. A timestamp here would end
    // an otherwise valid call and let a second one overtake it in the room.
    // Page through refusals so an unavailable profile cannot starve later rooms.
    type Candidate = (
        Uuid,
        Uuid,
        Option<Uuid>,
        i32,
        i32,
        i32,
        Option<DateTime<Utc>>,
        DateTime<Utc>,
    );
    const PAGE: i64 = 8;
    let mut retry = None;
    let mut cursor: Option<(DateTime<Utc>, Uuid)> = None;
    loop {
        let candidates = sqlx::query_as::<_, Candidate>(
        concat!("SELECT m.id,r.id,previous.topic_id,a.id,a.user_id,role.role_id,busy.until_at,m.created_at
        FROM messenger_messages m
        JOIN messenger_rooms r ON r.id=m.messenger_room_id AND r.topic_id IS NULL AND r.deleted_at IS NULL
        JOIN connections c ON c.id=r.connection_id AND c.active
        JOIN agents a ON a.id=c.agent_id AND a.deleted_at IS NULL AND a.user_id=m.requester_user_id
        JOIN LATERAL (
            SELECT role_id FROM assignments
            WHERE user_id=a.user_id AND deleted_at IS NULL
            ORDER BY is_default DESC,id LIMIT 1
        ) role ON true
        JOIN llm_profiles p ON p.id=coalesce(a.profile_id,(SELECT CASE WHEN pg_input_is_valid(btrim(value),'integer')
                THEN btrim(value)::integer END FROM params WHERE name='llm_profile_id'))
             AND p.decision_llm_id IS NOT NULL AND p.text_ultra_low_llm_id IS NOT NULL
             AND coalesce(p.updated_at,p.created_at)<=m.created_at
        LEFT JOIN (
            SELECT h.messenger_room_id,max(d.lease_expires_at) AS until_at,
                   bool_or(d.lease_owner='rust:live' AND i.id IS NOT NULL) AS in_flight
            FROM dream_receipts d JOIN messenger_messages h ON h.id::text=d.subject_id
            LEFT JOIN llm_inferences i ON i.id=d.lease_token AND d.lease_owner='rust:live'
            WHERE d.mechanism_key='topic.classify_message' AND d.subject_kind='message'
              AND d.status='running' AND (i.id IS NOT NULL OR d.lease_expires_at>statement_timestamp())
            GROUP BY h.messenger_room_id
        ) busy ON busy.messenger_room_id=r.id
        LEFT JOIN LATERAL (SELECT h.topic_id FROM messenger_messages h WHERE h.messenger_room_id=r.id
                   AND h.deleted_at IS NULL AND btrim(h.text)<>'' AND (h.created_at,h.id)<(m.created_at,m.id)
                   ORDER BY h.created_at DESC,h.id DESC LIMIT 1) previous ON true
        WHERE busy.in_flight IS NOT TRUE AND m.direction='inbound' AND m.platform='internal'
          AND ($1::timestamptz IS NULL OR (m.created_at,m.id)>($1,$2::uuid))
          AND EXISTS(SELECT FROM topics WHERE deleted_at IS NULL)
          AND m.status='admitted' AND m.metadata->>'native_topic'='live' AND m.topic_id IS NULL
          AND NOT m.topic_overridden AND m.deleted_at IS NULL AND btrim(m.text)<>''",
          include_str!("eligible.sql"),"
          AND NOT EXISTS(SELECT FROM dream_receipts d WHERE d.mechanism_key='topic.classify_message'
                AND d.subject_kind='message' AND d.subject_id=m.id::text)
        ORDER BY busy.until_at NULLS FIRST,m.created_at,m.id LIMIT $3 FOR UPDATE OF r SKIP LOCKED"))
            .bind(cursor.map(|(at, _)| at))
            .bind(cursor.map(|(_, id)| id))
            .bind(PAGE)
            .fetch_all(&mut **tx).await?;
        let complete = candidates.len() < PAGE as usize;
        for (message, room, topic, agent, requester, role, blocked, at) in candidates {
            cursor = Some((at, message));
            if let Some(deadline) = blocked {
                return Ok((false, Some(retry.map_or(deadline, |at| deadline.min(at)))));
            }
            // A temporary budget or model refusal has no dedicated wakeup.
            retry.get_or_insert_with(|| Utc::now() + chrono::Duration::seconds(30));
            let s = Source {
                receipt: Uuid::new_v4(),
                message,
                room,
                topic,
                agent,
                requester,
                role,
                reuse: topic.is_none(),
            };
            let binding = match resolve_topic_in(tx, key, agent, requester).await {
                Ok(binding) => binding,
                Err(InferenceError::Storage) => return Err(admission(InferenceError::Storage)),
                Err(_) => continue,
            };
            let request = match s.request(tx, &binding).await {
                Ok(request) => request,
                Err(InferenceError::Storage) => return Err(admission(InferenceError::Storage)),
                Err(_) => continue,
            };
            if InferenceFacade::validate(&request).is_err()
                || contact_budget_blocked(tx, requester)
                    .await
                    .map_err(admission)?
            {
                continue;
            }
            let added = sqlx::query(
                "INSERT INTO dream_receipts(id,mechanism_key,subject_kind,subject_id,status,
                attempts,lease_token,lease_owner) VALUES($1,'topic.classify_message','message',
                $2,'running',1,$3,'rust:live') ON CONFLICT DO NOTHING",
            )
            .bind(s.receipt)
            .bind(s.message.to_string())
            .bind(s.id())
            .execute(&mut **tx)
            .await?;
            if added.rows_affected() == 0 {
                continue;
            }
            enqueue(tx, store, &s, &request, &binding).await?;
            return Ok((true, None));
        }
        if complete {
            return Ok((false, retry));
        }
    }
}

async fn enqueue(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    s: &Source,
    request: &InferenceRequest,
    binding: &DecisionProfileBinding,
) -> Result<(), StoreError> {
    let mut stored = json!(request);
    stored["agent_id"] = json!(s.agent);
    stored["api_request"] = json!({"request_limit":if binding.has_text_fallback(){2}else{1},"allow_profile_fallback":false});
    stored[inference::PROFILE_BINDING] = json!(binding);
    stored[inference::document_summary::PRIVATE_REQUEST_FIELD] = json!(true);
    stored["correlation_ref"] = json!(format!("dream:{}", s.receipt));
    crate::app::inference::submission::submit_owned_in(store, tx, s.id(), &stored, &s.authority(), false)
        .await?;
    Ok(())
}

async fn project(
    tx: &mut Tx<'_>,
    store: &InferenceStore,
    key: Option<&Encryption>,
) -> Result<bool, StoreError> {
    let Some((receipt,id))=sqlx::query_as::<_,(Uuid,Uuid)>(
        "SELECT d.id,d.lease_token FROM dream_receipts d JOIN llm_inferences i ON i.id=d.lease_token
          WHERE d.mechanism_key='topic.classify_message' AND d.subject_kind='message'
            AND d.status='running' AND d.lease_owner='rust:live'
            AND i.status IN ('completed','failed','interrupted','stopped')
          ORDER BY d.created_at LIMIT 1 FOR UPDATE OF d SKIP LOCKED")
        .fetch_optional(&mut **tx).await? else{return Ok(false)};
    let (_, cost) = inference::store::inference_cost(tx, id).await?;
    // The operation has settled. A lost or corrupt private transcript can
    // neither authorize a topic assignment nor hold the live queue forever.
    let (saved, auth, status, result) = match store.terminal_in(tx, id).await {
        Ok(Some(terminal)) => terminal,
        Err(error @ StoreError::Database(_)) => return Err(error),
        Ok(None) | Err(_) => {
            tracing::warn!(%receipt, %id, "Live topic inference receipt unavailable");
            settle(tx, receipt, id, cost, false, None).await?;
            return Ok(true);
        }
    };
    let Ok(mut source) = source(&auth) else {
        tracing::warn!(%receipt, %id, "Invalid live topic inference authority");
        settle(tx, receipt, id, cost, false, None).await?;
        return Ok(true);
    };
    let valid = receipt == source.receipt && status == InferenceState::Completed && result.success;
    let mut applied = None;
    if valid
        && let Ok(binding) = resolve_topic_in(tx, key, source.agent, source.requester).await
        && saved[inference::PROFILE_BINDING] == json!(binding)
        && let Ok(request) = serde_json::from_value::<InferenceRequest>(saved)
        && lock_input(tx, id, &request, &auth, &binding).await.is_ok()
    {
        let answers = result.structured_output.unwrap_or_default();
        let choice = if source.reuse {
            answers.pointer("/answers/topic/choice")
        } else {
            answers.pointer("/answers/continuity/choice")
        }
        .and_then(Value::as_str);
        match (source.reuse, choice) {
            (false, Some("different")) => {
                source.reuse = true;
                let follow = source.request(tx, &binding).await.map_err(admission)?;
                enqueue(tx, store, &source, &follow, &binding).await?;
                sqlx::query("UPDATE dream_receipts SET lease_token=$2,cost=cost+$3,updated_at=clock_timestamp()
                   WHERE id=$1 AND status='running' AND lease_token=$4")
                    .bind(receipt).bind(source.id()).bind(cost).bind(id).execute(&mut **tx).await?;
                return Ok(true);
            }
            (false, Some("same")) => applied = source.topic,
            (true, Some(chosen)) if chosen != "new" => {
                if let Output::Decision { questions } = &request.output
                    && questions
                        .get("topic")
                        .is_some_and(|q| q.criteria.contains_key(chosen))
                    && let Ok(topic) = Uuid::parse_str(chosen)
                {
                    applied = Some(topic);
                }
            }
            _ => {}
        }
    }
    let projection = match applied {
        Some(topic) => Some(apply(tx, &source, topic).await?),
        None => None,
    };
    settle(tx, receipt, id, cost, valid, projection).await?;
    Ok(true)
}

async fn settle(
    tx: &mut Tx<'_>,
    receipt: Uuid,
    id: Uuid,
    cost: f64,
    valid: bool,
    projection: Option<Value>,
) -> Result<(), StoreError> {
    sqlx::query(
        "UPDATE dream_receipts SET status=$2,cost=cost+$3,result_count=$4,prepared_payload=$5,
         lease_owner=NULL,lease_token=NULL,lease_expires_at=NULL,updated_at=clock_timestamp()
         WHERE id=$1 AND status='running' AND lease_token=$6",
    )
    .bind(receipt)
    .bind(if valid { "success" } else { "error" })
    .bind(cost)
    .bind(i32::from(projection.is_some()))
    .bind(projection.unwrap_or_else(|| json!({})))
    .bind(id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn apply(tx: &mut Tx<'_>, s: &Source, topic: Uuid) -> Result<Value, sqlx::Error> {
    let rounds = crate::app::dream::round_requests::apply_live_topic(
        tx, s.message, s.agent, s.requester, topic,
    ).await?;
    messenger::apply_live_topic(tx, s.message, topic).await?;
    messenger::apply_round_output_topic(tx, &rounds, topic).await?;
    messenger::notify_message(tx, s.room, s.message, false).await?;
    Ok(json!({
        "classification_trigger":"message_admission",
        "topic_id":topic,
        "round_ids":rounds,
        "decision":{"topic_id":topic,"action":if s.reuse { "reuse" } else { "continuity" }}
    }))
}
