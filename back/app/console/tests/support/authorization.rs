//! Exercise the real signing transitions without publishing a staged key.
use super::{
    CommandPlan, CommandRequest, ReleaseTarget, accounts::shares_legacy_helper, credentials::Releases,
    native::{self, StoredKey}, transport,
};
use crate::{app::{connection, harness::contracts::InferenceError}, core::params::crypto::Encryption};
use sqlx::PgPool;
use uuid::Uuid;

pub(crate) async fn check_release_authorization(
    pool: &PgPool, key: &Encryption, target: &ReleaseTarget, first: i32, second: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    let agent = target.agent;
    let mut tx = pool.begin().await?;
    let prepare = async |db: &mut sqlx::PgConnection| {
        CommandPlan::prepare(
            db, key, agent, first, Uuid::new_v4(), Uuid::new_v4(),
            CommandRequest::Poll { run: Uuid::new_v4(), cursor: 0 },
        ).await
    };
    // A changed target must not fall through to a plain SSH command.
    assert!(matches!(prepare(&mut tx).await, Err(InferenceError::Forbidden)));
    let values = connection::runtime::values_for_active_console(&mut tx, first, agent)
        .await?.unwrap();
    let ssh = transport::credentials(&values, Some(key)).unwrap();
    let pending = StoredKey {
        id: Uuid::new_v4(),
        connection_scope: native::scope(first, &ssh),
        encrypted_signing_key: key.encrypt(&"2".repeat(64)),
    };
    pending.stage(&mut tx, first).await?;
    assert!(matches!(prepare(&mut tx).await, Err(InferenceError::Forbidden)));
    let releases = Releases::lock(&mut tx, first).await?;
    assert_eq!(releases.active.unwrap().id, target.active.unwrap());
    assert_eq!(releases.staged.unwrap().id, pending.id);
    Releases::activate(&mut tx, first, pending.id).await?;
    assert!(prepare(&mut tx).await.is_ok());

    // An inactive peer still depends on the legacy helper until it has an
    // active authorization for this exact SSH scope.
    sqlx::query("UPDATE connection_params SET param_value=$2 WHERE connection_id=$1 AND param_name='port'")
        .bind(second).bind(ssh.port.to_string()).execute(&mut *tx).await?;
    assert!(shares_legacy_helper(&mut tx, first, &ssh, Some(key)).await?);
    sqlx::query("UPDATE console_exec_credentials SET connection_scope=$2 WHERE connection_id=$1")
        .bind(second).bind(native::scope(second, &ssh)).execute(&mut *tx).await?;
    assert!(!shares_legacy_helper(&mut tx, first, &ssh, Some(key)).await?);
    tx.rollback().await?;
    Ok(())
}
