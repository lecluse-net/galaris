//! Import an existing n8n execution exactly once. Never start a workflow from
//! this endpoint. Revalidate the selected definition after provider I/O.
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{external_callback as callback, external_refresh as refresh};
use crate::{
    app::process::capabilities::external as n8n,
    core::{
        http::{ApiError, AppState, localized},
        params,
        user::{Actor, random_token},
    },
};

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/processes/workflows/{workflow_id}/runs/{engine_run_id}/sync",
        post(sync),
    )
}

fn missing(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "Galaris workflow not found or has no associated agent.",
                "Workflow Galaris introuvable ou sans agent associé.",
                "未找到工作流或未关联智能体。",
            ],
        ),
    )
}

fn mismatch(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        localized(
            headers,
            [
                "The run does not belong to the specified workflow.",
                "L’exécution n’appartient pas au workflow indiqué.",
                "该执行不属于指定的工作流。",
            ],
        ),
    )
}

#[derive(sqlx::FromRow, PartialEq)]
struct Definition {
    id: i32,
    agent_id: i32,
    label: String,
}

pub(super) struct Scope {
    workflow: String,
    execution: String,
    definition: Definition,
}

async fn definition(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    workflow: &str,
) -> Result<Definition, ApiError> {
    let (global, _) = super::run_access::Grants::pin(tx, actor, headers, refresh::CONTROL)
        .await?
        .management();
    let engine = crate::app::process::capabilities::engines::lock_by_code(tx, "n8n").await?;
    sqlx::query_as(
        "SELECT d.id,d.agent_id,d.label FROM public.process_definitions d

         JOIN public.agents a ON a.id=d.agent_id AND a.deleted_at IS NULL
         WHERE d.service_id=$4 AND d.engine_process_id=$1 AND d.deleted_at IS NULL AND ($2 OR a.user_id=$3)
         FOR SHARE OF d,a",
    )
    .bind(workflow)
    .bind(global)
    .bind(actor.user.id).bind(engine)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| missing(headers))
}

/// The external identifiers have separate varchar(255) columns. Their
/// internal correlation also has one column and need not repeat both names.
pub(super) fn correlation_id(engine: &str, workflow: &str, execution: &str) -> String {
    use sha2::{Digest, Sha256};
    let text = format!("{engine}:{workflow}:{execution}");
    if text.chars().count() <= 255 && !text.chars().any(char::is_control) {
        return text;
    }
    format!(
        "execution-sha256:{:x}",
        Sha256::digest(json!([engine, workflow, execution]).to_string())
    )
}

impl Scope {
    fn correlation(&self) -> String {
        correlation_id(n8n::SERVICE_CODE, &self.workflow, &self.execution)
    }

    pub(super) fn check_workflow(
        &self,
        snapshot: &n8n::Snapshot,
        headers: &HeaderMap,
    ) -> Result<(), ApiError> {
        if !refresh::matches_workflow(snapshot, &self.workflow) {
            return Err(mismatch(headers));
        }
        Ok(())
    }

    async fn existing(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        headers: &HeaderMap,
    ) -> Result<Option<Uuid>, ApiError> {
        let row: Option<(Uuid, i32, bool)> = sqlx::query_as(
            "SELECT id,process_id,deleted_at IS NOT NULL FROM public.process_runs
             WHERE engine_code='n8n' AND engine_run_id=$1 FOR UPDATE",
        )
        .bind(&self.execution)
        .fetch_optional(&mut **tx)
        .await?;
        match row {
            Some((_, _, true)) => Err(missing(headers)),
            Some((_, process, _)) if process != self.definition.id => Err(mismatch(headers)),
            Some((id, _, _)) => Ok(Some(id)),
            None => Ok(None),
        }
    }

    pub(super) async fn recheck(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
        headers: &HeaderMap,
        id: Uuid,
    ) -> Result<(), ApiError> {
        if definition(tx, actor, headers, &self.workflow).await? != self.definition
            || self.existing(tx, headers).await? != Some(id)
        {
            return Err(missing(headers));
        }
        Ok(())
    }

    async fn insert(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        snapshot: n8n::Snapshot,
        token: &str,
    ) -> Result<(), ApiError> {
        let limit = callback::limit(tx).await?;
        let output = snapshot
            .output
            .map(|v| callback::clean(Value::Object(v), limit))
            .transpose()?;
        let raw = callback::clean(Value::Object(snapshot.raw), limit)?;
        let error = snapshot
            .error
            .as_ref()
            .map(|e| e.code.chars().take(100).collect::<String>());
        let message = snapshot
            .error
            .map(|e| callback::clean(Value::String(e.message), limit))
            .transpose()?;
        let status = json!(snapshot.status);
        let launch = json!({"version":1,"workflow_id":self.workflow,"process_label":self.definition.label,"service_code":n8n::SERVICE_CODE});
        // The execution key and the correlation are both unique. A racing
        // importer may win either constraint. Read back only by execution ID.
        sqlx::query(
            "INSERT INTO public.process_runs(id,process_id,launcher_agent_id,launch_snapshot,
             engine_code,engine_run_id,correlation_id,callback_token,status,output,raw_snapshot,
             error_code,error_message)
             VALUES(gen_random_uuid(),$1,$2,$3,'n8n',$4,$5,$6,$7,$8,$9,$10,$11)
             ON CONFLICT DO NOTHING",
        )
        .bind(self.definition.id)
        .bind(self.definition.agent_id)
        .bind(launch)
        .bind(&self.execution)
        .bind(self.correlation())
        .bind(token)
        .bind(status.as_str().ok_or_else(ApiError::internal)?)
        .bind(output)
        .bind(raw)
        .bind(error)
        .bind(message.as_ref().and_then(Value::as_str))
        .execute(&mut **tx)
        .await?;
        Ok(())
    }
}

async fn sync(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((workflow, execution)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await?;
    let selected = definition(&mut tx, &actor, &headers, &workflow).await?;
    let scope = Scope {
        workflow,
        execution,
        definition: selected,
    };
    let id = if let Some(id) = scope.existing(&mut tx, &headers).await? {
        id
    } else {
        let correlation = scope.correlation();
        if scope.execution.chars().count() > 255 || scope.execution.contains('\0') {
            return Err(refresh::unavailable("invalid_execution_reference"));
        }
        let settings = params::stored_values_in(&mut *tx, n8n::keys().await?.api).await?;
        tx.commit().await?;
        let engine = n8n::open(state.encryption.as_deref(), &settings).await
            .ok_or_else(|| refresh::unavailable("invalid_configuration"))?;
        let token = random_token::<42>()?;
        let snapshot = engine
            .get_run(&n8n::RunReference {
                id: Uuid::new_v4(),
                engine_run_id: Some(&scope.execution),
                correlation_id: &correlation,
                callback_token: &token,
            })
            .await
            .map_err(|error| refresh::unavailable(error.code))?;
        tx = state.pool.begin().await?;
        if definition(&mut tx, &actor, &headers, &scope.workflow).await? != scope.definition {
            return Err(missing(&headers));
        }
        let latest = params::lock_stored_values(&mut tx, n8n::keys().await?.api).await?;
        if latest != settings {
            return Err(refresh::unavailable("configuration_changed"));
        }
        scope.check_workflow(&snapshot, &headers)?;
        scope.insert(&mut tx, snapshot, &token).await?;
        scope
            .existing(&mut tx, &headers)
            .await?
            .ok_or_else(|| refresh::unavailable("execution_conflict"))?
    };
    let run = refresh::load(&mut tx, &actor, &headers, id).await?;
    if run.terminal() || run.waiting() {
        let result = refresh::read(&mut tx, id, &headers).await?;
        tx.commit().await?;
        return Ok(Json(result));
    }
    tx.commit().await?;
    refresh::poll(state, actor, headers, run, Some(&scope))
        .await
        .map(Json)
}

#[cfg(all(test, galaris_server))]
pub(super) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    base: &str,
    agent: i32,
    calls: &std::sync::atomic::AtomicUsize,
    [owner, outsider, denied]: [&str; 3],
) {
    use std::sync::atomic::Ordering;
    let manager: i32 = sqlx::query_scalar("SELECT user_id FROM public.agents WHERE id=$1")
        .bind(agent)
        .fetch_one(pool)
        .await
        .unwrap();
    let workflow = Uuid::new_v4().to_string();
    let other = format!("other-{workflow}");
    sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES('n8n','n8n','','{}') ON CONFLICT(code) DO NOTHING")
        .execute(pool).await.unwrap();
    for code in [&workflow, &other] {
        sqlx::query("WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind)
            VALUES(gen_random_uuid(),'process') RETURNING id
        )
        INSERT INTO public.process_definitions(service_id,engine_process_id,label,agent_id,share_id,share_kind)
        SELECT s.id,$1,'Synthetic sync',$2,config.id,'process' FROM public.services s,config WHERE s.code='n8n'")
            .bind(code).bind(agent).execute(pool).await.unwrap();
    }
    let post = |code: &str, execution: &str, token: &str| {
        client
            .post(format!("{base}/workflows/{code}/runs/{execution}/sync"))
            .bearer_auth(token)
            .send()
    };
    let before = calls.load(Ordering::SeqCst);
    let execution = format!("import-{workflow}");
    assert_eq!(
        post(&workflow, &execution, denied).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(&workflow, &execution, outsider)
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(calls.load(Ordering::SeqCst), before);
    let mismatch = format!("mismatch-{workflow}");
    let absent = format!("absent-{workflow}");
    for rejected in [&mismatch, &absent] {
        assert_eq!(
            post(&workflow, rejected, owner).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let before_discovery = calls.load(Ordering::SeqCst);
    let (a, b) = tokio::join!(
        post(&workflow, &execution, owner),
        post(&workflow, &execution, owner)
    );
    assert_eq!(calls.load(Ordering::SeqCst), before_discovery + 2);
    let first = a
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        first,
        b.unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    );
    assert_eq!(first["launcher_agent_id"], agent);
    assert_eq!(first["workflow_id"], workflow);
    assert_eq!(first["status"], "success");
    assert_eq!(
        first["output"],
        json!({"total":42,"message":"***","callback_token":"***"})
    );
    assert!(first.get("callback_token").is_none());
    assert!(first.get("raw_snapshot").is_none());
    let saved: Vec<(Uuid, String, String, Value)> = sqlx::query_as(
        "SELECT id,correlation_id,callback_token,raw_snapshot FROM public.process_runs
         WHERE engine_code='n8n' AND engine_run_id=$1",
    )
    .bind(&execution)
    .fetch_all(pool)
    .await
    .unwrap();
    let [(id, correlation, token, snapshot)] = saved.as_slice() else {
        panic!("concurrent discovery must persist exactly one run")
    };
    assert_eq!(first["id"], json!(id));
    assert_eq!(correlation, &format!("n8n:{workflow}:{execution}"));
    assert_eq!(token.len(), 56);
    assert!(!snapshot.to_string().contains("redact-this"));
    assert!(!snapshot.to_string().contains("synthetic-engine-key"));
    let before = calls.load(Ordering::SeqCst);
    assert_eq!(
        post(&other, &execution, owner).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(&workflow, &execution, owner)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        first
    );
    assert_eq!(calls.load(Ordering::SeqCst), before);

    let active = format!("active-{workflow}");
    let completed = post(&workflow, &active, owner)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(completed["status"], "success");
    assert_eq!(completed["output"]["total"], 42);
    assert_eq!(calls.load(Ordering::SeqCst), before + 2);
    let revoked = format!("44-{workflow}");
    assert_eq!(
        post(&workflow, &revoked, owner).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    sqlx::query("UPDATE public.agents SET user_id=$1 WHERE id=$2")
        .bind(manager)
        .bind(agent)
        .execute(pool)
        .await
        .unwrap();
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM public.process_runs WHERE engine_code='n8n' AND engine_run_id=ANY($1)")
        .bind(vec![revoked,mismatch,absent]).fetch_one(pool).await.unwrap();
    assert_eq!(count, 0);
}
