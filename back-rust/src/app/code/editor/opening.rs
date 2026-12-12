use super::{controls::Request, *};
use crate::{app::code::lock_editor_runtime, core::{http::query_flag, user::Actor}};
use axum::{extract::Query, routing::post};
use chrono::{DateTime, Utc};
use serde_json::Value;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/code/workspaces/{id}/sessions", post(open))
        .route("/api/code/sessions/{id}/resume", post(resume))
}

fn forbidden() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Editor access or target changed")
}

fn unavailable() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Repository unavailable or target changed")
}

async fn quota(tx: &mut Transaction<'_, Postgres>, user: i32, id: Uuid) -> Result<(), ApiError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.code_sessions WHERE user_id=$1 AND id<>$2
         AND state IN ('opening','ready')",
    ).bind(user).bind(id).fetch_one(&mut **tx).await?;
    if count >= 8 { return Err(offline("code_editor_busy")); }
    Ok(())
}

async fn lock(
    tx: &mut Transaction<'_, Postgres>, connection: i32, user: i32,
) -> Result<(), ApiError> {
    lock_editor_runtime(tx, connection).await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(8_200_000_000_i64 + i64::from(user)).execute(&mut **tx).await?;
    Ok(())
}

struct Opening {
    id: Uuid,
    connection: i32,
    token: String,
    reset: bool,
    recovery: Option<bool>,
}

async fn open(
    State(state): State<AppState>, actor: Actor, Path(workspace): Path<Uuid>,
    Extension(origin): Extension<Origin>, headers: HeaderMap, Json(body): Json<Request>,
) -> Result<Response, ApiError> {
    actor.require_active_web_session(&headers)?;
    authorize::require_any(&state.pool, &actor, &headers, &["CODE_ACCESS"]).await?;
    let origin = origin.0.as_deref().ok_or_else(|| offline("code_editor_origin_invalid"))?;
    body.validate()?;
    let mut tx = state.pool.begin().await?;
    let (connection, grant): (i32, String) = sqlx::query_as(
        "SELECT w.connection_id,g.mode FROM public.code_workspaces w
         JOIN public.code_grants g ON g.workspace_id=w.id WHERE w.id=$1 AND g.user_id=$2",
    ).bind(workspace).bind(actor.user.id).fetch_optional(&mut *tx).await?.ok_or_else(unavailable)?;
    let mode = body.mode.as_deref().unwrap_or(&grant);
    if mode == "edit" && grant != "edit" { return Err(unavailable()); }
    lock(&mut tx, connection, actor.user.id).await?;
    let previous: Option<(Uuid, String, bool)> = sqlx::query_as(
        "SELECT id,state,expires_at<=clock_timestamp() OR created_at+interval '1 day'<=clock_timestamp()
         FROM public.code_sessions WHERE workspace_id=$1 AND user_id=$2 AND mode=$3
         AND ((state IN ('ready','opening') AND session_family=$4) OR state IN ('closed','failed'))
         ORDER BY (state IN ('ready','opening')) DESC,created_at DESC LIMIT 1 FOR UPDATE",
    ).bind(workspace).bind(actor.user.id).bind(mode).bind(&actor.session_family)
        .fetch_optional(&mut *tx).await?;
    let (id, phase, expired) = previous.unwrap_or_else(|| (Uuid::new_v4(), String::new(), false));
    if phase == "opening" && !expired { return Err(offline("code_editor_busy")); }
    quota(&mut tx, actor.user.id, id).await?;
    let reset = phase != "ready" || expired;
    let token = credential()?;
    sqlx::query(
        "INSERT INTO public.code_sessions(id,workspace_id,user_id,role_id,role_bound,session_family,
             auth_version,mode,state,ticket_digest,expires_at)
         VALUES($1,$2,$3,$4,$4::integer IS NOT NULL,$5,$6,$7,'opening',$8,clock_timestamp()+interval '10 minutes')
         ON CONFLICT(id) DO UPDATE SET state='opening',role_id=excluded.role_id,role_bound=excluded.role_bound,
             session_family=excluded.session_family,auth_version=excluded.auth_version,
             cookie_digest=CASE WHEN $9 THEN NULL ELSE code_sessions.cookie_digest END,
             ticket_digest=excluded.ticket_digest,ticket_expires_at=NULL,expires_at=excluded.expires_at",
    ).bind(id).bind(workspace).bind(actor.user.id).bind(actor.role_id).bind(&actor.session_family)
        .bind(actor.auth_version).bind(mode).bind(digest(&token)).bind(reset).execute(&mut *tx).await?;
    tx.commit().await?;
    Opening { id, connection, token, reset, recovery: None }
        .start(&state, &actor, origin, Some(&body)).await
}

#[derive(Deserialize)]
struct Recovery {
    automatic: Option<String>,
}

async fn resume(
    State(state): State<AppState>, actor: Actor, Path(id): Path<Uuid>,
    Extension(origin): Extension<Origin>, headers: HeaderMap, Query(query): Query<Recovery>,
) -> Result<Response, ApiError> {
    actor.require_active_web_session(&headers)?;
    authorize::require_any(&state.pool, &actor, &headers, &["CODE_ACCESS"]).await?;
    let origin = origin.0.as_deref().ok_or_else(|| offline("code_editor_origin_invalid"))?;
    let automatic = query_flag(query.automatic.as_deref())?.unwrap_or(false);
    let mut tx = state.pool.begin().await?;
    let connection: i32 = sqlx::query_scalar(
        "SELECT w.connection_id FROM public.code_sessions s
         JOIN public.code_workspaces w ON w.id=s.workspace_id
         WHERE s.id=$1 AND s.user_id=$2 AND s.session_family=$3
         AND (NOT $4 OR s.created_at+interval '1 day'>clock_timestamp())",
    ).bind(id).bind(actor.user.id).bind(&actor.session_family).bind(automatic)
        .fetch_optional(&mut *tx).await?.ok_or_else(forbidden)?;
    lock(&mut tx, connection, actor.user.id).await?;
    let row = live(&mut tx, id, true).await?;
    if !row.owned(&actor) || row.connection_id != connection { return Err(forbidden()); }
    quota(&mut tx, actor.user.id, id).await?;
    let (console, _) = row.target(&state, &mut tx).await?;
    let restarted = match console.editor(&mut tx, &state, id, "touch", Value::Null).await {
        Ok(()) => false,
        Err("gone") => true,
        Err(reason) => return Err(offline(reason)),
    };
    let token = credential()?;
    sqlx::query(
        "UPDATE public.code_sessions SET state='opening',cookie_digest=NULL,ticket_digest=$2,
         ticket_expires_at=NULL,expires_at=clock_timestamp()+interval '10 minutes' WHERE id=$1",
    ).bind(id).bind(digest(&token)).execute(&mut *tx).await?;
    tx.commit().await?;
    Opening { id, connection, token, reset: !automatic, recovery: Some(restarted) }
        .start(&state, &actor, origin, None).await
}

impl Opening {
    async fn start(
        self, state: &AppState, actor: &Actor, origin: &str, body: Option<&Request>,
    ) -> Result<Response, ApiError> {
        let id = self.id;
        let mut tx = state.pool.begin().await?;
        lock(&mut tx, self.connection, actor.user.id).await?;
        // The provisional ready state is invisible outside this transaction.
        // Match our durable operation before contacting the runtime.
        let changed = sqlx::query(
            "UPDATE public.code_sessions SET state='ready',
             created_at=CASE WHEN $3 THEN clock_timestamp() ELSE created_at END
             WHERE id=$1 AND state='opening' AND ticket_digest=$2",
        ).bind(id).bind(digest(&self.token)).bind(self.reset).execute(&mut *tx).await?;
        if changed.rows_affected()!=1 { return Err(offline("code_editor_updating")); }
        let started = async {
            let row = live(&mut tx, id, false).await?;
            if !row.owned(actor) || row.connection_id != self.connection { return Err(forbidden()); }
            let (console, target) = row.target(state, &mut tx).await?;
            let payload = json!({
                "root":row.root,"home":row.home,"mode":row.mode,
                "git_paths":target.checkout.git_paths,"root_identity":target.root_identity,
                "git_identities":target.git_identities
            });
            console.editor(&mut tx, state, id, "open", payload).await.map_err(offline)?;
            let current = live(&mut tx, id, false).await?;
            if self.recovery.is_some() {
                current.target(state, &mut tx).await?;
            }
            if let Some(request) = body.filter(|r| r.file.is_some() || r.view.is_some()) {
                console.editor(&mut tx, state, id, "navigate", request.navigation()).await.map_err(offline)?;
            }
            current.info()
        }.await;
        let workspace = match started {
            Ok(info) => info,
            Err(error) => {
                sqlx::query("UPDATE public.code_sessions SET state='failed',ticket_digest=NULL,cookie_digest=NULL WHERE id=$1")
                    .bind(id).execute(&mut *tx).await?;
                tx.commit().await?;
                return Err(error);
            }
        };
        let expires_at: DateTime<Utc> = sqlx::query_scalar(
            "UPDATE public.code_sessions SET expires_at=clock_timestamp()+interval '10 minutes',
             ticket_digest=CASE WHEN $2 THEN NULL ELSE ticket_digest END,
             ticket_expires_at=CASE WHEN $2 THEN NULL ELSE clock_timestamp()+interval '60 seconds' END,
             cookie_digest=CASE WHEN $2 THEN ticket_digest ELSE cookie_digest END
             WHERE id=$1 AND created_at + interval '1 day'>clock_timestamp() RETURNING expires_at",
        ).bind(id).bind(self.recovery.is_some()).fetch_optional(&mut *tx).await?.ok_or_else(forbidden)?;
        tx.commit().await?;
        if let Some(restarted) = self.recovery {
            Ok(cookie_response(id, &self.token, origin, json!({
                "workspace":workspace,"state":"ready","restart_required":restarted,
                "url":format!("{origin}/api/code/gateway/{id}/editor/")
            })))
        } else {
            Ok(Json(json!({
                "workspace":workspace,"id":id,"expires_at":expires_at,
                "url":format!("{origin}/api/code/gateway/{id}/launch#ticket={}",self.token)
            })).into_response())
        }
    }
}
