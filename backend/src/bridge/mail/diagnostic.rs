//! Messenger probes the receiving account only. The connection editor has its
//! own IMAP + SMTP check and may test inactive accounts before enabling them.
use subtle::ConstantTimeEq;

use super::{administration, imap, indexed};
use crate::{
    app::{
        connection::runtime::ConnectionValues, messenger::external_ingress::Scope,
        services::management_read,
    },
    core::http::AppState,
};

struct Account {
    email: String,
    settings: imap::Settings,
    fingerprint: [u8; 32],
}

async fn account(state: &AppState, scope: Scope) -> Option<Account> {
    if scope.protocol != "mail" {
        return None;
    }
    let key = state.encryption.as_deref()?;
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .ok()?;
    let cfg = management_read::connection_configuration(&mut tx, scope.service_id)
        .await
        .ok()??;
    let mut values: ConnectionValues = sqlx::query_as(
        "SELECT s.connection_schema AS schema,s.global_params AS globals,
                COALESCE((SELECT jsonb_object_agg(p.param_name,p.param_value)
                          FROM public.connection_params p WHERE p.connection_id=c.id),'{}') AS locals
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON c.agent_id=a.id AND a.deleted_at IS NULL
         WHERE c.id=$1 AND c.agent_id=$2 AND c.service_id=$3 AND c.active",
    )
    .bind(scope.connection_id)
    .bind(scope.agent_id)
    .bind(scope.service_id)
    .fetch_optional(&mut *tx)
    .await
    .ok()??;
    values.schema = cfg.schema;
    let params = values.consent_parameters(key)?;
    if !indexed::valid_account(&params, &cfg.mail, &values) {
        return None;
    }
    let settings = administration::configuration(&cfg.mail, &values, Some(key)).ok()?;
    administration::smtp_configuration(&cfg.mail, &values, key).ok()?;
    indexed::allowed_mailboxes(&params, &cfg.mail)?;
    let bindings = &cfg.mail["param_map"];
    let email_key = bindings["email_address"]
        .as_str()
        .unwrap_or("email_address");
    let email = params[email_key].as_str()?.trim().to_owned();
    let approver = bindings["approver_user_id"]
        .as_str()
        .unwrap_or("approver_user_id");
    if let Some(raw) = params[approver]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let active: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.users WHERE id=$1 AND is_active)")
                .bind(raw.parse::<i32>().ok()?)
                .fetch_one(&mut *tx)
                .await
                .ok()?;
        if !active {
            return None;
        }
    }
    tx.commit().await.ok()?;
    let fingerprint = key.authenticate(
        b"galaris-mail-diagnostic-v1:",
        &serde_json::to_vec(&(&cfg.code, &cfg.mail, &values.schema, &params)).ok()?,
    );
    Some(Account {
        email,
        settings,
        fingerprint,
    })
}

/// Messenger controls the channel and caller's privileges. Resolve the exact
/// active account again before returning an identity from a delayed IMAP reply.
pub(crate) async fn check_connection(state: &AppState, scope: Scope) -> Option<(String, String)> {
    let saved = account(state, scope).await?;
    #[cfg(test)]
    imap::discover_with_trust(saved.settings, imap::fixture::trust())
        .await
        .ok()?;
    #[cfg(not(test))]
    imap::discover(saved.settings).await.ok()?;
    let current = account(state, scope).await?;
    bool::from(saved.fingerprint.ct_eq(&current.fingerprint))
        .then(|| (current.email.clone(), current.email))
}

#[cfg(test)]
pub(super) async fn verify(
    pool: &sqlx::PgPool,
    key: &std::sync::Arc<crate::core::params::crypto::Encryption>,
    agent: i32,
) {
    use super::agent::fixture;
    use tokio::time::{Duration, timeout};
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(key.clone()),
        secure_cookies: false,
        shutdown: tokio_util::sync::CancellationToken::new(),
    };
    for rotate in [false, true] {
        let (port, server, observed, resume) = imap::fixture::serve_paused().await;
        let (_, service, id) = fixture::account(pool, key, agent, port, 465, false)
            .await
            .unwrap();
        let scope = Scope {
            connection_id: id,
            service_id: service,
            agent_id: agent,
            protocol: "mail",
        };
        assert!(
            check_connection(
                &state,
                Scope {
                    agent_id: -1,
                    ..scope
                }
            )
            .await
            .is_none()
        );
        let client = state.clone();
        let task = tokio::spawn(async move { check_connection(&client, scope).await });
        timeout(Duration::from_secs(5), observed)
            .await
            .unwrap()
            .unwrap();
        if rotate {
            sqlx::query("UPDATE connection_params SET param_value=$2 WHERE connection_id=$1 AND param_name='password'")
                .bind(id).bind(key.encrypt("changed secret")).execute(pool).await.unwrap();
        }
        resume.send(()).unwrap();
        let result = task.await.unwrap();
        server.await.unwrap();
        let email = "fixture@example.test".to_owned();
        assert_eq!(result, (!rotate).then_some((email.clone(), email)));
        fixture::cleanup(pool, service, id).await.unwrap();
    }
}
