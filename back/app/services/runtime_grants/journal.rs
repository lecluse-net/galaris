//! Polling and receipt authority while the orchestrator still issues Python
//! grants. Snapshot validation alone never admits execution or a billable call.
//! A suspended Work keeps its journal but its decision stays pending until
//! the orchestrator resumes it in a new live attempt.
use super::*;
use crate::app::{agent::dialogue, code::checkout};

type Tx<'a> = Transaction<'a, Postgres>;

pub(in crate::app::services) async fn validate(
    tx: &mut Tx<'_>,
    key: &Encryption,
    credential: &str,
    agent: i32,
    token: i32,
) -> Result<Option<(Grant, Value)>, sqlx::Error> {
    if credential.is_empty() || credential.len() > 4096 {
        return Ok(None);
    }
    let Some(g) = live_assignment(tx, key, agent, token, Some(credential), None).await? else {
        return Ok(None);
    };
    snapshot(tx, key, agent, g).await
}

/// A durable permission cannot be derived from a proposal whose producer
/// lost its grant or whose issuing objective changed during human review.
pub(in crate::app::services) async fn review(
    tx: &mut Tx<'_>,
    key: &Encryption,
    agent: i32,
    request: Uuid,
) -> Result<bool, sqlx::Error> {
    let binding: Option<(Uuid, i32)> = sqlx::query_as(
        "SELECT g.id,g.token_id FROM runtime_run_grants g
         JOIN service_action_authorizations r ON g.id=r.runtime_grant_id AND g.context_key=r.context_key
         WHERE r.id=$1 AND g.agent_id=$2 AND r.agent_id=$2 AND g.runtime=r.runtime",
    ).bind(request).bind(agent).fetch_optional(&mut **tx).await?;
    let Some((id, token)) = binding else {
        return sqlx::query_scalar("SELECT EXISTS(SELECT FROM service_action_authorizations
            WHERE id=$1 AND agent_id=$2 AND runtime_grant_id IS NULL AND runtime_grant_ref IS NULL)")
            .bind(request).bind(agent).fetch_one(&mut **tx).await;
    };
    let Some(g) = live_assignment(tx, key, agent, token, None, Some(id)).await? else {
        return Ok(false);
    };
    Ok(snapshot(tx, key, agent, g).await?.is_some())
}

async fn snapshot(
    tx: &mut Tx<'_>,
    key: &Encryption,
    agent: i32,
    g: Grant,
) -> Result<Option<(Grant, Value)>, sqlx::Error> {
    let snapshot: Option<Value> = match g.context_key.split(':').collect::<Vec<_>>().as_slice() {
        ["work", id] => sqlx::query_scalar(
            "SELECT jsonb_build_object('work_id',id,'objective',objective,'effort',effort)
             FROM public.work WHERE agent_id=$1 AND id=$2 AND deleted_at IS NULL
             AND status NOT IN ('SUCCESS','ERROR') AND NOT cancel_requested FOR SHARE"
        ).bind(agent).bind(Uuid::parse_str(id).ok()).fetch_optional(&mut **tx).await?,
        ["round", id] => sqlx::query_scalar(
            "SELECT jsonb_build_object('round_id',r.id,'room_id',r.room_id)
             FROM public.conversation_rounds r JOIN public.messenger_rooms m ON m.id=r.room_id
             JOIN public.connections c ON c.id=m.connection_id
             WHERE r.id=$2 AND c.agent_id=$1 AND c.active AND m.deleted_at IS NULL
             AND r.status NOT IN ('SUCCEEDED','SUPERSEDED','ERROR_RESOLVED','CANCELLED','COMPLETED','INTERRUPTED','FAILED')
             FOR SHARE OF r,m,c"
        ).bind(agent).bind(Uuid::parse_str(id).ok()).fetch_optional(&mut **tx).await?,
        ["voice", session, "round", id] => sqlx::query_scalar(
            "SELECT jsonb_build_object('session',v.id,'round',r.id,'sequence',v.next_sequence)
             FROM public.voice_sessions v JOIN public.conversation_rounds r ON r.voice_session_id=v.id AND r.room_id=v.messenger_room_id
             JOIN public.messenger_rooms m ON m.id=r.room_id JOIN public.connections c ON c.id=m.connection_id
             WHERE v.id=$3 AND r.id=$2 AND c.agent_id=$1 AND c.active
             AND v.status='ACTIVE' AND v.deleted_at IS NULL AND m.deleted_at IS NULL
             AND r.status NOT IN ('SUCCEEDED','SUPERSEDED','ERROR_RESOLVED','CANCELLED','COMPLETED','INTERRUPTED','FAILED')
             FOR SHARE OF v,r,m,c"
        ).bind(agent).bind(Uuid::parse_str(id).ok()).bind(Uuid::parse_str(session).ok()).fetch_optional(&mut **tx).await?,
        ["deep", _, "submission", _] => deep(tx, key, &g, agent).await?,
        ["principal", "runtime", _] => Some(json!({})),
        _ => None,
    };
    let Some(snapshot) = snapshot else {
        return Ok(None);
    };
    let live = fingerprint(key, json!({"configuration":{},"context":snapshot}))?;
    if !bool::from(live.as_bytes().ct_eq(g.context_fingerprint.as_bytes())) {
        return Ok(None);
    }
    Ok(still_active(tx, g.id).await?.then_some((g, snapshot)))
}

async fn deep(
    db: &mut Tx<'_>,
    key: &Encryption,
    grant: &Grant,
    agent: i32,
) -> Result<Option<Value>, sqlx::Error> {
    let owner = sqlx::query_as::<_, (i32,Uuid,Option<Uuid>)>(
        "SELECT s.requester_user_id,s.room_id,s.workspace_id FROM public.deep_sessions s
         JOIN public.deep_submissions d ON d.session_id=s.id
         JOIN public.messenger_rooms m ON m.id=s.room_id AND m.deleted_at IS NULL
         JOIN public.connections c ON c.id=m.connection_id AND c.active AND c.agent_id=s.agent_id
         JOIN public.messenger_room_users member ON member.room_id=m.id
         JOIN public.messenger_users u ON u.id=member.user_id AND u.galaris_user_id=s.requester_user_id AND NOT u.is_ai
         WHERE s.agent_id=$1 AND 'deep:'||s.id::text||':submission:'||d.id::text=$2 AND d.id=$3
         AND s.driver_code='openai_messages' AND s.closed_at IS NULL AND (NOT s.workspace_bound OR s.workspace_id IS NOT NULL)
         AND s.target->>'target_ref'=$4 AND s.target->>'revision'=$5 AND d.state='running'
         AND NOT d.stop_requested AND d.lease_until>clock_timestamp() FOR SHARE OF s,d,m,c,member,u"
    ).bind(agent).bind(&grant.context_key).bind(grant.run_key).bind(&grant.target_ref)
        .bind(&grant.target_revision).fetch_optional(&mut **db).await?;
    let Some((requester, room, workspace)) = owner else {
        return Ok(None);
    };
    if !dialogue::lock_human_dialogue(db, agent, requester).await? {
        return Ok(None);
    }
    if let Some(workspace) = workspace
        && checkout::admit(
            db,
            checkout::CheckoutScope {
                workspace,
                room,
                agent,
                requester,
                role: None,
            },
            key,
        )
        .await
        .is_err()
    {
        return Ok(None);
    }
    Ok(Some(
        json!({"room":room,"requester":requester,"submission":grant.run_key,
        "workspace":workspace.map(|id|id.to_string()).unwrap_or_default()}),
    ))
}
