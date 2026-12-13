//! Commit-time fencing for known-directory results. This does not claim work,
//! start a scheduler, invoke a model or apply create/enrich decisions.

use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use super::{coordinates, directory, edits, keys, phone_key::NativePhone};

fn observation(value: Value) -> Result<keys::Key, sqlx::Error> {
    serde_json::from_value::<keys::Observation>(value)
        .map_err(|_| sqlx::Error::Protocol("Invalid stored Contact observation".into()))?
        .key(&NativePhone)
        .map_err(|_| sqlx::Error::Protocol("Invalid Contact observation comparison key".into()))
}

pub(super) fn contact_keys(
    contact: &directory::Contact,
    default_region: &str,
) -> Result<std::collections::BTreeSet<keys::Key>, sqlx::Error> {
    let fallback = (!default_region.is_empty()).then_some(default_region);
    keys::contact_keys(&NativePhone, contact, fallback)
        .map_err(|_| sqlx::Error::Protocol("Unqualified Contact coordinate validator".into()))
}

/// Invoked by the owning forget savepoint and directory lock. A malformed
/// active legacy observation fails the entire operation closed, as in Python.
pub(super) async fn cancel_for_forgotten_contact(
    db: &mut PgConnection,
    owner: i32,
    id: Uuid,
) -> Result<(), sqlx::Error> {
    let contact = directory::get(db, owner, id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    let default_region = coordinates::default_country(db).await?;
    let keys = contact_keys(&contact, default_region)?;
    let candidates: Vec<(Uuid, Value)> = sqlx::query_as(
        "SELECT id,coordinate FROM public.contact_discovery_jobs
         WHERE agent_id=$1 AND deleted_at IS NULL AND status IN ('pending','retry','running')
         ORDER BY id FOR UPDATE",
    )
    .bind(owner)
    .fetch_all(&mut *db)
    .await?;
    let mut matching = Vec::new();
    for (candidate, coordinate) in candidates {
        if keys.contains(&observation(coordinate)?) {
            matching.push(candidate);
        }
    }
    sqlx::query(
        "UPDATE public.contact_discovery_jobs SET
             contact_item_id=CASE WHEN contact_item_id=$1 THEN NULL ELSE contact_item_id END,
             status='ignored',
             lease_token=NULL,lease_expires_at=NULL
         WHERE contact_item_id=$1 OR (agent_id=$2 AND id=ANY($3))",
    )
    .bind(id)
    .bind(owner)
    .bind(matching)
    .execute(db)
    .await?;
    Ok(())
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum KnownResult {
    LostLease,
    Retry,
    Existing(Uuid),
}

/// Apply the non-creating `known` decision using the same lock as deletion.
/// Queue status, exact token and server-time expiry are validated *after*
/// waiting for the directory lock. Old inference results never own a write.
pub(crate) async fn complete_recorded_known(
    tx: &mut Transaction<'_, Postgres>,
    job: Uuid,
    token: Uuid,
) -> Result<KnownResult, sqlx::Error> {
    let Some(owner) = sqlx::query_scalar::<_, i32>(
        "SELECT agent_id FROM public.contact_discovery_jobs WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(job)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(KnownResult::LostLease);
    };
    edits::lock_directory(tx, owner).await?;
    let Some(coordinate) = sqlx::query_scalar::<_, Value>(
        "SELECT coordinate FROM public.contact_discovery_jobs
         WHERE id=$1 AND agent_id=$2 AND deleted_at IS NULL AND status='running'
           AND lease_token=$3 AND lease_expires_at>clock_timestamp() AND prepared->>'action'='known'
         FOR UPDATE",
    )
    .bind(job)
    .bind(owner)
    .bind(token)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(KnownResult::LostLease);
    };

    let value: Option<String> = sqlx::query_scalar::<_, Option<String>>(
        "SELECT value FROM public.params WHERE name='CONTACT_CAPTURE_ENABLED' FOR SHARE",
    )
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    let enabled = match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
        None | Some("true" | "1" | "yes" | "on" | "t" | "y") => true,
        Some("false" | "0" | "no" | "off" | "f" | "n") => false,
        Some(_) => {
            return Err(sqlx::Error::Protocol(
                "Invalid Contact capture setting".into(),
            ));
        }
    };
    let target = if enabled {
        let key = observation(coordinate)?;
        let default = coordinates::default_country(tx).await?;
        match_directory(tx, owner, key, default).await?
    } else {
        None
    };
    sqlx::query(
        "UPDATE public.contact_discovery_jobs SET status=$2,lease_token=NULL,lease_expires_at=NULL,
             contact_item_id=CASE WHEN $4 THEN $3 ELSE contact_item_id END,
             prepared=CASE WHEN $4 AND $3 IS NULL THEN NULL ELSE prepared END,
             last_error=CASE WHEN $4 THEN NULL ELSE last_error END
         WHERE id=$1",
    )
    .bind(job)
    .bind(if target.is_some() { "success" } else { "retry" })
    .bind(target)
    .bind(enabled)
    .execute(&mut **tx)
    .await?;
    Ok(target.map_or(KnownResult::Retry, KnownResult::Existing))
}

async fn match_directory(
    db: &mut PgConnection,
    owner: i32,
    key: keys::Key,
    default_region: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    let mut offset = 0;
    loop {
        let page = directory::list(db, owner, "", 500, offset).await?;
        for contact in page.items {
            if contact_keys(&contact, default_region)?.contains(&key) {
                return Ok(Some(contact.memory_item_id));
            }
        }
        if !page.has_more {
            return Ok(None);
        }
        offset += 500;
    }
}
