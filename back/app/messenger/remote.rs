//! Bound transport for short-lived directory lookups. Do not retain a database
//! connection during network I/O or publish observations from a replaced account.
use super::external_ingress::{Scope, lock_configuration};
use crate::{
    app::connection::messenger_account::{MessengerValues, messenger_values_in},
    core::{http::AppState, params::crypto::Encryption},
};
use reqwest::{Client, RequestBuilder, redirect::Policy};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use url::Url;

pub(crate) type Reply = (String, String, Vec<(String, String)>);

pub(crate) struct Account {
    pub client: Client,
    pub base: String,
    values: MessengerValues,
    key: std::sync::Arc<Encryption>,
    fingerprint: [u8; 32],
    scope: Scope,
}

impl Account {
    pub(crate) fn scope(&self) -> Scope {
        self.scope
    }

    pub(crate) fn same_binding(&self, other: &Account) -> bool {
        self.matches_binding(other.scope, &other.base, other.fingerprint)
    }

    pub(crate) fn matches_binding(&self, scope: Scope, base: &str, fingerprint: [u8; 32]) -> bool {
        self.scope == scope && self.base == base && self.fingerprint == fingerprint
    }

    pub(crate) fn value(&self, name: &str) -> Option<String> {
        self.values
            .value(name, Some(&self.key))
            .ok()
            .flatten()
            .filter(|v| !v.is_empty())
    }

    // Only explicit credential mappings may leave this process. In particular,
    // a tokenless Matrix account can legitimately use just a mapped password.
    pub(crate) async fn load(state: &AppState, scope: Scope) -> Option<Self> {
        let key = state.encryption.clone()?;
        let mut tx = state
            .pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
            .await
            .ok()?;
        let (values, base) = binding(&mut tx, scope).await?;
        let fingerprint = values.fingerprint(&key).ok()?;
        tx.commit().await.ok()?;
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .build()
            .ok()?;
        Some(Self {
            client,
            base,
            values,
            key,
            fingerprint,
            scope,
        })
    }
    pub(crate) async fn current(&self, tx: &mut Transaction<'_, Postgres>) -> bool {
        let Some((values, base)) = binding(tx, self.scope).await else {
            return false;
        };
        base == self.base && values.fingerprint(&self.key).ok() == Some(self.fingerprint)
    }
}

pub(crate) async fn binding(
    tx: &mut Transaction<'_, Postgres>,
    scope: Scope,
) -> Option<(MessengerValues, String)> {
    let config = lock_configuration(tx, scope).await.ok()?;
    let mapped = |role: &str| {
        config["param_map"][role]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
    };
    let (setting, roles) = match scope.protocol {
        "matrix" if mapped("user_id") && (mapped("password") || mapped("token")) => {
            let mut roles = vec!["user_id", "allowed_room_ids", "allowed_user_ids",
                "require_group_mention", "auto_join_invites"];
            for credential in ["password", "token"] {
                if mapped(credential) {
                    roles.push(credential)
                }
            }
            ("homeserver", roles)
        }
        "nextcloud_talk" if mapped("login") && mapped("password") => {
            ("base_url", vec!["login", "password"])
        }
        _ => return None,
    };
    let base = config["settings"][setting]
        .as_str()?
        .trim()
        .trim_end_matches('/')
        .to_owned();
    let url = Url::parse(&base).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let values = messenger_values_in(
        tx,
        scope.connection_id,
        scope.service_id,
        scope.agent_id,
        scope.protocol,
        &roles,
    )
    .await
    .ok()??;
    Some((values, base))
}

pub(crate) async fn json_response(request: RequestBuilder) -> Option<Value> {
    // Keep an explicit protocol timeout (WhatsApp or a Matrix long poll).
    let (client, request) = request.build_split();
    let mut request = request.ok()?;
    if request.timeout().is_none() {
        *request.timeout_mut() = crate::core::settings::remote_control_timeout(20);
    }
    response_json(client.execute(request).await.ok()?).await
}

pub(crate) async fn response_json(mut response: reqwest::Response) -> Option<Value> {
    if !response.status().is_success() {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > 16 * 1024 * 1024 - bytes.len() {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).ok()
}

pub(super) async fn query(account: &Account, query: Option<&str>) -> Option<Reply> {
    match account.scope.protocol {
        "matrix" => crate::bridge::matrix::query(account, query).await,
        "nextcloud_talk" => crate::bridge::nextcloud::query(account, query).await,
        _ => None,
    }
}
