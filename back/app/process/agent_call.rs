//! Attach an inbound Agent API call to its existing execution. A remote
//! workflow identifier alone is never evidence that a Process is running.
use crate::app::agent::openai::SystemContext;
use crate::core::{authorize, http::ApiError, user::Actor};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
mod lookup;
pub use lookup::ExecutionLookup;

#[derive(Default, Deserialize)]
pub struct AgentCorrelation {
    #[serde(rename = "galaris_process_run_id")]
    run: Option<Uuid>,
    #[serde(rename = "galaris_engine_run_id")]
    engine: Option<String>,
    #[serde(rename = "galaris_workflow_id")]
    workflow: Option<String>,
    #[serde(rename = "galaris_correlation_id")]
    correlation: Option<String>,
}

fn invalid() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Process correlation unavailable")
}

impl SystemContext for AgentCorrelation {
    /// A valid technical context is consumed here, never in the prompt.
    /// Explicit top-level values take precedence over embedded defaults.
    fn consume(&mut self, content: &str) -> Result<bool, ApiError> {
        let Some(context) = content.strip_prefix("galaris_process_context:") else {
            return Ok(false);
        };
        let Ok(Value::Object(fields)) = serde_json::from_str::<Value>(context) else {
            return Ok(false);
        };
        let get = |key: &str| match fields.get(key)? {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        };
        if self.run.is_none()
            && let Some(id) = get("process_run_id")
        {
            self.run = Some(Uuid::parse_str(&id).map_err(|_| invalid())?);
        }
        if self.engine.is_none() {
            self.engine = get("run_id")
        }
        if self.workflow.is_none() {
            self.workflow = get("workflow_id")
        }
        if self.correlation.is_none() {
            self.correlation = get("correlation_id")
        }
        Ok(true)
    }
}

impl AgentCorrelation {
    pub async fn record(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
        agent: i32,
        code: &str,
    ) -> Result<Option<Uuid>, ApiError> {
        if self.run.is_none() && (self.workflow.is_none() || self.engine.is_none()) {
            return Ok(None);
        }
        let manage_all =
            authorize::lock_any(tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
        let engines = crate::app::process::capabilities::engines::catalogue(tx, true).await?;
        let matches=sqlx::query_scalar::<_,Uuid>("SELECT r.id
            FROM public.process_runs r
            JOIN public.process_definitions d ON d.id=r.process_id AND d.deleted_at IS NULL
            JOIN public.agents target ON target.id=d.agent_id AND target.deleted_at IS NULL
            JOIN public.agents launcher ON launcher.id=r.launcher_agent_id AND launcher.deleted_at IS NULL
            WHERE $8::jsonb ? d.service_id::text AND r.deleted_at IS NULL AND (launcher.user_id=$1 OR $2)
              AND target.id=$3 AND target.code=$4 AND (
                r.id=$5 OR ($5 IS NULL AND d.engine_process_id=$6 AND r.engine_run_id=$7
                    AND $8->d.service_id::text->>'code'=r.engine_code AND (target.user_id=$1 OR $2)))
            ORDER BY r.id LIMIT 2 FOR UPDATE OF r FOR SHARE OF d,launcher,target")
            .bind(actor.user.id).bind(manage_all).bind(agent).bind(code)
            .bind(self.run).bind(&self.workflow).bind(&self.engine).bind(engines).fetch_all(&mut **tx).await?;
        let [run] = matches.as_slice() else {
            return Err(invalid());
        };
        sqlx::query(
            "INSERT INTO public.process_run_events(run_id,source,event_type,payload)
            VALUES($1,'agent','agent.called',$2)",
        )
        .bind(run)
        .bind(json!({"target_code":code,"correlation_id":self.correlation}))
        .execute(&mut **tx)
        .await?;
        Ok(Some(*run))
    }
}

#[cfg(test)]
#[path = "tests/agent_call.rs"]
mod tests;
