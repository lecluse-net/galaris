//! Commit-time fencing for known-directory results. This does not claim work,
//! start a scheduler, invoke a model or apply create/enrich decisions.

use futures_util::TryStreamExt;
use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;
use crate::core::params;

use super::{coordinates, directory, keys, phone_key::NativePhone};

pub(super) const ENABLED: &str = "CONTACT_CAPTURE_ENABLED";
const SETTINGS: &[&str] = &[ENABLED, coordinates::LOCALIZATION];

pub(super) fn capture_enabled(value: Option<&str>) -> Result<bool, sqlx::Error> {
    params::normalized_runtime_value(ENABLED, value)
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| sqlx::Error::Protocol("Invalid Contact capture setting".into()))
}

fn region(values: &std::collections::BTreeMap<String, Option<String>>) -> Result<Option<&'static str>, sqlx::Error> {
    Ok(capture_enabled(values.get(ENABLED).and_then(Option::as_deref))?
        .then(|| coordinates::configured_country(values)))
}

/// Disabled capture and enabled capture without a country are distinct.
pub(super) async fn capture_region(db: &mut PgConnection) -> Result<Option<&'static str>, sqlx::Error> {
    region(&params::stored_values_in(db, SETTINGS).await?)
}

pub(super) async fn lock_capture_region(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<Option<&'static str>, sqlx::Error> {
    region(&params::lock_stored_values(tx, SETTINGS).await?)
}

fn observation(value: Value) -> Result<keys::Key, sqlx::Error> {
    serde_json::from_value::<keys::Observation>(value)
        .map_err(|_| sqlx::Error::Protocol("Invalid stored Contact observation".into()))?
        .key(&NativePhone)
        .map_err(|_| sqlx::Error::Protocol("Invalid Contact observation comparison key".into()))
}

pub(super) fn contact_keys(
    contact: &directory::Card,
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
    let contact = directory::selected_cards(db, owner, &[id])
        .await?.pop()
        .ok_or(sqlx::Error::RowNotFound)?;
    let default_region = coordinates::default_country(db).await?;
    let keys = contact_keys(&contact, default_region)?;
    let mut candidates = sqlx::query_as::<_, (Uuid, Value)>(
        "SELECT id,coordinate FROM public.contact_discovery_jobs
         WHERE agent_id=$1 AND deleted_at IS NULL AND status IN ('pending','retry','running')
         ORDER BY id FOR UPDATE",
    )
    .bind(owner)
    .fetch(&mut *db);
    let mut matching = Vec::new();
    while let Some((candidate, coordinate)) = candidates.try_next().await? {
        if keys.contains(&observation(coordinate)?) {
            matching.push(candidate);
        }
    }
    drop(candidates);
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

/// The worker holds both the directory and live job locks. Re-evaluate the
/// coordinate against current settings before committing a known match.
pub(super) async fn complete_known(
    tx: &mut Transaction<'_, Postgres>,
    owner: i32,
    job: Uuid,
    coordinate: Value,
) -> Result<Option<Uuid>, sqlx::Error> {
    let region = lock_capture_region(tx).await?;
    let target = if let Some(default) = region {
        let key = observation(coordinate)?;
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
    .bind(region.is_some())
    .execute(&mut **tx)
    .await?;
    Ok(target)
}

pub(super) async fn match_directory(
    db: &mut PgConnection,
    owner: i32,
    key: keys::Key,
    default_region: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    let mut scan = directory::scan(owner);
    while let Some(page) = scan.next(db).await? {
        for contact in page {
            if contact_keys(&contact, default_region)?.contains(&key) {
                return Ok(Some(contact.memory_item_id));
            }
        }
    }
    Ok(None)
}
