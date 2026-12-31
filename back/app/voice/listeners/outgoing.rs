//! An outbound session is reserved in the same commit as the tool receipt.
//! Only the worker that changes DIALING to ACTIVE may contact the provider.
use super::{Account, AppState, Call, Scope, matches_protocol, profile};
#[cfg(room_polling)]
use super::room_voice;
use crate::{
    app::{
        inference::contracts::InferenceError,
        messenger::{external_ingress::create_audio_room, remote},
        services::native_capabilities as caps,
        voice::{history_notice, ownership::Ownership},
    },
    core::{authorize, crypto::Encryption},
};
use sqlx::{Postgres, Transaction};
use std::time::Duration;
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    room_id: String,
    service_code: Option<String>,
    account_email: Option<String>,
}

struct Target {
    scope: Scope,
    source: Uuid,
    room: String,
    local: String,
    remote: String,
    signature: String,
}

enum AccountCheck<'a> {
    Select(Option<&'a str>),
    Current(&'a Account),
}

async fn target(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    source: Uuid,
    id: Uuid,
    key: &Encryption,
    check: AccountCheck<'_>,
) -> Result<Target, InferenceError> {
    let (connection_id,service_id,configured,room):(i32,i32,String,String)=sqlx::query_as(
        "SELECT c.id,c.service_id,s.messenger_config->>'service',r.external_id
         FROM messenger_rooms r JOIN connections c ON c.id=r.connection_id AND c.active
         JOIN services s ON s.id=c.service_id
         JOIN agents a ON a.id=c.agent_id AND a.user_id=$3 AND a.deleted_at IS NULL
         JOIN params p ON p.name='VOICE_ENABLED' AND p.value='true'
         WHERE r.id=$1 AND c.agent_id=$2 AND r.kind='direct' AND r.conversation_type='text'
           AND r.deleted_at IS NULL AND s.messenger_config->>'service' IS NOT NULL
         FOR NO KEY UPDATE OF r FOR SHARE OF s,a,p")
        .bind(source).bind(agent).bind(user).fetch_optional(&mut **tx).await.map_err(|_|STORAGE)?.ok_or(DENIED)?;
    let protocol =
        if matches_protocol(&configured, "matrix") && room.starts_with('!') {
            "matrix"
        } else {
            #[cfg(room_polling)]
            if matches_protocol(&configured, room_voice::PROTOCOL) && room_voice::valid_room(&room) {
                room_voice::PROTOCOL
            } else {
                return Err(DENIED);
            }
            #[cfg(not(room_polling))]
            return Err(DENIED);
        };
    if !authorize::lock_any(tx, user, None, &["CHAT_CALL"])
        .await
        .map_err(|_| STORAGE)?
        || !caps::voice_tools_enabled(tx).await?
        || !profile::available(tx, agent, Some(key))
            .await
            .map_err(|_| STORAGE)?
    {
        return Err(DENIED);
    }
    let (_, chat) = caps::room_account(tx, agent, Some(&caps::VOICE_START)).await?;
    let scope = Scope {
        connection_id,
        service_id,
        agent_id: agent,
        protocol,
    };
    let (values, base) = remote::binding(tx, scope).await.ok_or(DENIED)?;
    let fingerprint = values.fingerprint(key).map_err(|_| DENIED)?;
    // The active transport and the reservation must match this same locked
    // account. Never resolve a second binding during a revocation check.
    let account_email = match check {
        AccountCheck::Select(email) => email,
        AccountCheck::Current(account) if account.matches_binding(scope, &base, fingerprint) => None,
        AccountCheck::Current(_) => return Err(DENIED),
    };
    let login = values
        .value(
            if protocol == "matrix" {
                "user_id"
            } else {
                "login"
            },
            Some(key),
        )
        .map_err(|_| DENIED)?
        .filter(|s| !s.trim().is_empty())
        .ok_or(DENIED)?;
    if account_email.is_some_and(|email| !email.eq_ignore_ascii_case(&login))
        || Some(protocol) == crate::modules::ROOM_PROTOCOL
            && values
                .value("password", Some(key))
                .map_err(|_| DENIED)?
                .is_none_or(|v| v.is_empty())
    {
        return Err(DENIED);
    }
    let members = sqlx::query_as::<_, (Uuid, String, bool, Option<i32>)>(
        "SELECT u.id,u.external_id,u.is_ai,u.agent_id FROM messenger_room_users m
         JOIN messenger_users u ON u.id=m.user_id WHERE m.room_id=$1 AND u.service_id=$2
         AND u.deleted_at IS NULL ORDER BY u.is_ai,u.id FOR SHARE OF m,u",
    )
    .bind(source)
    .bind(service_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| STORAGE)?;
    let [(_, remote, false, None), (_, local, true, Some(owner))] = members.as_slice() else {
        return Err(DENIED);
    };
    if *owner != agent || remote == local || remote.trim().is_empty() || local.trim().is_empty() {
        return Err(DENIED);
    }
    if protocol == "matrix" {
        crate::bridge::matrix::admitted_binding(tx, scope, key, &room, remote, local).await?;
    }
    let proof = serde_json::to_vec(&(
        id,
        user,
        source,
        &room,
        chat,
        &members,
        base,
        fingerprint,
    ))
    .map_err(|_| STORAGE)?;
    let signature = format!(
        "{protocol}:call:out:{source}:{}",
        hex::encode(key.authenticate(b"voice.outbound.v1", &proof))
    );
    Ok(Target {
        scope,
        source,
        room,
        local: local.clone(),
        remote: remote.clone(),
        signature,
    })
}

pub(crate) async fn reserve(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    pinned: Option<i32>,
    id: Uuid,
    request: Request,
    key: &Encryption,
    french: bool,
) -> Result<String, InferenceError> {
    let room = request.room_id.trim();
    if request.account_email.is_some() && request.service_code.is_none() {
        return Err(InferenceError::InvalidRequest(
            "Account selection requires service_code.",
        ));
    }
    if room.is_empty()
        || room.contains('\0')
        || request
            .service_code
            .as_deref()
            .is_some_and(|s| s.is_empty() || s.contains('\0'))
    {
        return Err(InferenceError::InvalidRequest("Invalid voice destination."));
    }
    let candidates = sqlx::query_scalar::<_, Uuid>(
        "SELECT r.id FROM messenger_rooms r JOIN connections c ON c.id=r.connection_id AND c.active
         JOIN services s ON s.id=c.service_id WHERE c.agent_id=$1 AND r.external_id=$2
         AND r.deleted_at IS NULL AND r.kind='direct' AND r.conversation_type='text'
         AND ($3::text IS NULL OR s.code=$3)
         AND ($4::integer IS NULL OR c.id=$4)
         AND s.messenger_config->>'service' IS NOT NULL ORDER BY r.id",
    )
    .bind(agent)
    .bind(room)
    .bind(request.service_code.as_deref())
    .bind(pinned)
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| STORAGE)?;
    let mut selected = None;
    for source in candidates {
        match target(
            tx,
            agent,
            user,
            source,
            id,
            key,
            AccountCheck::Select(request.account_email.as_deref()),
        )
        .await
        {
            Ok(t) if t.room == room && selected.is_none() => selected = Some(t),
            Err(InferenceError::Forbidden) if request.account_email.is_some() => continue,
            Err(e) => return Err(e),
            _ => return Err(DENIED),
        }
    }
    let t = selected.ok_or(DENIED)?;
    let existing = sqlx::query_as::<_, (Uuid, bool)>(
        "SELECT v.id,v.status='ACTIVE' FROM voice_sessions v JOIN messenger_rooms r ON v.messenger_room_id=r.id
         WHERE r.connection_id=$1 AND starts_with(r.external_id,$2) AND v.status IN ('DIALING','ACTIVE')
         AND v.deleted_at IS NULL ORDER BY v.started_at LIMIT 1",
    )
    .bind(t.scope.connection_id)
    .bind(format!("{}:call:out:{}:", t.scope.protocol, t.source))
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| STORAGE)?;
    if let Some((active, connected)) = existing {
        if connected
            && crate::app::voice::ownership::try_exclusive(tx, active)
                .await
                .map_err(|_| STORAGE)?
        {
            sqlx::query("UPDATE voice_sessions SET status='ERROR',finished_at=clock_timestamp(),error='Outbound transport interrupted.' WHERE id=$1 AND status='ACTIVE'")
                .bind(active).execute(&mut **tx).await.map_err(|_|STORAGE)?;
            history_notice::notify_update(tx, active)
                .await
                .map_err(|_| STORAGE)?;
        } else {
            let msg = if french {
                "Un appel vocal est déjà actif pour ce salon."
            } else {
                "A voice call is already active for this room."
            };
            return Ok(format!("{msg} call_id=voice-{active}, room_id={room}."));
        }
    }
    let label = if t.scope.protocol == "matrix" {
        "Matrix"
    } else {
        #[cfg(room_polling)]
        { room_voice::LABEL }
        #[cfg(not(room_polling))]
        return Err(DENIED);
    };
    let (audio, copied) = create_audio_room(
        tx,
        t.scope.connection_id,
        &t.signature,
        &format!("{label} audio — {room}"),
        Some(t.source),
    )
    .await
    .map_err(|_| STORAGE)?
    .ok_or(STORAGE)?;
    if copied != 2 {
        return Err(DENIED);
    }
    sqlx::query(
        "INSERT INTO voice_sessions(id,messenger_room_id,created_by,status,started_at)
        VALUES($1,$2,$3,'DIALING',clock_timestamp())",
    )
    .bind(id)
    .bind(audio)
    .bind(user)
    .execute(&mut **tx)
    .await
    .map_err(|_| STORAGE)?;
    crate::core::websocket::notify(tx, "voice.dial", None, serde_json::Value::Null)
        .await
        .map_err(|_| STORAGE)?;
    history_notice::notify_update(tx, id)
        .await
        .map_err(|_| STORAGE)?;
    let msg = if french {
        "Appel vocal lancé en arrière-plan."
    } else {
        "Voice call started in the background."
    };
    Ok(format!("{msg} call_id=voice-{id}, room_id={room}."))
}

pub(crate) struct Dial {
    target: Target,
    user: i32,
    id: Uuid,
}

impl Dial {
    pub(crate) async fn current(&self, state: &AppState, account: &Account) -> bool {
        crate::app::voice::ownership::probe(self.check_account(state, account)).await.unwrap_or(false)
    }

    async fn check_account(&self, state: &AppState, account: &Account) -> bool {
        let Some(key) = state.encryption.as_deref() else {
            return false;
        };
        let Ok(mut tx) = state.pool.begin().await else {
            return false;
        };
        let Ok(t) = target(
            &mut tx,
            self.target.scope.agent_id,
            self.user,
            self.target.source,
            self.id,
            key,
            AccountCheck::Current(account),
        )
        .await
        else {
            return false;
        };
        t.signature==self.target.signature &&
            sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM voice_sessions WHERE id=$1 AND status='ACTIVE' AND deleted_at IS NULL)")
                .bind(self.id).fetch_one(&mut *tx).await.unwrap_or(false) && tx.commit().await.is_ok()
    }
}

async fn claim(state: &AppState, id: Uuid) -> Result<Option<(Dial, Call)>, sqlx::Error> {
    let owner = Ownership::claim_new(&state.pool, id).await?;
    let mut tx = state.pool.begin().await?;
    let Some((signature, agent, user, language)) =
        sqlx::query_as::<_, (String, i32, Option<i32>, String)>(
            "SELECT r.external_id,c.agent_id,v.created_by,coalesce(u.language,'en')
         FROM voice_sessions v JOIN messenger_rooms r ON r.id=v.messenger_room_id
         JOIN connections c ON c.id=r.connection_id LEFT JOIN users u ON u.id=v.created_by
         WHERE v.id=$1 AND v.status='DIALING' AND v.deleted_at IS NULL AND r.deleted_at IS NULL
           AND r.conversation_type='audio' FOR UPDATE OF v SKIP LOCKED",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(None);
    };
    let source = super::PROTOCOLS.iter().find_map(|protocol| {
        signature.strip_prefix(*protocol)?.strip_prefix(":call:out:")
    })
        .and_then(|s| s.split_once(':'))
        .and_then(|(id, _)| id.parse().ok());
    let dial = match (source, user, state.encryption.as_deref()) {
        (Some(source), Some(user), Some(key)) => {
            target(&mut tx, agent, user, source, id, key, AccountCheck::Select(None))
                .await
                .ok()
                .filter(|t| t.signature == signature)
                .map(|target| Dial { target, user, id })
        }
        _ => None,
    };
    let Some(dial) = dial else {
        sqlx::query("UPDATE voice_sessions SET status='ERROR',finished_at=clock_timestamp(),error='Outbound call no longer authorized.' WHERE id=$1")
            .bind(id).execute(&mut *tx).await?;
        history_notice::notify_update(&mut tx, id).await?;
        tx.commit().await?;
        return Ok(None);
    };
    sqlx::query(
        "UPDATE voice_sessions SET status='ACTIVE',updated_at=clock_timestamp() WHERE id=$1",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    history_notice::notify_update(&mut tx, id).await?;
    tx.commit().await?;
    Ok(Some((
        dial,
        Call::outgoing(state, id, agent, language, owner),
    )))
}

async fn run(state: AppState, id: Uuid) {
    let Ok(Some((dial, mut call))) = claim(&state, id).await else {
        return;
    };
    let scope = dial.target.scope;
    let Some(account) = Account::load(&state, scope).await else {
        return;
    };
    let account = std::sync::Arc::new(account);
    let stop = state.shutdown.child_token();
    let failed = {
        let transport = async {
            if scope.protocol == "matrix" {
                return crate::bridge::matrix::voice::dial(
                    &state,
                    scope,
                    account.clone(),
                    &stop,
                    &dial.target.room,
                    &dial.target.local,
                    &dial.target.remote,
                    &dial,
                    &mut call,
                )
                .await;
            }
            #[cfg(not(room_polling))]
            return true;
            #[cfg(room_polling)]
            { room_voice::dial(
                &state,
                scope,
                account.as_ref(),
                &stop,
                &dial.target.room,
                &dial.target.local,
                &dial.target.remote,
                &dial,
                &mut call,
            )
            .await }
        };
        tokio::pin!(transport);
        let watch = async {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                if !dial.current(&state, &account).await {
                    return;
                }
            }
        };
        tokio::select! {
            result=&mut transport=>result,
            _=watch=>{stop.cancel();transport.await;true}
        }
    };
    call.finish(failed).await;
}

pub(super) async fn poll(
    state: &AppState,
    tasks: &mut tokio::task::JoinSet<()>,
    dialing: &mut std::collections::HashMap<Uuid, tokio::task::AbortHandle>,
) -> Result<(), sqlx::Error> {
    // Never spawn another task for a reservation still waiting for its row lock.
    dialing.retain(|_, task| !task.is_finished());
    let ids = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM voice_sessions WHERE status='DIALING'
        AND deleted_at IS NULL ORDER BY started_at,id",
    )
    .fetch_all(&state.pool)
    .await?;
    for id in ids {
        dialing
            .entry(id)
            .or_insert_with(|| tasks.spawn(run(state.clone(), id)));
    }
    Ok(())
}

pub(crate) async fn available(
    tx: &mut Tx<'_>,
    agent: i32,
    pinned: Option<i32>,
) -> Result<bool, InferenceError> {
    let protocols=sqlx::query_scalar::<_,String>("SELECT DISTINCT s.messenger_config->>'service'
        FROM connections c JOIN services s ON s.id=c.service_id
        JOIN agents a ON a.id=c.agent_id AND a.voice IS NOT NULL
        JOIN params p ON p.name='VOICE_ENABLED' AND p.value='true'
        WHERE c.agent_id=$1 AND c.active AND s.messenger_config->>'service' IS NOT NULL AND ($2::integer IS NULL OR c.id=$2)
          AND EXISTS (SELECT FROM messenger_rooms r WHERE r.connection_id=c.id AND r.kind='direct'
                      AND r.conversation_type='text' AND r.deleted_at IS NULL)")
        .bind(agent).bind(pinned).fetch_all(&mut **tx).await.map_err(|_|STORAGE)?;
    Ok(protocols
        .iter()
        .any(|p| super::PROTOCOLS.iter().any(|protocol| matches_protocol(p, protocol))))
}

#[cfg(test)]
#[path = "../tests/listeners/outgoing/mod.rs"]
pub(crate) mod tests;
