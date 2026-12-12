//! Admit a bounded traversal into the shared acquisition queue.
use super::super::{access, console_browser::uri};
use super::*;
use crate::app::connection::runtime::ConnectionValues;
use axum::extract::rejection::JsonRejection;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
pub(super) struct Request {
    agent_id: i32,
    root_uri: String,
    #[serde(default = "entries")]
    max_entries: i32,
    #[serde(default = "depth")]
    max_depth: i32,
}
fn entries() -> i32 {
    100_000
}
fn depth() -> i32 {
    64
}

fn canonical_root(input: &str) -> Option<(String, String)> {
    if !(3..=2048).contains(&input.chars().count()) {
        return None;
    }
    let (scheme, locator) = input.trim().split_once("://")?;
    if !scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        || !scheme
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"+.-".contains(&c))
    {
        return None;
    }
    let scheme = scheme.to_ascii_lowercase();
    let path = uri::relative_path(locator)?;
    let encoded = if path == "." {
        String::new()
    } else {
        let mut encoded = uri::encode(&path, b"/!$&'()*+,;=@:");
        if locator.ends_with(['/', '\\']) {
            encoded.push('/');
        }
        encoded
    };
    let root = format!("{scheme}://{encoded}");
    (root.len() <= 8192).then_some((scheme, root))
}

#[derive(sqlx::FromRow)]
struct Binding {
    connection_id: i32,
    binding_stamp: String,
    indexing_mode: String,
    config: Value,
    #[sqlx(flatten)]
    values: ConnectionValues,
}

fn excluded() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "This source is excluded from file indexing",
    )
}

impl Binding {
    fn validate(&self, state: &AppState) -> Result<(), ApiError> {
        let protocol = self.config["service"].as_str().ok_or_else(excluded)?;
        if !matches!(protocol, "nextcloud" | "samba") {
            return Err(excluded());
        }
        let invalid = || {
            ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid file source configuration",
            )
        };
        let mapped = |key: &str| -> Result<Option<String>, ApiError> {
            let Some(name) = self.config["param_map"][key].as_str() else {
                return Ok(None);
            };
            self.values
                .effective_value(name, state.encryption.as_deref())
                .map_err(|_| invalid())
        };
        for key in ["login", "password"] {
            if mapped(key)?.is_none_or(|value| value.is_empty()) {
                return Err(invalid());
            }
        }
        let raw = self.config["base_url"].as_str().ok_or_else(invalid)?;
        let base = url::Url::parse(raw).map_err(|_| invalid())?;
        if base.host_str().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
            || raw.contains('\\')
            || base.port() == Some(0)
            || raw.chars().any(char::is_control)
        {
            return Err(invalid());
        }
        if protocol == "samba" {
            if base.scheme() != "smb"
                || mapped("encrypt")?
                    .is_some_and(|v| !matches!(v.to_ascii_lowercase().as_str(), "true" | "false"))
            {
                return Err(invalid());
            }
        } else if !matches!(base.scheme(), "http" | "https") {
            return Err(invalid());
        }
        if self.indexing_mode != "recursive" {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "This source does not support automatic traversal",
            ));
        }
        Ok(())
    }

    fn lock_key(&self) -> i64 {
        // Python lock_binding uses the signed big-endian prefix of this digest.
        let key = format!(
            "file-catalogue:{}:{}:internal",
            self.connection_id, self.binding_stamp
        );
        let digest = Sha256::digest(key.as_bytes());
        i64::from_be_bytes(digest[..8].try_into().expect("SHA256 prefix"))
    }
}

pub(super) async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    request: Result<Json<Request>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(request) = request.map_err(|_| invalid_query(&headers))?;
    if !(1..=1_000_000).contains(&request.max_entries) || !(0..=64).contains(&request.max_depth) {
        return Err(invalid_query(&headers));
    }
    let (scheme, root) =
        canonical_root(&request.root_uri).ok_or_else(|| invalid_query(&headers))?;
    let mut tx = access::for_agent(
        &state,
        &actor,
        &headers,
        request.agent_id,
        &["FILE_INDEX_RUN"],
    )
    .await?;
    let binding = sqlx::query_as::<_,Binding>(concat!(
        include_str!("../live_bindings.sql"),
        "SELECT b.connection_id,b.binding_stamp,b.indexing_mode,s.file_share_config AS config,
                s.connection_schema AS schema,s.global_params AS globals,
                coalesce((SELECT jsonb_object_agg(p.param_name,p.param_value)
                          FROM public.connection_params p WHERE p.connection_id=c.id),'{}') AS locals
         FROM live_bindings b JOIN public.connections c ON c.id=b.connection_id
         JOIN public.services s ON s.id=c.service_id
         WHERE b.service_code=$2 AND jsonb_typeof(s.file_share_config)='object'
           AND NOT EXISTS (SELECT FROM public.connections other
               WHERE other.agent_id=$1 AND other.service_id=c.service_id AND other.active AND other.id<>c.id)
         FOR SHARE OF c,s"
    )).bind(request.agent_id).bind(&scheme).fetch_optional(&mut *tx).await?.ok_or_else(excluded)?;
    binding.validate(&state)?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(binding.lock_key())
        .execute(&mut *tx)
        .await?;
    let run: Value = sqlx::query_scalar(include_str!("start.sql"))
        .bind(request.agent_id)
        .bind(binding.connection_id)
        .bind(binding.binding_stamp)
        .bind(root)
        .bind(request.max_entries)
        .bind(request.max_depth)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(run))
}

#[test]
fn traversal_roots_are_canonical_and_do_not_escape_the_provider() {
    assert_eq!(
        canonical_root("My-Share://Archive//été 2026/").unwrap().1,
        "my-share://Archive/%C3%A9t%C3%A9%202026/"
    );
    assert_eq!(canonical_root("cloud://").unwrap().1, "cloud://");
    for invalid in [
        "x://a/%2e%2e/b",
        "x://foo?param",
        "x://x%00",
        "x://a%5c..",
        "x:///..",
        "/local",
    ] {
        assert!(canonical_root(invalid).is_none());
    }
}
