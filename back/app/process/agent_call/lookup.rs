//! An execution first seen through the Agent API is attached only after
//! checking the configured engine and re-reading its owner and credentials.
use super::*;
use crate::core::{http::AppState, user::random_token};
use futures_util::future::BoxFuture;
use std::collections::BTreeMap;

type Parameters = BTreeMap<String, Option<String>>;
#[derive(Clone, Copy)]
pub(crate) struct ExecutionLookup {
    pub engine: &'static str,
    pub settings: &'static [&'static str],
    pub fetch: for<'a> fn(
        &'a AppState,
        &'a Parameters,
        &'a str,
        &'a str,
    ) -> BoxFuture<'a, Result<String, ApiError>>,
}

pub(crate) struct Pending {
    definition: i32,
    agent: i32,
    workflow: String,
    execution: String,
    lookup: ExecutionLookup,
    parameters: Parameters,
}

async fn settings(
    tx: &mut Transaction<'_, Postgres>,
    keys: &[&str],
) -> Result<Parameters, sqlx::Error> {
    Ok(sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT name,value FROM public.params WHERE name=ANY($1) ORDER BY name FOR SHARE",
    )
    .bind(keys)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .collect())
}

async fn managed_definition(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    agent: i32,
    workflow: &str,
    engine: &str,
) -> Result<(i32, String), ApiError> {
    let manage_all =
        authorize::lock_any(tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    sqlx::query_as("SELECT d.id,d.label FROM public.process_definitions d
        JOIN public.agents target ON target.id=d.agent_id AND target.deleted_at IS NULL
        JOIN public.services service ON service.id=d.service_id
        WHERE d.deleted_at IS NULL AND (target.user_id=$1 OR $2)
          AND target.id=$3 AND d.engine_process_id=$4 AND service.code=$5 FOR SHARE OF d,target,service")
        .bind(actor.user.id).bind(manage_all).bind(agent).bind(workflow).bind(engine)
        .fetch_optional(&mut **tx).await?.ok_or_else(invalid)
}

impl AgentCorrelation {
    pub(crate) async fn lookup(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
        agent: i32,
        provider: Option<ExecutionLookup>,
    ) -> Result<Option<Pending>, ApiError> {
        let (None, Some(execution), Some(workflow), Some(lookup)) =
            (&self.run, &self.engine, &self.workflow, provider)
        else {
            return Ok(None);
        };
        let known=sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
          WHERE d.engine_process_id=$1 AND d.agent_id=$2 AND r.engine_run_id=$3)")
            .bind(workflow).bind(agent).bind(execution).fetch_one(&mut **tx).await?;
        if known {
            return Ok(None);
        }
        if execution.is_empty()
            || workflow.is_empty()
            || lookup.engine.len() + workflow.len() + execution.len() + 2 > 255
        {
            return Err(invalid());
        }
        let (definition, _) = managed_definition(tx, actor, agent, workflow, lookup.engine).await?;
        Ok(Some(Pending {
            agent,
            definition,
            workflow: workflow.clone(),
            execution: execution.clone(),
            lookup,
            parameters: settings(tx, lookup.settings).await?,
        }))
    }
}

impl Pending {
    pub(crate) async fn fetch(&self, state: &AppState) -> Result<String, ApiError> {
        (self.lookup.fetch)(state, &self.parameters, &self.workflow, &self.execution).await
    }
    pub(crate) async fn attach(
        self,
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
        status: String,
    ) -> Result<(), ApiError> {
        let engine = self.lookup.engine;
        let (definition, label) =
            managed_definition(tx, actor, self.agent, &self.workflow, engine).await?;
        if self.definition != definition
            || self.parameters != settings(tx, self.lookup.settings).await?
        {
            return Err(invalid());
        }
        let correlation = format!("{engine}:{}:{}", self.workflow, self.execution);
        let launch = json!({"version":1,"workflow_id":self.workflow,"process_label":label,"service_code":engine});
        sqlx::query("INSERT INTO public.process_runs
            (id,process_id,launcher_agent_id,launch_snapshot,engine_code,engine_run_id,correlation_id,callback_token,status)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)
            ON CONFLICT (engine_code,engine_run_id) WHERE engine_run_id IS NOT NULL DO NOTHING")
            .bind(Uuid::new_v4()).bind(definition).bind(self.agent).bind(launch)
            .bind(engine).bind(&self.execution).bind(correlation).bind(random_token::<42>()?).bind(status)
            .execute(&mut **tx).await?;
        // record() verifies any concurrent winner in this same transaction.
        Ok(())
    }
}
