//! A declaration is a request for access. Resolve both the viewer's consent
//! and the Data document's live ACL on each call, under the host row lock.
use super::*;
use super::access::Access;
use super::super::{source, text_edit::applications::{Declaration, declarations}};
use crate::core::editorial::fragment::{Profile, parse_fragment};
use crate::core::events::Fact;
use axum::{
    Json, Router, extract::{Path, State, rejection::JsonRejection},
    response::{IntoResponse, Response}, routing::{get, post, put},
};
use serde::Deserialize;
use serde_json::value::RawValue;

const VIEW: &[&str] = &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"];

pub(in crate::app::document) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/documents/{document_id}/app-permissions", get(permissions))
        .route("/api/documents/{document_id}/app-permissions/{app_key}/{alias}", put(set_permission))
        .route("/api/documents/{document_id}/apps/{app_id}/datasets/{alias}", post(dataset))
}

struct Host {
    id: Uuid,
    revision: i32,
    access: Access,
    declarations: Vec<Declaration>,
}

#[derive(sqlx::FromRow)]
struct Source {
    revision: i32,
    allowed: bool,
    supported: bool,
    provider_code: Option<String>,
    resource_id: Option<String>,
    content: Option<String>,
    file_id: Option<Uuid>,
    content_hash: String,
}

impl Host {
    async fn load(
        tx: &mut Transaction<'_, Postgres>, actor: &Actor, id: Uuid, write: bool,
    ) -> Result<Self, ApiError> {
        let privileges = authorize::lock_granted_codes_in(tx, actor.user.id, actor.role_id,
            &["DOCUMENT_EDIT", "DOCUMENT_ADMIN", "DATASET_ADMIN", "AGENT_MANAGE_ALL"]).await?;
        if write && !privileges.contains("DOCUMENT_EDIT") && !privileges.contains("DOCUMENT_ADMIN") {
            return Err(forbidden("Dataset edit privilege required."));
        }
        let all_agents = privileges.contains("AGENT_MANAGE_ALL");
        let missing = || ApiError::new(StatusCode::NOT_FOUND, "Document not found");
        sqlx::query("SELECT id FROM public.documents WHERE id=$1 AND deleted_at IS NULL FOR UPDATE")
            .bind(id).fetch_optional(&mut **tx).await?.ok_or_else(missing)?;
        let row: Source = sqlx::query_as(concat!(include_str!("../access.sql"),
            "SELECT d.revision, a.allowed,
                d.document_format IN ('text','html') AND NOT d.deletion_protected AS supported,
                d.provider_code,d.resource_id,d.content,d.file_id,d.content_hash
             FROM access a JOIN public.documents d ON d.id=a.id"))
            .bind(id).bind(actor.user.id).bind(None::<i32>).bind(false).bind(all_agents)
            .bind(true).fetch_optional(&mut **tx).await?.ok_or_else(missing)?;
        if !row.allowed {
            return Err(missing());
        }
        if !row.supported {
            return Err(forbidden("This document cannot run applications."));
        }
        let bytes = source::read_content(tx, row.provider_code.as_deref(),
            row.resource_id.as_deref(), row.content, row.file_id).await?;
        if hex::encode(Sha256::digest(&bytes)) != row.content_hash {
            return Err(ApiError::internal());
        }
        let html = String::from_utf8(bytes).map_err(|_| ApiError::internal())?;
        let fragment = parse_fragment(&html, Profile::Document, false)
            .map_err(|error| invalid(error.to_string()))?;
        let admin = ADMIN.iter().any(|code| privileges.contains(*code));
        Ok(Self {
            id,
            revision: row.revision,
            access: Access::manager(actor.user.id, all_agents, admin),
            declarations: declarations(&fragment, &html, false).map_err(invalid)?,
        })
    }

    fn binding(&self, key: &str, alias: &str, revision: i32, write: bool) -> Result<&Declaration, ApiError> {
        validate_revision(revision)?;
        if revision != self.revision {
            return Err(conflict("The application changed; review its permissions again"));
        }
        self.declarations.iter().find(|d| d.key == key && d.alias == alias && (!write || d.access == "write"))
            .ok_or_else(|| forbidden("Dataset operation is not declared by this application"))
    }

    async fn approved(
        &self, db: &mut PgConnection, actor: &Actor, item: &Declaration, target: Uuid,
    ) -> Result<Option<String>, ApiError> {
        Ok(sqlx::query_scalar("SELECT access FROM public.dataset_app_consents
            WHERE document_id=$1 AND user_id=$2 AND app_key=$3 AND alias=$4 AND dataset_id=$5
              AND document_revision=$6 AND access IS NOT NULL AND deleted_at IS NULL")
            .bind(self.id).bind(actor.user.id).bind(&item.key).bind(&item.alias)
            .bind(target).bind(self.revision).fetch_optional(db).await?)
    }

    async fn set_permission(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
        key: &str,
        alias: &str,
        revision: i32,
        access: Option<&str>,
    ) -> Result<(Fact, bool), ApiError> {
        let write = access == Some("write");
        let item = self.binding(key, alias, revision, write)?;
        let (fact, outcome) = if let Some(mode) = access {
            let target = resolve(tx, item, write).await?;
            let data = self.access.permissions(tx, target).await?;
            if write && !data.can_write {
                return Err(unavailable());
            }
            let outcome = sqlx::query("INSERT INTO public.dataset_app_consents
                (id,document_id,user_id,app_key,alias,dataset_id,document_revision,access,created_by)
                VALUES($1,$2,$3,$4,$5,$6,$7,$8,$3)
                ON CONFLICT (document_id,user_id,app_key,alias) DO UPDATE SET
                  dataset_id=$6,document_revision=$7,access=$8,updated_by=$3,updated_at=clock_timestamp()
                WHERE dataset_app_consents.deleted_at IS NULL AND
                  (dataset_app_consents.dataset_id,dataset_app_consents.document_revision,dataset_app_consents.access)
                  IS DISTINCT FROM ($6,$7,$8)")
                .bind(Uuid::new_v4()).bind(self.id).bind(actor.user.id).bind(key).bind(alias)
                .bind(target).bind(self.revision).bind(mode).execute(&mut **tx).await?;
            (Fact::DocumentAppPermissionGranted, outcome)
        } else {
            let outcome = sqlx::query("UPDATE public.dataset_app_consents SET access=NULL,updated_by=$2,updated_at=clock_timestamp()
                WHERE document_id=$1 AND user_id=$2 AND app_key=$3 AND alias=$4
                  AND access IS NOT NULL AND deleted_at IS NULL")
                .bind(self.id).bind(actor.user.id).bind(key).bind(alias).execute(&mut **tx).await?;
            (Fact::DocumentAppPermissionRevoked, outcome)
        };
        Ok((fact, outcome.rows_affected() != 0))
    }

    async fn grants(&self, tx: &mut Transaction<'_, Postgres>, actor: &Actor) -> Result<Json<Value>, ApiError> {
        let ids = self.declarations.iter().map(identity).collect::<Result<Vec<_>, _>>()?;
        if ids.is_empty() {
            return Ok(Json(json!({"document_revision":self.revision,"grants":[]})));
        }
        let sql = include_str!("application_grants.sql")
            .replace("/* live document rights */", &super::super::live_acl::candidate_subquery());
        let rows: Vec<(Option<String>, Option<String>)> = sqlx::query_as(&sql)
            .bind(self.id).bind(actor.user.id).bind(None::<i32>).bind(false)
            .bind(self.access.global).bind(true).bind(&ids)
            .bind(self.declarations.iter().map(|d| d.uri.starts_with("document://")).collect::<Vec<_>>())
            .bind(self.declarations.iter().map(|d| d.key.as_str()).collect::<Vec<_>>())
            .bind(self.declarations.iter().map(|d| d.alias.as_str()).collect::<Vec<_>>())
            .bind(self.revision).fetch_all(&mut **tx).await?;
        let mut grants = Vec::with_capacity(ids.len());
        for ((item, id), (access, title)) in self.declarations.iter().zip(ids).zip(rows) {
            grants.push(json!({"app_key":item.key, "app_title":item.title, "alias":item.alias,
                "dataset_id":id, "dataset_uri":format!("data://{id}"), "dataset_title":title,
                "requested_access":item.access, "access":access}));
        }
        Ok(Json(json!({"document_revision":self.revision,"grants":grants})))
    }
}

fn identity(item: &Declaration) -> Result<Uuid, ApiError> {
    item.uri.split_once("://").and_then(|(_,id)| id.parse().ok()).ok_or_else(|| invalid("Use an exact Dataset URI"))
}

async fn resolve(db: &mut PgConnection, item: &Declaration, write: bool) -> Result<Uuid, ApiError> {
    let mut id = identity(item)?;
    if item.uri.starts_with("document://") {
        id = sqlx::query_scalar("SELECT dataset_id FROM public.dataset_aliases WHERE legacy_document_id=$1")
            .bind(id).fetch_optional(&mut *db).await?.unwrap_or(id);
    }
    if write {
        Access::lock_data(db, id).await?;
    }
    Ok(id)
}

async fn permissions(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap, Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = scoped_transaction(&state, &actor, &headers, VIEW, true).await?;
    let host = Host::load(&mut tx, &actor, id, false).await?;
    let result = host.grants(&mut tx, &actor).await?;
    tx.commit().await?;
    Ok(result)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    document_revision: i32,
    access: Value,
}

async fn set_permission(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap,
    Path((id, key, alias)): Path<(Uuid, String, String)>, body: Result<Json<Grant>,JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = scoped_transaction(&state, &actor, &headers, VIEW, true).await?;
    let Json(request) = body.map_err(|_| invalid("Invalid application permission"))?;
    let access = request.access.as_str();
    if !request.access.is_null() && !matches!(access, Some("read" | "write")) {
        return Err(invalid("Invalid application permission"));
    }
    let write = access == Some("write");
    let host = Host::load(&mut tx, &actor, id, write).await?;
    let (fact, changed) = host.set_permission(
        &mut tx, &actor, &key, &alias, request.document_revision, access,
    ).await?;
    let result = host.grants(&mut tx, &actor).await?;
    fact.commit_if(tx, changed).await?;
    Ok(result)
}

#[derive(Deserialize, Default, PartialEq)]
#[serde(rename_all="lowercase")]
enum Operation {
    #[default]
    Read,
    Append,
    Replace,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    document_revision: i32,
    #[serde(default)]
    operation: Operation,
    expected_revision: Option<i32>,
    // A JSON null is a value, distinct from an absent field.
    #[serde(default, deserialize_with="present")]
    value: Option<Box<RawValue>>,
}

fn present<'de,D: serde::Deserializer<'de>>(d: D) -> Result<Option<Box<RawValue>>, D::Error> {
    Box::<RawValue>::deserialize(d).map(Some)
}

#[derive(Serialize)]
struct ResultData {
    revision: i32,
    data: Box<RawValue>,
}

async fn dataset(
    State(state): State<AppState>, actor: Actor, headers: HeaderMap,
    Path((id, key, alias)): Path<(Uuid, String, String)>, body: Result<Json<Request>,JsonRejection>,
) -> Result<Response, ApiError> {
    let mut tx = scoped_transaction(&state, &actor, &headers, VIEW, true).await?;
    let Json(request) = body.map_err(|_| invalid("Invalid application request"))?;
    let write = request.operation != Operation::Read;
    if request.expected_revision.is_some_and(|v| v < 1)
        || (write && (request.expected_revision.is_none() || request.value.is_none())) {
        return Err(invalid("Dataset mutations require value and expected_revision."));
    }
    let host = Host::load(&mut tx, &actor, id, write).await?;
    let item = host.binding(&key, &alias, request.document_revision, write)?;
    let target = resolve(&mut tx, item, write).await?;
    let mut data = host.access.record(&mut tx, target).await?.ok_or_else(unavailable)?;
    if write && !data.can_write {
        return Err(unavailable());
    }
    let grant = host.approved(&mut tx, &actor, item, target).await?;
    if grant.is_none() || (write && grant.as_deref() != Some("write")) {
        return Ok((StatusCode::FORBIDDEN, Json(json!({"detail":{
            "code":"permission_required",
            "message":"Approve this application's Dataset access in document permissions"
        }}))).into_response());
    }
    codec::validate(&data.content).map_err(invalid)?;
    if write {
        if request.expected_revision != Some(data.revision) {
            return Err(conflict("Read the Dataset's current revision before writing"));
        }
        let value = request.value.as_deref().ok_or_else(|| invalid("Missing value"))?.get();
        let content = encode(&data.content, request.operation, value)?;
        let changed = if data.content == content {
            reserve_budget(&mut tx, actor.user.id, data.id, content.len() as i32).await.map(|_| false)
        } else {
            replace(&mut tx, &actor, &mut data, &content).await
        };
        match changed {
            Ok(true) => notice(&mut tx, &data, false).await?,
            Ok(false) => {}
            Err(error) if error.status() == StatusCode::TOO_MANY_REQUESTS => {
                let mut response = error.into_response();
                response.headers_mut().insert("Retry-After", axum::http::HeaderValue::from_static("60"));
                return Ok(response);
            }
            Err(error) => return Err(error),
        }
    }
    let result = ResultData {
        revision: data.revision,
        data: RawValue::from_string(data.content).map_err(|_| ApiError::internal())?,
    };
    tx.commit().await?;
    Ok(Json(result).into_response())
}

fn encode(current: &str, operation: Operation, value: &str) -> Result<String, ApiError> {
    let mut input = value.to_owned();
    if operation == Operation::Append {
        let list = current.trim();
        if !list.starts_with('[') || !list.ends_with(']') {
            return Err(invalid("Append requires a Dataset whose root is a JSON array"));
        }
        let elements = list[1..list.len()-1].trim();
        if elements.len() > 2_000_000 {
            return Err(invalid("Dataset application data exceeds its byte limit."));
        }
        let comma = if elements.is_empty() { "" } else { "," };
        input = format!("[{elements}{comma}{value}]");
    }
    codec::validate(&input).map_err(invalid)?;
    let mut output = String::new();
    format_data(&input, &mut output, 0)?;
    Ok(output)
}

// Keep insertion order, exact integers and ordinary objects containing serde
// marker keys. Whitespace is persisted and determines whether a revision exists.
fn format_data(input: &str, output: &mut String, depth: usize) -> Result<(), ApiError> {
    let raw = input.trim();
    let indent = |index: usize, depth: usize| {
        let mut prefix = if index > 0 { ",\n".to_string() } else { "\n".to_string() };
        prefix.push_str(&"  ".repeat(depth));
        prefix
    };
    match raw.as_bytes().first() {
        Some(b'{') => {
            let codec::Object(items) = serde_json::from_str(raw).map_err(|_| invalid("Invalid object"))?;
            output.push('{');
            for (index,(key,value)) in items.iter().enumerate() {
                output.push_str(&indent(index, depth+1));
                output.push_str(&serde_json::to_string(key).map_err(|_| ApiError::internal())?);
                output.push_str(": ");
                format_data(value.get(), output, depth+1)?;
            }
            if !items.is_empty() { output.push_str(&indent(0,depth)); }
            output.push('}');
        }
        Some(b'[') => {
            let items: Vec<&RawValue> = serde_json::from_str(raw).map_err(|_| invalid("Invalid array"))?;
            output.push('[');
            for (index,value) in items.iter().enumerate() {
                output.push_str(&indent(index, depth+1));
                format_data(value.get(), output, depth+1)?;
            }
            if !items.is_empty() { output.push_str(&indent(0,depth)); }
            output.push(']');
        }
        _ => output.push_str(&super::super::summary_source::canonical_data(raw).map_err(invalid)?),
    }
    if output.len() > 2_000_000 {
        return Err(invalid("Dataset application data exceeds its byte limit."));
    }
    Ok(())
}
