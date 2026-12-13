//! Read-only identity probe for archived WhatsApp Cloud attachments.
use crate::{
    app::{
        connection::messenger_account::messenger_values_in,
        messenger::external_ingress::{self, Scope},
    },
    core::{
        http::AppState,
        params::{self, crypto::Encryption},
    },
};
use reqwest::{Client, StatusCode, redirect::Policy};
use sqlx::PgConnection;
use subtle::ConstantTimeEq;
use url::Url;

const ROLES: &[&str] = &["access_token", "phone_number_id"];

pub(crate) struct VerifiedArchive {
    scope: Scope,
    pub(super) fingerprint: [u8; 32],
    pub(super) endpoint: Url,
}

pub(super) struct Request {
    pub(super) identity: VerifiedArchive,
    pub(super) token: String,
    pub(super) number: String,
    pub(super) timeout: std::time::Duration,
}

async fn setting(db: &mut PgConnection, name: &str) -> Result<Option<String>, sqlx::Error> {
    let stored = params::stored_value_in(db, name).await?;
    Ok(params::normalized_runtime_value(name, stored.as_deref()))
}

pub(super) async fn load(
    db: &mut PgConnection,
    key: &Encryption,
    scope: Scope,
) -> Result<Option<Request>, sqlx::Error> {
    let Some(values) = messenger_values_in(
        db,
        scope.connection_id,
        scope.service_id,
        scope.agent_id,
        "whatsapp",
        ROLES,
    )
    .await?
    else {
        return Ok(None);
    };
    let base = setting(db, "MESSENGER_WHATSAPP_GRAPH_URL").await?;
    let version = setting(db, "MESSENGER_WHATSAPP_GRAPH_VERSION").await?;
    let timeout = setting(db, "MESSENGER_WHATSAPP_HTTP_TIMEOUT_S").await?;
    Ok((|| {
        let token = values.value("access_token", Some(key)).ok()??;
        let number = values.value("phone_number_id", Some(key)).ok()??;
        let mut endpoint = Url::parse(&base?).ok()?;
        let version = version?;
        let version = version.trim_matches('/');
        if !matches!(endpoint.scheme(), "https" | "http")
            || endpoint.password().is_some()
            || !endpoint.username().is_empty()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || !version.starts_with('v')
            || !version[1..]
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'.')
            || number.is_empty()
            || !number.bytes().all(|b| b.is_ascii_digit())
            || token.is_empty()
        {
            return None;
        }
        endpoint
            .path_segments_mut()
            .ok()?
            .pop_if_empty()
            .extend([version, number.as_str()]);
        endpoint
            .query_pairs_mut()
            .append_pair("fields", "id,verified_name");
        let fingerprint = values.fingerprint(key).ok()?;
        Some(Request {
            identity: VerifiedArchive {
                scope,
                fingerprint,
                endpoint,
            },
            token,
            number,
            timeout: std::time::Duration::try_from_secs_f64(timeout?.parse().ok()?).ok()?,
        })
    })())
}

impl VerifiedArchive {
    pub(crate) async fn current(
        &self,
        db: &mut PgConnection,
        agent: i32,
        key: &Encryption,
    ) -> Result<Option<i32>, sqlx::Error> {
        if self.scope.agent_id != agent {
            return Ok(None);
        }
        let Some(request) = load(db, key, self.scope).await? else {
            return Ok(None);
        };
        Ok((request.identity.endpoint == self.endpoint
            && bool::from(self.fingerprint.ct_eq(&request.identity.fingerprint)))
        .then_some(self.scope.connection_id))
    }
}

async fn check(request: Request) -> Option<VerifiedArchive> {
    let mut response = Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .timeout(request.timeout)
        .build()
        .ok()?
        .get(request.identity.endpoint.clone())
        .bearer_auth(request.token)
        .send()
        .await
        .ok()?;
    if response.status() != StatusCode::OK {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > 65536 - body.len() {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    let identity: serde_json::Value = serde_json::from_slice(&body).ok()?;
    (identity["id"].as_str() == Some(request.number.as_str())).then_some(request.identity)
}

pub(crate) async fn verify_archive(state: &AppState, scope: Scope) -> Option<VerifiedArchive> {
    let key = state.encryption.as_deref()?;
    let mut db = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await
        .ok()?;
    external_ingress::lock_scope(&mut db, scope).await.ok()?;
    let request = load(&mut db, key, scope).await.ok()??;
    db.commit().await.ok()?;
    tokio::select! {
        _=state.shutdown.cancelled()=>None,
        result=check(request)=>result,
    }
}

fn media_url(endpoint: &Url, raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return None;
    }
    let media_origin = url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.host_str() == Some("lookaside.facebook.com");
    (url.origin() == endpoint.origin() || media_origin).then_some(url)
}

pub(crate) async fn download(
    state: &AppState,
    scope: Scope,
    id: &str,
    limit: u64,
) -> Option<(VerifiedArchive, reqwest::Response)> {
    if id.is_empty() || !id.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let proof = verify_archive(state, scope).await?;
    let key = state.encryption.as_deref()?;
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ")
        .await
        .ok()?;
    external_ingress::lock_scope(&mut tx, scope).await.ok()?;
    let request = load(&mut tx, key, scope).await.ok()??;
    if request.identity.endpoint != proof.endpoint
        || !bool::from(request.identity.fingerprint.ct_eq(&proof.fingerprint))
    {
        return None;
    }
    tx.commit().await.ok()?;
    let mut metadata = proof.endpoint.clone();
    metadata.set_query(None);
    metadata.path_segments_mut().ok()?.pop().push(id);
    let client = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .build()
        .ok()?;
    let info = crate::app::messenger::remote::json_response(
        client
            .get(metadata)
            .bearer_auth(&request.token)
            .timeout(request.timeout),
    )
    .await?;
    if info["file_size"].as_u64().is_some_and(|size| size > limit)
        || info["id"].as_str().is_some_and(|value| value != id)
    {
        return None;
    }
    let url = media_url(&proof.endpoint, info["url"].as_str()?)?;
    let body = client
        .get(url)
        .bearer_auth(request.token)
        .timeout(std::time::Duration::from_secs(120))
        .send()
        .await
        .ok()?;
    Some((proof, body))
}

#[test]
fn graph_media_credentials_stay_on_graph_or_the_https_media_origin() {
    let graph = Url::parse("https://graph.example.invalid/v20.0/123").unwrap();
    assert!(
        media_url(
            &graph,
            "https://lookaside.facebook.com/whatsapp_business/attachments/?id=123"
        )
        .is_some()
    );
    assert!(media_url(&graph, "https://graph.example.invalid/media").is_some());
    for candidate in [
        "https://lookaside.facebook.com.outside.invalid/media",
        "http://lookaside.facebook.com/media",
        "https://user@graph.example.invalid/media",
        "https://elsewhere.invalid/data",
    ] {
        assert!(media_url(&graph, candidate).is_none());
    }
}
