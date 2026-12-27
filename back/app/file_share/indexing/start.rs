//! Admit a bounded traversal into the shared acquisition queue.
use super::super::{access, console_browser::uri};
use super::*;
use crate::app::connection::runtime::{ConnectionValues, ProtocolValues};
use axum::extract::rejection::JsonRejection;
use crate::core::params::crypto::Encryption;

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
    Some((scheme, root))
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

impl Runs<'_> {
    async fn queue(
        &mut self,
        scheme: &str,
        root: &str,
        max_entries: i32,
        max_depth: i32,
        encryption: Option<&Encryption>,
    ) -> Result<Value, ApiError> {
        // Keep local parameter values confined to admission. The binding
        // digest and the effective settings use the very same snapshot.
        static ADMISSION: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
            include_str!("../live_bindings.sql")
                .replace("/* admission locals */", ", params.snapshot AS locals")
                +
            "SELECT b.connection_id,b.binding_stamp,b.indexing_mode,s.file_share_config AS config,
                    s.connection_schema AS schema,s.global_params AS globals,
                    coalesce(b.locals,'{}') AS locals
             FROM live_bindings b JOIN public.connections c ON c.id=b.connection_id
             JOIN public.services s ON s.id=c.service_id
             WHERE b.service_code=$2 AND jsonb_typeof(s.file_share_config)='object'
               AND NOT EXISTS (SELECT FROM public.connections other
                   WHERE other.agent_id=$1 AND other.service_id=c.service_id AND other.active AND other.id<>c.id)
             FOR SHARE OF c,s"
        });
        let binding = sqlx::query_as::<_, Binding>(&ADMISSION)
            .bind(self.agent)
            .bind(scheme)
            .fetch_optional(&mut *self.db)
            .await?
            .ok_or_else(excluded)?;
        let modes = crate::app::services::file_indexing_modes(scheme, &binding.config, false)
            .map_err(|_| excluded())?;
        if binding.indexing_mode != "recursive" || !modes.contains(&"recursive") {
            return Err(excluded());
        }
        let params = ProtocolValues {
            config: binding.config,
            values: binding.values,
        };
        super::super::connected::active_transport(
            self.db, params, Some(self.agent), binding.connection_id, scheme, encryption,
        ).await?.ok_or_else(|| ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid file source configuration",
        ))?;
        runs::lock_catalogue(self.db, binding.connection_id, &binding.binding_stamp, "internal").await?;
        let run: Value = sqlx::query_scalar(include_str!("start.sql"))
            .bind(self.agent)
            .bind(binding.connection_id)
            .bind(binding.binding_stamp)
            .bind(root)
            .bind(max_entries)
            .bind(max_depth)
            .bind(crate::core::websocket::CHANNEL)
            .bind(runs::wake_notice()?)
            .fetch_one(&mut *self.db)
            .await?;
        Ok(run)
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
    let mut runs = Runs { db: &mut tx, agent: request.agent_id };
    let run = runs.queue(
        &scheme, &root, request.max_entries, request.max_depth, state.encryption.as_deref(),
    ).await?;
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
    let long = format!("cloud://{}", "é/".repeat(1500));
    assert_eq!(
        canonical_root(&long).unwrap().1,
        format!("cloud://{}", "%C3%A9/".repeat(1500))
    );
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
