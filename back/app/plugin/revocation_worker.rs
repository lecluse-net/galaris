//! Restore and periodically reconcile the signed catalogue's durable revocations.

use std::time::Duration;

use galaris_database::PgPool;
use tokio::{
    task::JoinHandle,
    time::{Instant, MissedTickBehavior, interval_at, timeout},
};

use crate::{
    admin::{CatalogueRevocations, Rejection, record_operation_failure},
    registry::{apply_revocations, lock},
    remote_catalog::{Index, Remote, catalogue_client},
};

const REFRESH_INTERVAL: Duration = Duration::from_secs(60);
const REFRESH_DEADLINE: Duration = Duration::from_secs(30);

/// Run cache restoration before opening HTTP, and return a task whose owner
/// cancels and joins it before closing the database pool.
pub async fn start(
    writer: PgPool,
    configuration: CatalogueRevocations,
) -> Result<Option<JoinHandle<()>>, String> {
    let remote = match Remote::configure(
        &configuration.url,
        &configuration.key,
        &configuration.directory,
    ) {
        Ok(Some(remote)) => remote,
        Ok(None) => return Ok(None),
        Err(reason) => {
            eprintln!("Plugin catalogue refresh disabled: {reason}");
            return Ok(None);
        }
    };
    let cached = remote
        .read_watermark()
        .await
        .map_err(|reason| format!("Restore plugin catalogue watermark: {reason}"))?;
    if let Some(cached) = cached {
        if !apply(&writer, cached).await {
            return Err("Could not restore trusted plugin revocations before serving".to_owned());
        }
    }
    let client = match catalogue_client() {
        Ok(client) => client,
        Err(reason) => {
            eprintln!("Plugin catalogue refresh disabled: {reason}");
            return Ok(None);
        }
    };
    Ok(Some(tokio::spawn(async move {
        let mut clock = interval_at(Instant::now() + REFRESH_INTERVAL, REFRESH_INTERVAL);
        clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            clock.tick().await;
            let result = timeout(REFRESH_DEADLINE, async {
                // Retry a previously accepted watermark before risking a slow
                // transport. A failed SQL commit must not need a healthy origin
                // in order to become durable on the next pass.
                let applied_sequence = match remote.read_watermark().await {
                    Ok(Some(watermark)) => {
                        let sequence = watermark.sequence;
                        if !apply(&writer, watermark).await {
                            return;
                        }
                        Some(sequence)
                    }
                    Ok(None) => None,
                    Err(reason) => {
                        eprintln!("Plugin catalogue refresh was not applied: {reason}");
                        return;
                    }
                };
                match remote.refresh(&client).await {
                    Ok(Some(watermark)) if Some(watermark.sequence) != applied_sequence => {
                        apply(&writer, watermark).await;
                    }
                    Ok(_) => (),
                    Err(reason) => eprintln!("Plugin catalogue refresh was not applied: {reason}"),
                }
            })
            .await;
            if result.is_err() {
                eprintln!("Plugin catalogue revocation refresh exceeded its deadline");
            }
        }
    })))
}

async fn apply(writer: &PgPool, watermark: Index) -> bool {
    // Expiry invalidates new downloads, not revocations already accepted as
    // part of the verified cumulative series.
    if watermark.revoked.is_empty() {
        return true;
    }
    let mut transaction = match writer.begin().await {
        Ok(transaction) => transaction,
        Err(error) => {
            return failed(
                Rejection::Storage("begin revocation reconciliation", error),
                None,
            )
            .await;
        }
    };
    let result = async {
        lock(&mut transaction)
            .await
            .map_err(|error| Rejection::Storage("lock plugin registry for revocation", error))?;
        apply_revocations(&mut transaction, watermark.revoked, None)
            .await
            .map_err(|error| Rejection::Storage("store revocations and receipts", error))
    }
    .await;
    if let Err(error) = result {
        return failed(error, transaction.rollback().await.err()).await;
    }
    match transaction.commit().await {
        Ok(()) => true,
        Err(error) => {
            failed(
                Rejection::Storage("commit revocation reconciliation", error),
                None,
            )
            .await
        }
    }
}

async fn failed(primary: Rejection, rollback: Option<galaris_database::Error>) -> bool {
    record_operation_failure("revoke", &primary, rollback.as_ref(), file!(), line!()).await;
    false
}
