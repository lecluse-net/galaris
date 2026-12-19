//! Commit a private Talk page and its checkpoint together. Room discovery
//! starts at the latest message on first use and resumes the saved cursor
//! after a restart. Opening history never moves the live checkpoint.
use super::*;
use crate::app::{
    connection::messenger_account::matches_protocol,
    conversation::external_text_admission::admit_observed_text,
    messenger::external_ingress::{ObservedText, RoomKind, push},
};
use futures_util::{StreamExt, stream};
use std::time::Duration;
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

const POLL: Duration = Duration::from_secs(5);

/// Historical archives can predate the first live checkpoint. Once present,
/// the receiving account must match even when a new login reuses a DAV id.
pub(crate) fn archive_matches(saved: Option<&str>, base: &str, login: &str) -> bool {
    saved.is_none_or(|value| identity(base.trim().trim_end_matches('/'), login) == value)
}

fn identity(base: &str, bot: &str) -> String {
    hex::encode(Sha256::digest(json!([base, bot]).to_string()))
}

pub(super) async fn bound(
    tx: &mut Tx<'_>,
    scope: Scope,
    base: &str,
    bot: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM messenger_listener_state
         WHERE connection_id=$1 AND protocol_cursors#>>'{talk_live,account}'=$2)",
    )
    .bind(scope.connection_id)
    .bind(identity(base, bot))
    .fetch_one(&mut **tx)
    .await
}

pub(crate) async fn serve(state: AppState, shutdown: CancellationToken) {
    tokio::select! {
        biased;
        _ = shutdown.cancelled() => {}
        _ = supervise(&state) => {}
    }
}

async fn supervise(state: &AppState) {
    let mut discovery = crate::app::signals::LISTENERS.clock(POLL);
    let mut accounts: Vec<Scope> = Vec::new();
    let mut next_poll = Instant::now();
    loop {
        tokio::select! {
            _ = discovery.tick() => match discover(state).await {
                Ok(found) => {
                    accounts = found;
                    discovery.scanned(false);
                }
                Err(error) => {
                    accounts.clear();
                    discovery.retry();
                    tracing::warn!(%error, "Talk account discovery failed");
                }
            },
            _ = sleep_until(next_poll), if !accounts.is_empty() => {}
        }
        // Configuration changes must not accelerate remote polling. Reload
        // credentials and permissions for every poll, even for known scopes.
        if accounts.is_empty() || Instant::now() < next_poll {
            continue;
        }
        stream::iter(accounts.iter().copied())
            .for_each_concurrent(4, |scope| async move {
                if let Some(account) = Account::load(state, scope).await
                    && synchronize(state, &account).await.is_err()
                {
                    tracing::warn!(connection_id = scope.connection_id, "Talk inbox synchronization deferred");
                }
            })
            .await;
        next_poll = Instant::now() + POLL;
    }
}

async fn discover(state: &AppState) -> Result<Vec<Scope>, sqlx::Error> {
    let accounts=sqlx::query_as::<_,(i32,i32,i32,String)>("SELECT c.id,c.service_id,c.agent_id,s.messenger_config->>'service'
        FROM connections c JOIN services s ON s.id=c.service_id
        JOIN agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
        WHERE c.active AND s.messenger_config->>'service' IS NOT NULL
          AND EXISTS(SELECT FROM params WHERE name='MESSENGER_ENABLED_CHANNELS' AND value LIKE '%nextcloud_talk%')")
        .fetch_all(&state.pool).await?;
    let protocol = "nextcloud_talk";
    Ok(accounts
        .into_iter()
        .filter_map(|(connection_id, service_id, agent_id, configured)| {
            matches_protocol(&configured, protocol).then_some(Scope {
                connection_id,
                service_id,
                agent_id,
                protocol,
            })
        })
        .collect())
}

async fn synchronize(state: &AppState, account: &Account) -> Result<(), DeliveryError> {
    let bot = account.value("login").ok_or(DENIED)?;
    let id = identity(&account.base, &bot);
    let scope = account.scope();
    let previous: Option<Value> = sqlx::query_scalar::<_, Option<Value>>(
        "SELECT protocol_cursors->'talk_live' FROM messenger_listener_state WHERE connection_id=$1",
    )
    .bind(scope.connection_id)
    .fetch_optional(&state.pool)
    .await?
    .flatten();
    if let Some(ref saved) = previous
        && saved["account"] != id
    {
        return Err(DENIED);
    }
    let list = data(request(account, Method::GET, "v4/room").ok_or(DENIED)?)
        .await
        .ok_or(DENIED)?;
    let rooms = list.as_array().ok_or(DENIED)?;
    let mut checkpoints = json!({});
    let mut active = Vec::new();
    for room in rooms {
        if room["type"] != 1 {
            continue;
        }
        let Some(token) = room["token"].as_str().filter(|s| valid_token(s)) else {
            continue;
        };
        if room["actorId"].as_str().is_some_and(|s| s != bot) {
            continue;
        }
        if room["isArchived"] == true {
            checkpoints[token] = Value::Null;
            continue;
        }
        let latest = number(&room["lastMessage"]["id"]);
        let prior = previous.as_ref().and_then(|v| v["rooms"].get(token));
        if previous.is_none() || prior == Some(&Value::Null) {
            let baseline = match latest {
                Some(n) => n,
                None => page(account, token, None)
                    .await?
                    .last()
                    .and_then(|v| number(&v["id"]))
                    .unwrap_or(0),
            };
            checkpoints[token] = json!(baseline);
        } else {
            if let Some(prior) = prior {
                checkpoints[token] = prior.clone();
            }
            if latest.is_none() || prior.and_then(number) != latest {
                active.push((token, prior.and_then(number)));
            }
        }
    }
    let snapshot = json!({"account":id,"rooms":checkpoints});
    if previous.as_ref() != Some(&snapshot) {
        let mut tx = state.pool.begin().await?;
        if !account.current(&mut tx).await {
            return Err(DENIED);
        }
        let changed=sqlx::query("INSERT INTO messenger_listener_state AS s(connection_id,platform,protocol_cursors,available)
            VALUES($1,'nextcloud_talk',jsonb_build_object('talk_live',$2::jsonb),true)
            ON CONFLICT(connection_id) DO UPDATE SET protocol_cursors=s.protocol_cursors||excluded.protocol_cursors,
            updated_at=clock_timestamp(),available=true
            WHERE s.protocol_cursors->'talk_live' IS NOT DISTINCT FROM $3::jsonb")
            .bind(scope.connection_id).bind(&snapshot).bind(&previous).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Err(DeliveryError::Conflict);
        }
        tx.commit().await?;
    }
    let bot = bot.as_str();
    let id = id.as_str();
    stream::iter(active)
        .for_each_concurrent(4, |(token, after)| async move {
            if receive(state, account, bot, id, token, after)
                .await
                .is_err()
            {
                tracing::warn!(
                    connection_id = scope.connection_id,
                    "Talk room synchronization deferred"
                );
            }
        })
        .await;
    Ok(())
}

async fn receive(
    state: &AppState,
    account: &Account,
    bot: &str,
    identity: &str,
    token: &str,
    after: Option<u64>,
) -> Result<(), DeliveryError> {
    let scope = account.scope();
    let rows = page(account, token, after).await?;
    let cursor = rows.last().and_then(|row| number(&row["id"])).unwrap_or(0);
    if after.is_some_and(|prior| prior >= cursor) {
        return Ok(());
    }
    let sender = peer(account, token, bot).await.ok_or(DENIED)?;
    let mut tx = state.pool.begin().await?;
    if !account.current(&mut tx).await {
        return Err(DENIED);
    }
    let updated=sqlx::query("UPDATE messenger_listener_state SET protocol_cursors=jsonb_set(
        protocol_cursors,ARRAY['talk_live','rooms',$2::text],to_jsonb($3::bigint)),last_event_at=clock_timestamp(),
        updated_at=clock_timestamp(),available=true
        WHERE connection_id=$1 AND protocol_cursors#>>'{talk_live,account}'=$4
          AND protocol_cursors#>ARRAY['talk_live','rooms',$2::text] IS NOT DISTINCT FROM $5::jsonb")
        .bind(scope.connection_id).bind(token).bind(i64::try_from(cursor).map_err(|_|DENIED)?)
        .bind(identity).bind(after.map(|n|json!(n))).execute(&mut *tx).await?;
    if updated.rows_affected() != 1 {
        return Err(DeliveryError::Conflict);
    }
    for row in rows {
        let remote = number(&row["id"]).ok_or(DENIED)?;
        if remote <= after.unwrap_or(0) || row["actorType"] != "users" || row["actorId"] != sender {
            continue;
        }
        let Some(item) =
            history::message(&row).filter(|m| !m.files.is_empty() || !m.text.trim().is_empty())
        else {
            continue;
        };
        let Some(observed_at) = chrono::DateTime::from_timestamp(item.timestamp, 0) else {
            continue;
        };
        let parent = number(&row["parent"]["id"])
            .filter(|&p| p > 0 && p < remote)
            .map(|p| p.to_string());
        // A Goal can be waiting for its provider receipt. Retry the page once
        // the prompt and its remote id have been committed together.
        if parent.is_some()
            && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM messenger_interactions i
            JOIN messenger_rooms r ON i.room_id=r.id::text AND i.connection_id=r.connection_id
            WHERE i.connection_id=$1 AND r.external_id=$2 AND i.user_id=$3 AND i.status='PENDING'
            AND i.expires_at>clock_timestamp() AND i.metadata ? 'nextcloud_talk_delivery')",
            )
            .bind(scope.connection_id)
            .bind(token)
            .bind(&sender)
            .fetch_one(&mut *tx)
            .await?
        {
            return Err(DeliveryError::Conflict);
        }
        let source = push::record_files(
            &mut tx,
            scope,
            ObservedText {
                remote_id: &item.id,
                room_id: token,
                room_label: &item.label,
                room_kind: RoomKind::Direct,
                sender_id: &sender,
                sender_label: &item.label,
                sender_profile: &Value::Null,
                recipient_id: bot,
                recipient_label: "",
                text: &item.text,
                reply_to: parent.as_deref(),
                observed_at,
            },
            &item.files,
        )
        .await?;
        // A concurrent passive import may have inserted the same provider ID.
        let matched=sqlx::query("UPDATE messenger_messages SET reply_to=$2,metadata=metadata||jsonb_build_object('rust_external_observation',true)
            WHERE id=$1 AND text=$3 AND (reply_to IS NULL OR reply_to IS NOT DISTINCT FROM $2)
            AND status='received' AND deleted_at IS NULL AND NOT metadata ? 'native_goal_reply'")
            .bind(source).bind(parent).bind(&item.text).execute(&mut *tx).await?;
        // Keep file-only messages and captions out of the text-only worker.
        if matched.rows_affected() == 1 && item.files.is_empty()
            && !push::has_media(&mut tx, scope, source).await?
        {
            admit_observed_text(&mut tx, scope, source).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}
