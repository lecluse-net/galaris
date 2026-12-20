//! One-use consent bound to the last human input of a live text round.
use super::*;
use crate::{
    app::{
        conversation::inference::{RoundClaim, authorize_native_round_subscription},
        harness::contracts::InferenceError,
    },
    core::params::crypto::Encryption,
};

const STORAGE: InferenceError = InferenceError::Storage;
const DISCONNECTED: InferenceError =
    InferenceError::Unavailable("The original desktop tab is disconnected.");

async fn source(
    tx: &mut Tx<'_>,
    claim: &RoundClaim,
) -> Result<(Uuid, Uuid, String), InferenceError> {
    let user = authorize_native_round_subscription(tx, claim)
        .await?
        .ok_or(InferenceError::Forbidden)?
        .requester();
    // Select the latest input before checking its source. A browser reply must
    // never fall back to a desktop tab from a prior message.
    sqlx::query_as(
        "SELECT s.id,r.room_id,left(coalesce(nullif(trim(concat_ws(' ',a.first_name,a.last_name)),''),a.code),255)
         FROM conversation_rounds r
         JOIN agents a ON a.id=$3 AND a.deleted_at IS NULL
         JOIN messenger_messages m ON m.id=(SELECT message_id FROM conversation_round_messages
             WHERE round_id=r.id AND role='input' AND consumed_at IS NULL ORDER BY sequence DESC,message_id DESC LIMIT 1)
         JOIN chat_desktop_screen_sessions s ON s.id::text=m.metadata->>'chat_desktop_screen_source'
             AND s.user_id=$2 AND s.expires_at>clock_timestamp()
         JOIN user_refresh_sessions f ON f.family_id=s.web_family AND f.user_id=s.user_id
             AND f.revoked_at IS NULL AND f.expires_at>clock_timestamp()
         WHERE r.id=$1 AND r.delivery_state='PENDING' AND NOT r.effect_started
           AND m.requester_user_id=$2 AND m.metadata->'sender_is_ai'='false'::jsonb
           AND NOT (m.metadata ?| ARRAY['work_requested','task_requested'])
         FOR SHARE OF s,f,a")
        .bind(claim.round_id).bind(user).bind(claim.agent_id)
        .fetch_optional(&mut **tx).await.map_err(|_|STORAGE)?.ok_or(DISCONNECTED)
}

#[cfg(test)]
pub(crate) async fn begin(
    pool: &PgPool,
    claim: &RoundClaim,
    reason: &str,
) -> Result<Uuid, InferenceError> {
    let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
    let id = begin_in(&mut tx, claim, reason).await?;
    tx.commit().await.map_err(|_| STORAGE)?;
    Ok(id)
}

pub(crate) async fn begin_in(
    tx: &mut Tx<'_>,
    claim: &RoundClaim,
    reason: &str,
) -> Result<Uuid, InferenceError> {
    if reason.trim().is_empty() || reason.chars().count() > 400 || reason.contains('\0') {
        return Err(InferenceError::InvalidRequest(
            "Explain the screenshot request in 1 to 400 characters.",
        ));
    }
    let (tab, room, label) = source(tx, claim).await?;
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO chat_desktop_screen_requests
        (id,session_id,round_id,room_id,agent_label,reason,expires_at)
        VALUES($1,$2,$3,$4,$5,$6,clock_timestamp()+interval '50 seconds')",
    )
    .bind(id)
    .bind(tab)
    .bind(claim.round_id)
    .bind(room)
    .bind(label)
    .bind(reason)
    .execute(&mut **tx)
    .await
    .map_err(|_| STORAGE)?;
    wake(tx).await.map_err(|_| STORAGE)?;
    Ok(id)
}

pub(crate) async fn cancel(
    pool: &PgPool,
    claim: &RoundClaim,
    id: Uuid,
) -> Result<(), InferenceError> {
    let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
    let deleted = sqlx::query("DELETE FROM chat_desktop_screen_requests WHERE id=$1 AND round_id=$2")
        .bind(id)
        .bind(claim.round_id)
        .execute(&mut *tx)
        .await
        .map_err(|_| STORAGE)?;
    if deleted.rows_affected() != 0 {
        wake(&mut tx).await.map_err(|_| STORAGE)?;
    }
    tx.commit().await.map_err(|_| STORAGE)
}

pub(crate) async fn take(
    pool: &PgPool,
    claim: &RoundClaim,
    id: Uuid,
    encryption: &Encryption,
) -> Result<Option<Vec<u8>>, InferenceError> {
    let mut tx = pool.begin().await.map_err(|_| STORAGE)?;
    let (tab, room, _) = source(&mut tx, claim).await?;
    let (outcome, cipher): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT outcome,image_ciphertext FROM chat_desktop_screen_requests
         WHERE id=$1 AND session_id=$2 AND round_id=$3 AND room_id=$4
           AND expires_at>clock_timestamp() FOR UPDATE",
    )
    .bind(id)
    .bind(tab)
    .bind(claim.round_id)
    .bind(room)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| STORAGE)?
    .ok_or(InferenceError::Unavailable(EXPIRED))?;
    let Some(status) = outcome else {
        return Ok(None);
    };
    sqlx::query("DELETE FROM chat_desktop_screen_requests WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|_| STORAGE)?;
    tx.commit().await.map_err(|_| STORAGE)?;
    if status != "approved" {
        return Err(InferenceError::Unavailable(DECLINED));
    }
    let encoded = encryption
        .decrypt(&cipher.ok_or(STORAGE)?)
        .map_err(|_| STORAGE)?;
    let image = STANDARD.decode(encoded).map_err(|_| STORAGE)?;
    if image.len() > LIMIT {
        return Err(STORAGE);
    }
    Ok(Some(image))
}

pub(crate) async fn eligible(tx: &mut Tx<'_>, claim: &RoundClaim) -> Result<(), InferenceError> {
    match source(tx, claim).await {
        Ok(_) => Ok(()),
        Err(InferenceError::Unavailable(_)) => Err(InferenceError::Forbidden),
        Err(e) => Err(e),
    }
}

pub(crate) async fn control(
    tx: &mut Tx<'_>, claim: &RoundClaim, user: i32, key: &Encryption,
) -> Result<Option<crate::app::services::external_mcp::desktop::Grant>, InferenceError> {
    let (tab, room, _) = match source(tx, claim).await {
        Ok(current) => current,
        Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => return Ok(None),
        Err(error) => return Err(error),
    };
    bound_control(tx, key, tab, user, room, claim.agent_id).await
}

pub(super) async fn bound_control(
    tx: &mut Tx<'_>, key: &Encryption, tab: Uuid, user: i32, room: Uuid, agent: i32,
) -> Result<Option<crate::app::services::external_mcp::desktop::Grant>, InferenceError> {
    let Some(stored) = sqlx::query_scalar::<_, String>(
        "SELECT control_binding FROM chat_desktop_screen_sessions WHERE id=$1 AND user_id=$2
         AND control_binding IS NOT NULL AND expires_at>clock_timestamp() FOR SHARE",
    ).bind(tab).bind(user).fetch_optional(&mut **tx).await.map_err(|_| STORAGE)?
    else { return Ok(None) };
    if native_history::direct_room_agent(tx, room, user).await.map_err(|_| STORAGE)? != Some(agent) {
        return Ok(None);
    }
    let grant = crate::app::services::external_mcp::desktop::resolve(
        tx, key, agent, user, room, tab, None,
    ).await.map_err(|_| STORAGE)?;
    Ok(grant.filter(|g| hex::encode(Sha256::digest(g.binding().0)) == stored))
}

pub(crate) const DECLINED: &str = "The desktop did not authorize a screenshot.";
pub(crate) const EXPIRED: &str = "The screenshot request expired.";

fn result(uri: String) -> serde_json::Value {
    serde_json::json!({"uri":uri,"name":"screenshot.jpg","media_type":"image/jpeg"})
}

#[cfg(target_os = "linux")]
pub(crate) async fn publish(
    tx: &mut Tx<'_>,
    agent_id: i32,
    id: Uuid,
    content: Vec<u8>,
) -> Result<serde_json::Value, InferenceError> {
    use crate::app::file_share::managed;
    let root = crate::core::storage::configured_file_root().ok_or(STORAGE)?;
    let uri = managed::create(
        tx,
        &root,
        managed::Create {
            id,
            agent_id,
            name: "screenshot.jpg",
            media_type: "image/jpeg",
            content,
        },
    )
    .await
    .map_err(|_| STORAGE)?;
    Ok(result(uri))
}

#[cfg(target_os = "linux")]
pub(crate) async fn verify_result(
    tx: &mut Tx<'_>,
    agent: i32,
    id: Uuid,
    value: &serde_json::Value,
) -> Result<(), InferenceError> {
    if matches!(value.as_str(), Some(DECLINED | EXPIRED)) {
        return Ok(());
    }
    if value != &result(format!("file://{id}")) {
        return Err(InferenceError::Forbidden);
    }
    let metadata = crate::app::file_share::managed_metadata(tx, agent, &[id])
        .await
        .map_err(|_| STORAGE)?;
    metadata
        .get(&id)
        .is_some_and(|(name, mime, size)| {
            name == "screenshot.jpg" && mime == "image/jpeg" && *size <= LIMIT as u64
        })
        .then_some(())
        .ok_or(InferenceError::Forbidden)
}
