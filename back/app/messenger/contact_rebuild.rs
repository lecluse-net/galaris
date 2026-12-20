//! Offline replay of journaled senders. Never consult a remote directory or
//! treat a display name as an identity. One owner's locks end before the next.
use crate::app::{connection::messenger_agent_senders, contact};
use sqlx::{Acquire, FromRow, PgPool, Postgres, Transaction};
use std::collections::HashSet;

type Tx<'a> = Transaction<'a, Postgres>;
const FAILURE_LIMIT: usize = 100;

#[derive(Default)]
struct Report {
    rows_scanned: usize,
    contacts_synced: usize,
    ai_senders_skipped: usize,
    invalid_senders_skipped: usize,
    journal_rows_linked: i64,
    conversation_rounds_linked: u64,
    output_messages_linked: u64,
    work_items_linked: u64,
    failures: usize,
    reasons: Vec<String>,
}

impl Report {
    fn failed(&mut self, account: i32, protocol: &str, status: u16) {
        self.failures += 1;
        if self.reasons.len() < FAILURE_LIMIT {
            self.reasons.push(format!(
                "connection_id={account} messaging_id={protocol} status={status}"
            ));
        }
    }

    fn finish(mut self) -> Result<(), String> {
        println!(
            "Messenger-contact rebuild: rows={} contacts={} ai_senders={} invalid_senders={} journal_rows_linked={} conversation_rounds_linked={} output_messages_linked={} work_items_linked={} failures={}",
            self.rows_scanned,
            self.contacts_synced,
            self.ai_senders_skipped,
            self.invalid_senders_skipped,
            self.journal_rows_linked,
            self.conversation_rounds_linked,
            self.output_messages_linked,
            self.work_items_linked,
            self.failures
        );
        if self.failures == 0 {
            return Ok(());
        }
        if self.failures > FAILURE_LIMIT {
            self.reasons.truncate(FAILURE_LIMIT - 1);
            self.reasons.push(format!(
                "additional_failures={}",
                self.failures - self.reasons.len()
            ));
        }
        Err(format!(
            "Messenger-contact rebuild failed for: {}",
            self.reasons.join(", ")
        ))
    }
}

/// Contact merges affect visible messages only. Forgetting a contact must
/// also remove references from soft-deleted history.
pub(crate) async fn replace_contact_reference(
    db: &mut sqlx::PgConnection,
    from: uuid::Uuid,
    to: Option<uuid::Uuid>,
) -> Result<u64, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE public.messenger_messages SET contact_memory_item_id=$2
         WHERE contact_memory_item_id=$1 AND ($2::uuid IS NULL OR deleted_at IS NULL)",
    )
    .bind(from)
    .bind(to)
    .execute(db)
    .await?;
    Ok(result.rows_affected())
}

pub(crate) async fn rebuild_contacts(pool: &PgPool) -> Result<(), String> {
    replay(pool)
        .await
        .map_err(|error| crate::core::dbadmin::DbAdminError::from(error).to_string())?
        .finish()
}

async fn replay(pool: &PgPool) -> Result<Report, sqlx::Error> {
    let owners=sqlx::query_scalar::<_,i32>(
        "SELECT DISTINCT c.agent_id FROM public.connections c JOIN public.agents a ON a.id=c.agent_id
         WHERE a.deleted_at IS NULL ORDER BY c.agent_id"
    ).fetch_all(pool).await?;
    let mut report = Report::default();
    for owner in owners {
        let mut tx = pool.begin().await?;
        replay_owner(&mut tx, owner, &mut report).await?;
        tx.commit().await?;
    }
    Ok(report)
}

#[derive(FromRow)]
struct Sender {
    account: i32,
    service: i32,
    configured: Option<String>,
    login_key: Option<String>,
    user_key: Option<String>,
    sender: String,
    name: String,
    local_user: Option<i32>,
    ai: bool,
}

fn protocol(configured: &str) -> Option<&'static str> {
    super::catalogue::protocol(configured).filter(|kind| *kind != "internal")
}

async fn replay_owner(tx: &mut Tx<'_>, owner: i32, report: &mut Report) -> Result<(), sqlx::Error> {
    // Keep ownership, bridge selection and sender mappings stable for this replay.
    sqlx::query(
        "SELECT c.id FROM public.connections c JOIN public.services s ON s.id=c.service_id
       JOIN public.agents a ON a.id=c.agent_id WHERE c.agent_id=$1 AND a.deleted_at IS NULL
       ORDER BY c.id FOR SHARE OF c,s,a",
    )
    .bind(owner)
    .execute(&mut **tx)
    .await?;
    let mut synced = HashSet::new();
    // A non-holdable cursor retains the newest-per-sender snapshot without
    // rereading or sorting the whole journal for every page.
    sqlx::query(include_str!("contact_rebuild/senders.sql"))
        .bind(owner)
        .execute(&mut **tx)
        .await?;
    loop {
        let page = sqlx::query_as::<_, Sender>("FETCH FORWARD 500 FROM contact_senders")
            .fetch_all(&mut **tx)
            .await?;
        if page.is_empty() {
            break;
        }
        report.rows_scanned += page.len();
        let mut valid = Vec::with_capacity(page.len());
        for row in page {
            let Some(kind) = row
                .configured
                .as_deref()
                .and_then(protocol)
                .filter(|_| !row.sender.trim().is_empty() && row.sender.chars().count() <= 512)
            else {
                report.invalid_senders_skipped += 1;
                continue;
            };
            if row.ai {
                report.ai_senders_skipped += 1;
                continue;
            }
            valid.push((kind, row));
        }
        let senders: Vec<_> = valid
            .iter()
            .map(|(kind, row)| {
                let (mapped, role) = if *kind == "nextcloud_talk" {
                    (row.login_key.as_deref(), "login")
                } else {
                    (row.user_key.as_deref(), "user_id")
                };
                let key = mapped.filter(|v| !v.is_empty()).unwrap_or(role);
                (row.service, key, row.sender.as_str())
            })
            .collect();
        let agents = messenger_agent_senders(tx, &senders).await?;
        for ((kind, row), is_agent) in valid.into_iter().zip(agents) {
            if is_agent {
                report.ai_senders_skipped += 1;
                continue;
            }
            let Some(external) = contact::canonical_contact_user_id(kind, &row.sender) else {
                report.invalid_senders_skipped += 1;
                continue;
            };
            let scope = (kind, external);
            if synced.contains(&scope) {
                continue;
            }
            // A rejected sender cannot leave a partial projection or abort other
            // observations. The command still fails after committing valid rows.
            let mut savepoint = tx.begin().await?;
            let contact = match contact::observe_messenger(
                &mut savepoint,
                owner,
                kind,
                &row.sender,
                &row.name,
                row.local_user,
            )
            .await
            {
                Ok(id) => id,
                Err(error) => {
                    savepoint.rollback().await?;
                    report.failed(row.account, kind, error.status().as_u16());
                    continue;
                }
            };
            let count=sqlx::query_scalar::<_,i64>(
                "WITH eligible AS MATERIALIZED (
                    SELECT m.id FROM public.messenger_messages m
                    JOIN public.memory_items item ON item.id=$3 AND item.owner_agent_id=$4
                         AND item.deleted_at IS NULL AND item.managed_source_kind='messenger_contact'
                    WHERE m.connection_id=$1 AND m.direction='inbound' AND m.user_id=$2 AND m.deleted_at IS NULL
                    FOR UPDATE OF m
                 ), linked AS (
                    UPDATE public.messenger_messages m SET contact_memory_item_id=$3 FROM eligible e
                    WHERE m.id=e.id AND m.contact_memory_item_id IS DISTINCT FROM $3
                 ) SELECT count(*) FROM eligible"
            ).bind(row.account).bind(&row.sender).bind(contact).bind(owner).fetch_one(&mut *savepoint).await?;
            if count == 0 {
                savepoint.rollback().await?;
                report.failed(row.account, kind, 409);
                continue;
            }
            savepoint.commit().await?;
            report.journal_rows_linked += count;
            report.contacts_synced += 1;
            synced.insert(scope);
        }
    }
    sqlx::query("CLOSE contact_senders")
        .execute(&mut **tx)
        .await?;
    report.conversation_rounds_linked += sqlx::query(include_str!("contact_rebuild/rounds.sql"))
        .bind(owner)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    report.output_messages_linked += sqlx::query(include_str!("contact_rebuild/outputs.sql"))
        .bind(owner)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    report.work_items_linked += sqlx::query(include_str!("contact_rebuild/work.sql"))
        .bind(owner)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    Ok(())
}

#[cfg(test)]
mod tests;
