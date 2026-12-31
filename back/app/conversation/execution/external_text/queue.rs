use super::*;
use std::{sync::Arc, time::Duration};

pub(super) async fn serve(pool: PgPool, key: Arc<Encryption>, shutdown: CancellationToken) {
    let store = InferenceStore::new(pool.clone());
    let mut cursor = None;
    let mut clock = crate::app::signals::CHAT.clock(Duration::from_secs(1));
    loop {
        tokio::select! {
            biased;
            _=shutdown.cancelled()=>break,
            _=async{
                clock.tick().await;
                if let Err(error)=poll(&pool,&store,&key,&mut cursor).await{
                    clock.retry();
                    tracing::warn!(%error,"Could not read the external conversation queue");
                }
                if cursor.is_some() { clock.retry(); }
            }=>{}
        }
    }
}

#[derive(sqlx::FromRow)]
pub(in crate::app::conversation) struct Candidate {
    created_at: DateTime<Utc>,
    pub source: Uuid,
    connection_id: i32,
    service_id: i32,
    agent_id: i32,
    pub round: Option<Uuid>,
    platform: String,
    pub admitted: bool,
}

pub(in crate::app::conversation) async fn candidates(
    db: &mut sqlx::PgConnection,
    cursor: Option<(DateTime<Utc>, Uuid)>,
) -> Result<Vec<Candidate>, InferenceError> {
    // Push bridges admit live inputs, marking only temporary congestion for
    // replay. All channels can resume after contact consent.
    let (created, id) = cursor.unzip();
    let groups: Vec<_> = CHANNELS.iter().filter(|c| c.groups).map(|c| c.protocol).collect();
    let early: Vec<_> = CHANNELS.iter().filter(|c| c.early_receipt.is_some()).map(|c| c.protocol).collect();
    let receipts: Vec<_> = CHANNELS.iter().filter_map(|c| c.early_receipt).collect();
    sqlx::query_as(
        "SELECT m.created_at,m.id AS source,m.connection_id,m.service_id,c.agent_id,r.id AS round,
                m.platform,m.status='admitted' AS admitted
         FROM public.messenger_messages m JOIN public.connections c ON c.id=m.connection_id AND c.active
         JOIN public.messenger_rooms room ON room.id=m.messenger_room_id AND (room.kind='direct' OR (room.kind='group' AND m.platform = ANY($4::text[])))
         LEFT JOIN public.conversation_round_messages l ON l.message_id=m.id AND l.role='input'
         LEFT JOIN public.conversation_rounds r ON r.id=l.round_id
         WHERE m.direction='inbound' AND m.platform = ANY($3::text[]) AND m.deleted_at IS NULL
           AND ((m.status='received' AND m.metadata->'rust_external_observation'='true'::jsonb
                AND ((r.id IS NULL AND NOT m.metadata ? 'native_goal_reply'
                      AND (m.platform='telegram'
                           OR (m.platform IN ('whatsapp','matrix')
                               AND m.metadata->'rust_deferred_input'='true'::jsonb)
                           OR (m.platform = ANY($5::text[])
                                AND m.metadata ?| ($6::text[] || ARRAY['one_bot_deferred','rust_deferred_input'])
                        AND NOT EXISTS(SELECT FROM messenger_interactions i WHERE i.connection_id=m.connection_id
                          AND i.room_id=room.id::text AND i.user_id=m.user_id AND i.status='PENDING'
                          AND (i.expires_at IS NULL OR i.expires_at>clock_timestamp()) AND i.metadata ? (m.platform||'_delivery'))))) OR (r.status='PAUSED' AND r.contact_authorization_pending
                  AND EXISTS(SELECT FROM public.permission_decisions p WHERE p.agent_id=c.agent_id
                    AND p.permission_key=r.contact_permission_key AND p.allowed IS NOT NULL AND p.deleted_at IS NULL))))
             OR (m.status='admitted' AND r.status='FROZEN' AND r.attempt_count=0 AND l.sequence=1
                 AND m.metadata->'rust_external_admitted_round'=to_jsonb(r.id)))
         ORDER BY ((m.created_at,m.id)<=($1::timestamptz,$2::uuid)),m.created_at,m.id LIMIT 20"
    ).bind(created).bind(id).bind(CHANNELS.map(|c|c.protocol).as_slice()).bind(groups).bind(early).bind(receipts).fetch_all(db).await.map_err(storage)
}

async fn poll(
    pool: &PgPool,
    store: &InferenceStore,
    key: &Encryption,
    cursor: &mut Option<(DateTime<Utc>, Uuid)>,
) -> Result<(), InferenceError> {
    let rows = {
        let mut connection = pool.acquire().await.map_err(storage)?;
        candidates(&mut connection, *cursor).await?
    };
    *cursor = rows.last().map(|row| (row.created_at, row.source));
    for Candidate {
        source,
        connection_id,
        service_id,
        agent_id,
        round,
        platform,
        admitted,
        ..
    } in rows
    {
        let scope = Scope {
            connection_id,
            service_id,
            agent_id,
            protocol: Channel::from_platform(&platform)?.protocol,
        };
        let mut tx = pool.begin().await.map_err(storage)?;
        let result = if let (Some(round), true) = (round, admitted) {
            dispatch(&mut tx, store, key, round).await.map(|_| ())
        } else if round.is_some() || scope.protocol != "telegram" {
            // Recheck the live contact and identity after a pause or deferral.
            admit_observed_text(&mut tx, scope, source)
                .await
                .map(|_| ())
                .map_err(ingress)
        } else {
            observe(&mut tx, key, scope, source).await
        };
        match result {
            Ok(()) => tx.commit().await.map_err(storage)?,
            Err(DENIED | InferenceError::ModelNotFound) => {}
            Err(error) => tracing::warn!(%error,"external text admission deferred"),
        }
    }
    Ok(())
}

pub(in crate::app::conversation) async fn observe(
    tx: &mut Tx<'_>,
    key: &Encryption,
    scope: Scope,
    source: Uuid,
) -> Result<(), InferenceError> {
    let input = external_ingress::input::lock_input(tx, scope, source)
        .await
        .map_err(ingress)?;
    crate::app::messenger::external_reply::observed_binding(tx, scope, key, &input)
        .await
        .map_err(|_| DENIED)?;
    admit_observed_text(tx, scope, source)
        .await
        .map_err(ingress)?;
    Ok(())
}
