//! Adapt contact jobs to private model requests.
use super::{Failure, Job, Owner, Provider};
use crate::{
    app::inference::{
        contact::{self, Runtime, failure},
        decision::DecisionResult,
        model_admission,
        preparation::PromptBuilder,
    },
    core::crypto::Encryption,
};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

impl Job {
    fn model_request(&self) -> contact::Job<'_> {
        contact::Job {
            id: self.id,
            token: self.token,
            agent_id: self.agent_id,
            source_kind: &self.source_kind,
            source_ref: &self.source_ref,
        }
    }
}

impl Provider for Runtime {
    async fn budget_blocked(&self, db: &mut PgConnection, job: &Job) -> Result<bool, Failure> {
        match job.requester(db).await {
            Ok(Some(user)) => model_admission::contact_budget_blocked(db, user)
                .await
                .map_err(failure),
            Ok(None) | Err(Failure::Invalid) => Ok(false),
            Err(error) => Err(error),
        }
    }

    async fn owner(
        &self,
        job: &Job,
        instructions: &str,
        prompt: Value,
    ) -> Result<(Owner, f64), Failure> {
        let (result, cost) = self
            .submit(job.model_request(), instructions, &prompt, None)
            .await?;
        Ok((serde_json::from_value(result)?, cost))
    }

    async fn decision(
        &self,
        job: &Job,
        instructions: &str,
        prompt: &Value,
        choices: &[String],
    ) -> Result<(String, Value, f64), Failure> {
        let questions = crate::modules::Prompts::contact_questions(instructions, prompt, choices)?;
        let (trace, cost) = self
            .submit(
                job.model_request(),
                instructions,
                prompt,
                Some(questions.clone()),
            )
            .await?;
        let result: DecisionResult = serde_json::from_value(trace.clone())?;
        result.validate(&questions).map_err(|_| Failure::Invalid)?;
        let choice = result
            .answers
            .get("owner")
            .ok_or(Failure::Invalid)?
            .choice
            .clone();
        Ok((choice, trace, cost))
    }
}

pub(crate) async fn serve(
    pool: PgPool,
    encryption: Option<Arc<Encryption>>,
    stop: CancellationToken,
) {
    let runtime = Runtime { pool, encryption };
    let mut timer = crate::app::signals::CONTACT.clock(Duration::from_secs(2));
    loop {
        tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            _ = timer.tick() => {}
        }
        let _permit = tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            permit = crate::core::health::rollout::admitted() => permit,
        };
        match super::process(&runtime.pool, &runtime, &stop).await {
            Ok(0) => timer.deadline(super::next_due(&runtime.pool).await),
            Ok(_) => timer.retry(),
            Err(Failure::Interrupted) => break,
            Err(error) => {
                timer.retry();
                tracing::warn!(?error, "Contact acquisition turn failed");
            }
        }
    }
}
