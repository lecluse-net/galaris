//! Reusable consent follows one manager, policy version and configured
//! assignment. A recorded permission never acts as a runtime credential.
use super::{authorization_read_router::authorize_reader, runtime_grants::fingerprint};
use crate::core::{
    authorize,
    http::{ApiError, AppState},
    params::crypto::Encryption,
    user::Actor,
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{delete, get},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
type Response = Result<Json<Value>, ApiError>;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/services/action-authorizations/runtime-permissions",
            get(list),
        )
        .route(
            "/api/services/action-authorizations/runtime-permissions/{id}",
            delete(revoke),
        )
        .route(
            "/api/services/action-authorizations/runtime-policies",
            get(policies).put(update),
        )
}

#[derive(sqlx::FromRow)]
struct Assignment {
    owner: i32,
    version: i32,
    target: Option<Uuid>,
    revision: Option<i32>,
}
impl Assignment {
    fn digest(&self, key: &Encryption, runtime: &str) -> Result<Option<String>, sqlx::Error> {
        match (self.target, self.revision, runtime) {
            (Some(target), Some(revision), "openai_messages") => fingerprint(
                key,
                json!({"target":target,"revision":revision,"configuration":{}}),
            )
            .map(Some),
            _ => Ok(None),
        }
    }
}

async fn assignment(tx: &mut Tx<'_>, agent: i32) -> Result<Option<Assignment>, sqlx::Error> {
    sqlx::query_as("SELECT a.user_id AS owner,a.authorization_version AS version,h.id AS target,h.revision
      FROM agents a LEFT JOIN agent_harnesses h ON h.agent_id=a.id AND h.harness_id=a.work_harness_id
      AND a.agent_driver='openai_messages' AND h.provider_code=a.agent_driver AND h.lifecycle_status='ready'
      AND EXISTS(SELECT FROM harnesses c WHERE c.id=h.harness_id AND c.enabled AND c.deleted_at IS NULL
          AND c.driver_code=a.agent_driver AND c.provider_code=h.provider_code)
      WHERE a.id=$1 AND a.deleted_at IS NULL FOR SHARE OF a")
     .bind(agent).fetch_optional(&mut **tx).await
}

pub(super) async fn matching(
    tx: &mut Tx<'_>,
    key: &Encryption,
    agent: i32,
    name: &str,
) -> Result<Option<(Uuid, bool)>, sqlx::Error> {
    let Some(a) = assignment(tx, agent).await? else {
        return Ok(None);
    };
    let digest = a.digest(key, "openai_messages")?;
    sqlx::query_as("SELECT id,allowed FROM runtime_action_permissions WHERE agent_id=$1 AND capability_name=$2 AND runtime='openai_messages'
       AND revoked_at IS NULL AND approver_user_id=$3 AND policy_version=$4 AND configuration_fingerprint=$5 FOR SHARE")
       .bind(agent).bind(name).bind(a.owner).bind(a.version).bind(digest).fetch_optional(&mut **tx).await
}

#[derive(Deserialize)]
struct Filter {
    agent_id: Option<i32>,
    offset: Option<i64>,
    limit: Option<i64>,
}
#[derive(sqlx::FromRow)]
struct Permission {
    id: Uuid,
    agent_id: i32,
    approver_user_id: i32,
    policy_version: i32,
    runtime: String,
    capability_name: String,
    allowed: bool,
    configuration_fingerprint: String,
    created: Value,
}
impl Permission {
    fn active(
        &self,
        assignment: Option<&Assignment>,
        key: &Encryption,
    ) -> Result<bool, sqlx::Error> {
        let Some(a) = assignment else {
            return Ok(false);
        };
        Ok(a.owner == self.approver_user_id
            && a.version == self.policy_version
            && a.digest(key, &self.runtime)?.as_deref()
                == Some(self.configuration_fingerprint.as_str()))
    }
}
async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(f): Query<Filter>,
) -> Response {
    let (mut tx, scope) = authorize_reader(&state, &actor, &headers).await?;
    let (limit, offset) = (f.limit.unwrap_or(50), f.offset.unwrap_or_default());
    if !(1..=500).contains(&limit) || offset < 0 {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid pagination",
        ));
    }
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let filter="FROM runtime_action_permissions p LEFT JOIN agents a ON a.id=p.agent_id AND a.deleted_at IS NULL
        WHERE p.revoked_at IS NULL AND ($1 OR a.user_id=$2 OR p.approver_user_id=$2) AND ($3::integer IS NULL OR p.agent_id=$3)";
    let total = sqlx::query_scalar::<_, i64>(&format!("SELECT count(*) {filter}"))
        .bind(scope.manage_all)
        .bind(scope.viewer)
        .bind(f.agent_id)
        .fetch_one(&mut *tx)
        .await?;
    let rows=sqlx::query_as::<_,Permission>(&format!("SELECT p.*,to_jsonb(p.created_at) AS created {filter} ORDER BY p.created_at DESC,p.id LIMIT $4 OFFSET $5"))
        .bind(scope.manage_all).bind(scope.viewer).bind(f.agent_id).bind(limit).bind(offset).fetch_all(&mut *tx).await?;
    let mut items = Vec::new();
    let mut assignments = std::collections::HashMap::new();
    for row in rows {
        if !assignments.contains_key(&row.agent_id) {
            assignments.insert(row.agent_id, assignment(&mut tx, row.agent_id).await?);
        }
        let current = assignments[&row.agent_id].as_ref();
        items.push(json!({"id":row.id,"agent_id":row.agent_id,"runtime":row.runtime,"capability_name":row.capability_name,
            "allowed":row.allowed,"created_at":row.created,"active":row.active(current,key)?,
            "can_revoke":scope.viewer==row.approver_user_id||current.is_some_and(|a|a.owner==scope.viewer)}));
    }
    tx.commit().await?;
    Ok(Json(json!({"items":items,"total":total})))
}

#[derive(Deserialize)]
struct Agent {
    agent_id: i32,
}
async fn policies(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(f): Query<Agent>,
) -> Response {
    let (mut tx, scope) = authorize_reader(&state, &actor, &headers).await?;
    if f.agent_id <= 0 {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid agent",
        ));
    }
    let a = assignment(&mut tx, f.agent_id)
        .await?
        .filter(|a| scope.manage_all || a.owner == scope.viewer)
        .ok_or_else(missing)?;
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let digest = a.digest(key, "openai_messages")?;
    let rows=sqlx::query_scalar::<_,Value>("WITH observed AS (
        SELECT runtime,capability_name FROM service_action_authorizations WHERE agent_id=$1 AND source='runtime'
        AND capability_kind='tool' AND connection_id IS NULL AND runtime<>'internal'
        UNION SELECT runtime,capability_name FROM runtime_action_permissions WHERE agent_id=$1 AND revoked_at IS NULL
    ), decisions AS (
        SELECT o.runtime,o.capability_name,p.id,p.allowed,p.approver_user_id,
          COALESCE(o.runtime='openai_messages' AND p.configuration_fingerprint=$2 AND p.approver_user_id=$3 AND p.policy_version=$4,false) AS active
        FROM observed o LEFT JOIN runtime_action_permissions p ON p.agent_id=$1 AND p.runtime=o.runtime
          AND p.capability_name=o.capability_name AND p.revoked_at IS NULL
    ) SELECT jsonb_build_object('id',COALESCE(id::text,runtime||':'||capability_name),'agent_id',$1::integer,
      'runtime',runtime,'capability_name',capability_name,'allowed',CASE WHEN active THEN allowed END,
      'remembered_allowed',allowed,'active',active,'remembered',id IS NOT NULL,
      'can_decide',runtime='openai_messages' AND $2::varchar IS NOT NULL AND $3=$5,
      'can_revoke',id IS NOT NULL AND ($3=$5 OR approver_user_id=$5))
      FROM decisions ORDER BY runtime,capability_name")
       .bind(f.agent_id).bind(digest).bind(a.owner).bind(a.version).bind(scope.viewer).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(Value::Array(rows)))
}

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Agent not found")
}

async fn retire(tx: &mut Tx<'_>, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE runtime_action_permissions SET revoked_at=COALESCE(revoked_at,clock_timestamp()) WHERE id=$1")
        .bind(id).execute(&mut **tx).await?;
    sqlx::query("UPDATE service_action_authorizations SET status='invalidated',encrypted_arguments=NULL,notification_due_at=NULL,
        wake_due_at=clock_timestamp(),finished_at=clock_timestamp() WHERE runtime_permission_id=$1 AND status IN ('pending','approved')")
        .bind(id).execute(&mut **tx).await?;
    Ok(())
}

async fn revoke(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Response {
    let mut tx = state.pool.begin().await?;
    actor.require_web_session(&headers)?;
    actor.lock_web_session(&mut tx, &headers).await?;
    if actor.role_id.is_none()
        || !authorize::lock_any(
            &mut tx,
            actor.user.id,
            actor.role_id,
            &["PERMISSION_REVOKE"],
        )
        .await?
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Permission revocation denied",
        ));
    }
    let visible=sqlx::query_scalar::<_,Uuid>("SELECT p.id FROM runtime_action_permissions p
        JOIN agents a ON a.id=p.agent_id WHERE p.id=$1 AND (p.approver_user_id=$2 OR (a.user_id=$2 AND a.deleted_at IS NULL))
        FOR SHARE OF a FOR UPDATE OF p").bind(id).bind(actor.user.id).fetch_optional(&mut *tx).await?;
    if visible.is_none() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Runtime permission not found",
        ));
    }
    retire(&mut tx, id).await?;
    tx.commit().await?;
    Ok(Json(json!({"revoked":true})))
}

pub(super) async fn set(
    tx: &mut Tx<'_>,
    key: &Encryption,
    actor: i32,
    agent: i32,
    runtime: &str,
    name: &str,
    allowed: Option<bool>,
) -> Result<bool, sqlx::Error> {
    // Serialize policy replacement even for a first decision without a row.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('runtime-permissions:'||$1::integer::text,0))")
        .bind(agent).execute(&mut **tx).await?;
    let Some(a) = assignment(tx, agent).await? else {
        return Ok(false);
    };
    if a.owner != actor {
        return Ok(false);
    }
    let digest = a.digest(key, runtime)?;
    if allowed.is_some() && digest.is_none() {
        return Ok(false);
    }
    let old=sqlx::query_scalar::<_,Uuid>("SELECT id FROM runtime_action_permissions WHERE agent_id=$1 AND runtime=$2 AND capability_name=$3 AND revoked_at IS NULL FOR UPDATE")
        .bind(agent).bind(runtime).bind(name).fetch_optional(&mut **tx).await?;
    if let Some(id)=old{retire(tx,id).await?}
    else if !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM service_action_authorizations WHERE agent_id=$1 AND runtime=$2 AND capability_name=$3
        AND source='runtime' AND capability_kind='tool' AND connection_id IS NULL)")
        .bind(agent).bind(runtime).bind(name).fetch_one(&mut **tx).await?{return Ok(false)}
    if let Some(allowed) = allowed {
        sqlx::query("INSERT INTO runtime_action_permissions(id,agent_id,approver_user_id,runtime,capability_name,allowed,configuration_fingerprint,policy_version)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8)")
          .bind(Uuid::new_v4()).bind(agent).bind(actor).bind(runtime).bind(name).bind(allowed).bind(digest).bind(a.version).execute(&mut **tx).await?;
    }
    Ok(true)
}

#[derive(Deserialize)]
struct Change {
    agent_id: i32,
    runtime: String,
    capability_name: String,
    allowed: Value,
}

async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> Response {
    actor.require_web_session(&headers)?;
    let mut tx = state.pool.begin().await?;
    actor.lock_web_session(&mut tx, &headers).await?;
    let allowed = change.allowed.as_bool();
    if (!change.allowed.is_null() && allowed.is_none())
        || change.agent_id <= 0
        || !(1..=50).contains(&change.runtime.chars().count())
        || !(1..=255).contains(&change.capability_name.chars().count())
        || change.runtime.contains('\0')
        || change.capability_name.contains('\0')
    {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid runtime policy",
        ));
    }
    let privilege: &[&str] = if allowed.is_some() {
        &["PERMISSION_DECIDE"]
    } else {
        &["PERMISSION_DECIDE", "PERMISSION_REVOKE"]
    };
    if actor.role_id.is_none()
        || !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, privilege).await?
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Permission decision denied",
        ));
    }
    let owner = assignment(&mut tx, change.agent_id)
        .await?
        .ok_or_else(missing)?
        .owner;
    if owner != actor.user.id
        && !authorize::lock_any(&mut tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"])
            .await?
    {
        return Err(missing());
    }
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    if !set(
        &mut tx,
        key,
        actor.user.id,
        change.agent_id,
        &change.runtime,
        &change.capability_name,
        allowed,
    )
    .await?
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Action type or Harness configuration changed",
        ));
    }
    tx.commit().await?;
    Ok(Json(json!({"accepted":true})))
}

pub(super) async fn current_digest(
    tx: &mut Tx<'_>,
    key: &Encryption,
    agent: i32,
) -> Result<Option<String>, sqlx::Error> {
    match assignment(tx, agent).await? {
        Some(a) => a.digest(key, "openai_messages"),
        None => Ok(None),
    }
}
