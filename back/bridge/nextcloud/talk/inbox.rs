//! Commit a Talk page and its checkpoint together. Room discovery
//! starts at the latest message on first use and resumes the saved cursor
//! after a restart. Opening history never moves the live checkpoint.
use super::*;
use futures_util::{StreamExt, stream};
use std::time::Duration;
use sqlx::PgPool;

pub(crate) trait Receiver: Account {
    fn current(&self, tx: &mut Tx<'_>) -> impl Future<Output=bool> + Send;
    fn record(&self, tx: &mut Tx<'_>, token: &str, group: bool, recipient: &str,
        item: &history::Message, parent: Option<&str>, observed_at: chrono::DateTime<chrono::Utc>,
    ) -> impl Future<Output=Result<(Uuid,bool),Error>> + Send;
    fn admit(&self, tx: &mut Tx<'_>, source: Uuid) -> impl Future<Output=Result<(),Error>> + Send;
}

pub(crate) const INTERVAL: &str = "MESSENGER_NEXTCLOUD_TALK_ROOM_DISCOVERY_INTERVAL";
pub(crate) const POLL: Duration = Duration::from_secs(5);

/// Historical archives can predate the first live checkpoint. Once present,
/// the receiving account must match even when a new login reuses a DAV id.
pub(crate) fn archive_matches(saved: Option<&str>, base: &str, login: &str) -> bool {
    saved.is_none_or(|value| identity(base.trim().trim_end_matches('/'), login) == value)
}

fn identity(base: &str, bot: &str) -> String {
    hex::encode(Sha256::digest(json!([base, bot]).to_string()))
}

pub(crate) async fn bound(
    tx: &mut Tx<'_>,
    scope: i32,
    base: &str,
    bot: &str,
) -> Result<bool, sqlx::Error> {
    journal::bound(tx, scope, &identity(base, bot)).await
}

pub(crate) async fn synchronize(pool: &PgPool, account: &impl Receiver) -> Result<(), Error> {
    let bot = account.value("login").ok_or(DENIED)?;
    let id = identity(account.base(), &bot);
    let scope = account.connection_id();
    let previous = journal::checkpoint(pool, scope).await?;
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
        let Some(is_group) = group(room) else {
            continue;
        };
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
        // Existing checkpoints only tracked direct rooms. Establish a baseline
        // for pre-existing group history before admitting live group events.
        let first_group_sync = is_group && previous.as_ref().is_none_or(|v| v["groups"] != true);
        if previous.is_none() || prior == Some(&Value::Null) || first_group_sync {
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
                active.push((token, prior.and_then(number), is_group));
            }
        }
    }
    let snapshot = json!({"account":id,"rooms":checkpoints,"groups":true});
    if previous.as_ref() != Some(&snapshot) {
        let mut tx = pool.begin().await?;
        if !account.current(&mut tx).await {
            return Err(DENIED);
        }
        if !journal::reconcile_rooms(&mut tx, scope, previous.as_ref(), &snapshot).await? {
            return Err(Error::Conflict);
        }
        tx.commit().await?;
    }
    let bot = bot.as_str();
    let id = id.as_str();
    stream::iter(active)
        .for_each_concurrent(None, |(token, after, is_group)| async move {
            if receive(pool, account, bot, id, token, after, is_group)
                .await
                .is_err()
            {
                tracing::warn!(
                    connection_id = scope,
                    "Talk room synchronization deferred"
                );
            }
        })
        .await;
    Ok(())
}

async fn receive(
    pool: &PgPool,
    account: &impl Receiver,
    bot: &str,
    identity: &str,
    token: &str,
    after: Option<u64>,
    is_group: bool,
) -> Result<(), Error> {
    let scope = account.connection_id();
    let rows = page(account, token, after).await?;
    let cursor = rows.last().and_then(|row| number(&row["id"])).unwrap_or(0);
    if after.is_some_and(|prior| prior >= cursor) {
        return Ok(());
    }
    let members = participants(account, token, bot, is_group)
        .await
        .ok_or(DENIED)?;
    let mut tx = pool.begin().await?;
    if !account.current(&mut tx).await {
        return Err(DENIED);
    }
    let cursor = i64::try_from(cursor).map_err(|_| DENIED)?;
    if !journal::advance(&mut tx, scope, token, identity, after, cursor).await? {
        return Err(Error::Conflict);
    }
    for row in rows {
        let remote = number(&row["id"]).ok_or(DENIED)?;
        let Some(sender) = row["actorId"].as_str() else {
            continue;
        };
        if remote <= after.unwrap_or(0)
            || (!row["actorType"].is_null() && row["actorType"] != "users")
            || !members.contains(sender)
        {
            continue;
        }
        let Some(item) =
            history::message(&row).filter(|m| !m.files.is_empty() || !m.text.trim().is_empty())
        else {
            continue;
        };
        let observed_at =
            chrono::DateTime::from_timestamp(item.timestamp, 0).unwrap_or_else(chrono::Utc::now);
        let parent = number(&row["parent"]["id"])
            .filter(|&p| p != 0 && p != remote)
            .map(|p| p.to_string());
        let (source, inserted) = account.record(
            &mut tx, token, is_group, bot, &item, parent.as_deref(), observed_at,
        ).await?;
        if (inserted
            || journal::observe_import(&mut tx, scope, source, parent.as_deref(), &item.text)
                .await?)
            && !item.text.trim().is_empty()
        {
            account.admit(&mut tx, source).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}
