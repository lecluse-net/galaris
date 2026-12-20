//! Refresh only a previously viewed inbox. No session is impersonated and
//! the scheduler has no authority to read a delegated mailbox or run a Work.
use super::{Account, Actor, ApiError, AppState, accounts::Owner, cache, json};
use crate::{app::connection::runtime, core::{authorize, health::rollout}};
use sqlx::{PgConnection, Postgres, Transaction};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub(super) async fn viewed(
    db: &mut PgConnection, id: i32, actor: &Actor, owner: Owner, account: &Account,
) -> Result<(), sqlx::Error> {
    let agent = match owner { Owner::Agent(agent) => Some(agent), Owner::User(_) => None };
    // Avoid a write and index churn on every heartbeat. A foreground read
    // defers the next job, so the two loops never poll a busy inbox together.
    sqlx::query("INSERT INTO mail_sync_targets AS target
        (connection_id,user_id,role_id,agent_id,fingerprint,last_viewed,next_check)
        SELECT $1,$2,$3,$4,$5,now(),now()+interval '15 minutes'
        WHERE NOT EXISTS (SELECT FROM mail_sync_targets WHERE connection_id=$1
            AND user_id=$2 AND role_id IS NOT DISTINCT FROM $3 AND agent_id IS NOT DISTINCT FROM $4
            AND fingerprint=$5 AND last_viewed > now()-interval '5 minutes')
        ON CONFLICT(connection_id) DO UPDATE SET user_id=$2,role_id=$3,agent_id=$4,
        fingerprint=$5,last_viewed=now(),next_check=excluded.next_check,failures=0")
        .bind(id).bind(actor.user.id).bind(actor.role_id).bind(agent)
        .bind(account.fingerprint.as_slice()).execute(db).await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Target {
    connection_id: i32,
    user_id: i32,
    role_id: Option<i32>,
    agent_id: Option<i32>,
    fingerprint: Vec<u8>,
    last_viewed: chrono::DateTime<chrono::Utc>,
}

impl Target {
    async fn resolve(&self, tx: &mut Transaction<'_, Postgres>, state: &AppState) -> Result<Option<Account>, ApiError> {
        let grants = authorize::lock_granted_codes_in(tx, self.user_id, self.role_id,
            &["MAIL_ACCESS", "MAIL_EDIT", "AGENT_MANAGE_ALL"]).await?;
        if !grants.contains("MAIL_ACCESS") && !grants.contains("MAIL_EDIT") { return Ok(None) }
        let Some((service, protocol, values)) = runtime::scheduled_mail_account(
            tx, self.connection_id, self.user_id, self.agent_id, grants.contains("AGENT_MANAGE_ALL"),
        ).await? else { return Ok(None) };
        let Some(key) = state.encryption.as_deref() else { return Ok(None) };
        Ok(Account::configured(service, &protocol, &values, key)
            .filter(|a| a.fingerprint.as_slice() == self.fingerprint.as_slice()
                && (a.allowed.is_empty() || a.allowed.iter().any(|name| name == "INBOX"))))
    }

    async fn refresh(&self, state: &AppState) -> Result<bool, ApiError> {
        let mut tx = state.pool.begin().await?;
        let Some(account) = self.resolve(&mut tx, state).await? else { return Ok(false) };
        let owner = self.agent_id.map_or(Owner::User(self.user_id), Owner::Agent);
        let id = self.connection_id;
        let filters = json!({"mailbox":"INBOX","limit":50,"cursor":null,"subject":"",
            "text":"","from_address":"","to_address":"","since":null,"before":null,
            "flagged":null,"unread":null,"has_attachments":null});
        let mut snapshot = cache::Snapshot::lookup(&mut tx, state, id, &account, owner,
            "page", &json!([filters,true]), Some("INBOX")).await?;
        tx.commit().await?;
        if snapshot.fresh(300) { return Ok(true) }
        let before = snapshot.data.as_ref().and_then(cache::page_identity);
        let page = account.search(filters, true, snapshot.data.take()).await?;
        let mut tx = state.pool.begin().await?;
        if self.resolve(&mut tx, state).await?.as_ref() != Some(&account) { return Ok(false) }
        if snapshot.publish(&mut tx, &page).await? && before != cache::page_identity(&page) {
            snapshot.changed(&mut tx).await?;
        }
        tx.commit().await?;
        Ok(true)
    }
}

// One worker, one page at a time. Claim in a single short statement. An
// interrupted refresh becomes eligible again without keeping a lock over IMAP.
pub(in crate::bridge::mail) async fn next(state: &AppState) -> Result<bool, sqlx::Error> {
    let target: Option<Target> = sqlx::query_as("UPDATE mail_sync_targets SET next_check=now()+interval '5 minutes'
        WHERE connection_id=(SELECT connection_id FROM mail_sync_targets WHERE next_check<=now()
            ORDER BY next_check LIMIT 1 FOR UPDATE SKIP LOCKED)
        RETURNING connection_id,user_id,role_id,agent_id,fingerprint,last_viewed")
        .fetch_optional(&state.pool).await?;
    let Some(target) = target else { return Ok(false) };
    let result = target.refresh(state).await;
    if matches!(result, Ok(false)) {
        sqlx::query("DELETE FROM mail_sync_targets WHERE connection_id=$1 AND last_viewed=$2")
            .bind(target.connection_id).bind(target.last_viewed).execute(&state.pool).await?;
    } else {
        if result.is_err() { tracing::warn!("Inbox refresh deferred after failure"); }
        sqlx::query("UPDATE mail_sync_targets SET
            failures=CASE WHEN $3 THEN least(failures+1,5) ELSE 0 END,
            next_check=now()+greatest(
                CASE WHEN last_viewed < now()-interval '3 days' THEN interval '6 hours'
                     WHEN last_viewed < now()-interval '1 day' THEN interval '1 hour'
                     ELSE interval '15 minutes' END,
                CASE WHEN $3 THEN interval '15 minutes' * (1 << failures) ELSE interval '0 seconds' END)
            WHERE connection_id=$1 AND last_viewed=$2")
            .bind(target.connection_id).bind(target.last_viewed).bind(result.is_err())
            .execute(&state.pool).await?;
    }
    Ok(true)
}

pub(crate) async fn serve(state: AppState, shutdown: CancellationToken) {
    if state.encryption.is_none() { return }
    let mut wait = Duration::from_secs(30);
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = tokio::time::sleep(wait) => {}
        }
        let Some(_permit) = rollout::enter() else { continue };
        wait = tokio::select! {
            _ = shutdown.cancelled() => return,
            result = next(&state) => match result {
                Ok(true) => Duration::from_secs(2),
                Ok(false) => Duration::from_secs(60),
                Err(_) => {
                    tracing::warn!("Inbox schedule unavailable");
                    Duration::from_secs(60)
                }
            }
        };
    }
}
