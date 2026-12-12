//! Reconcile conversation checkpoints when their authorization disappears.
//! A false result means a live claimant has not published its suspension yet.
use super::{Encryption, Pending, Tx, Uuid};
use crate::app::services;

async fn still_waiting(db: &mut Tx<'_>, agent: i32, key: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.service_action_authorizations
        WHERE agent_id=$1 AND context_key=$2 AND status='pending'
        AND (expires_at IS NULL OR expires_at>clock_timestamp()))",
    )
    .bind(agent)
    .bind(key)
    .fetch_one(&mut **db)
    .await
}

pub(crate) async fn release(
    db: &mut Tx<'_>,
    agent: i32,
    request: Uuid,
    key: &str,
    encryption: &Encryption,
) -> Result<bool, sqlx::Error> {
    let parts = key.split(':').collect::<Vec<_>>();
    let (round, voice) = match parts.as_slice() {
        ["deep", session, "submission", submission] => {
            let (Ok(session), Ok(submission)) =
                (Uuid::parse_str(session), Uuid::parse_str(submission))
            else {
                return Ok(true);
            };
            return deep(db, agent, request, session, submission, key, encryption).await;
        }
        ["round", id] => (*id, None),
        ["voice", session, "round", id] => {
            let Ok(session) = Uuid::parse_str(session) else {
                return Ok(true);
            };
            (*id, Some(session))
        }
        _ => return Ok(true),
    };
    let Ok(round) = Uuid::parse_str(round) else {
        return Ok(true);
    };
    let Some((room,status,effect))=sqlx::query_as::<_,(Uuid,String,bool)>(
        "SELECT r.room_id,r.status,r.effect_started FROM public.conversation_rounds r
         JOIN public.messenger_rooms m ON m.id=r.room_id
         JOIN public.connections c ON c.id=m.connection_id AND c.agent_id=$2
         WHERE r.id=$1 AND r.voice_session_id IS NOT DISTINCT FROM $3::uuid
           AND ($3 IS NULL OR EXISTS (SELECT FROM public.voice_sessions s
             WHERE s.id=$3 AND s.messenger_room_id=m.id AND s.status='ACTIVE' AND s.deleted_at IS NULL))
         FOR NO KEY UPDATE OF m,r")
        .bind(round).bind(agent).bind(voice).fetch_optional(&mut **db).await?
    else{return Ok(true)};
    if matches!(status.as_str(), "CLAIMED" | "RUNNING") {
        return Ok(false);
    }
    if status != "WAITING_APPROVAL" {
        return Ok(true);
    }
    let successor = sqlx::query_as::<_, (Uuid, Option<Uuid>)>(
        "SELECT id,voice_session_id FROM public.conversation_rounds
         WHERE room_id=$1 AND status='FROZEN' AND id<>$2 FOR NO KEY UPDATE",
    )
    .bind(room)
    .bind(round)
    .fetch_optional(&mut **db)
    .await?;
    if let Some((successor, other_voice)) = successor {
        if voice.is_some() || other_voice.is_some() {
            return Ok(false);
        }
        services::revoke_contexts_in(db, agent, &[key.to_owned()]).await?;
        if !effect {
            super::super::execution::merge_inputs(db, round, successor)
                .await
                .map_err(|_| sqlx::Error::Protocol("Could not reconcile pending inputs".into()))?;
        }
        sqlx::query("UPDATE public.conversation_rounds SET status='SUPERSEDED',encrypted_checkpoint=NULL WHERE id=$1")
            .bind(round).execute(&mut **db).await?;
    } else if !still_waiting(db, agent, key).await? {
        sqlx::query("UPDATE public.conversation_rounds SET status='FROZEN' WHERE id=$1")
            .bind(round)
            .execute(&mut **db)
            .await?;
    } else {
        return Ok(true);
    }
    super::super::activity::notify(db, room, round).await?;
    Ok(true)
}

async fn deep(
    db: &mut Tx<'_>,
    agent: i32,
    request: Uuid,
    session: Uuid,
    submission: Uuid,
    key: &str,
    encryption: &Encryption,
) -> Result<bool, sqlx::Error> {
    let Some((state,room,native,checkpoint))=sqlx::query_as::<_,(String,Uuid,bool,Option<String>)>(
        "SELECT d.state,s.room_id,s.target#>'{metadata,rust_native_text}' IS NOT DISTINCT FROM 'true'::jsonb,
                d.encrypted_checkpoint FROM public.deep_submissions d JOIN public.deep_sessions s ON s.id=d.session_id
         WHERE s.id=$1 AND s.agent_id=$2 AND d.id=$3 AND s.driver_code='claude_embedded'
           AND s.closed_at IS NULL AND NOT d.stop_requested AND d.response_message_id IS NULL
         FOR NO KEY UPDATE OF d")
        .bind(session).bind(agent).bind(submission).fetch_optional(&mut **db).await?
    else{return Ok(true)};
    if state == "running" {
        return Ok(false);
    }
    if state != "waiting_approval" {
        return Ok(true);
    }
    if native {
        // The native scheduler discovers decisions via the authorization
        // journal. Once it is removed only its exact sealed proposal may fail.
        let Some(sealed) = checkpoint else {
            return Ok(false);
        };
        let Ok(wait) = Pending::read(encryption, &sealed, session, submission) else {
            return Ok(false);
        };
        if wait.claim.agent_id != agent || wait.room_id != room {
            return Ok(false);
        }
        if wait.request_id != request {
            return Ok(true);
        }
        super::fail_waiting_approval(
            db,
            &wait.claim,
            &sealed,
            room,
            wait.requester_user_id,
            "authorization_invalidated",
            None,
        )
        .await
        .map_err(|_| sqlx::Error::Protocol("Could not settle deleted Deep approval".into()))?;
    } else if !still_waiting(db, agent, key).await? {
        sqlx::query("UPDATE public.deep_submissions SET state='queued' WHERE id=$1")
            .bind(submission)
            .execute(&mut **db)
            .await?;
    }
    Ok(true)
}
