//! A managed actor has one admission even when a new Work lease observes it.
//! The transport's create/resume protocol remains owned by the Work scheduler.
use super::*;
use crate::app::{
    orchestration::execution::{self, Profile},
    inference::store::{InferenceAuthority, hydrate_input},
};

fn proof(work: Uuid, attempt: Uuid, lease: Uuid, run: Uuid, agent: i32) -> Value {
    json!({"inference_id":run,"lease_token":lease,"claim":{
        "work_id":work,"attempt_id":attempt,"agent_id":agent,"run_id":run,
        "driver":DRIVER,"model_id":null
    }})
}

#[derive(Deserialize)]
struct Frozen {
    prompt: String,
    system_prompt: String,
    contributions: Vec<Uuid>,
    original_prompt: Option<String>,
}

pub(super) async fn admit(
    store: &InferenceStore,
    tx: &mut Tx<'_>,
    work: Uuid,
    attempt: Uuid,
    lease: Uuid,
    run: Uuid,
    held: &Reservation,
) -> Result<Value, LaunchError> {
    let agent = held.context.agent;
    let authority = InferenceAuthority {
        requester_user_id: Some(held.context.requester),
        source_kind: Some("work".into()),
        source_id: Some(work.to_string()),
        origin_claim: Some(proof(work, attempt, lease, run, agent)),
        manual_driver: true,
        ..Default::default()
    };
    let marker = json!({"context":held.context,"target":held.target,
        "attempt_id":attempt,"lease_token":lease});
    let frozen = json!({
        "run_id":run,"agent_id":agent,"llm_id":null,"purpose":"agent.exec",
        "origin":{"kind":"work","work_id":work,"attempt_id":attempt},
        "output":{"kind":"text"},"prompt":held.prompt,"system_prompt":held.system,"history":[],
        "managed_work":marker,"contributions":held.contributions,"original_prompt":held.original_prompt
    });
    // Managed Work has only one allowed route. The initial dispatch and every
    // explicit retry have already checked the endpoint and standard effort.
    let dispatch = DispatchChoice {
        route: Route::Exec,
        effort: Effort::Standard,
    }
    .work_projection(false)
    .ok_or(LaunchError::Unsupported)?;
    let (profile, command) = Profile::bind(store, tx, run, &frozen, &authority, None, dispatch)
        .map_err(super::execution::store_error)?;
    execution::submit(profile, command)
        .await
        .map_err(|error| super::execution::store_error(error.store_error()))?;
    Ok(marker)
}

impl Reservation {
    pub(super) fn managed(&self) -> bool {
        self.attempt_id.is_some() || self.lease_token.is_some()
    }

    /// Validate the original admission, independently of the observer's
    /// current lease, before using any role, endpoint, or delegated evidence.
    pub(super) async fn restore(
        &mut self,
        tx: &mut Tx<'_>,
        work: Uuid,
        run: Uuid,
    ) -> Result<bool, sqlx::Error> {
        if !self.managed() {
            // A historical reservation has no associated v1 inference.
            return Ok(!self.prompt.is_empty()
                && !sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT FROM public.llm_inferences WHERE id=$1)",
                )
                .bind(run)
                .fetch_one(&mut **tx)
                .await?);
        }
        let invalid = || sqlx::Error::Protocol("Invalid managed Work binding".into());
        let (Some(attempt), Some(lease)) = (self.attempt_id, self.lease_token) else {
            return Err(invalid());
        };
        let request = sqlx::query_scalar::<_, Value>(
            "SELECT i.request FROM public.llm_inferences i
             JOIN public.work_attempts p ON p.work_id=$2 AND p.id=$3
             WHERE i.id=$1 AND i.request ? 'run_file' AND i.request->'run_id'=to_jsonb(i.id)
               AND i.authority->>'source_kind'='work' AND i.authority->'source_id'=to_jsonb(p.work_id)
               AND i.authority->'origin_claim'=$4 AND i.authority->'manual_driver'='true'::jsonb
               AND i.requester_user_id=$5 AND i.request#>'{origin,attempt_id}'=to_jsonb(p.id)
               AND p.data#>'{agent_run,request_run_id}'=to_jsonb(i.id)
               AND p.data->'native_external'=$6",
        )
        .bind(run).bind(work).bind(attempt)
        .bind(proof(work, attempt, lease, run, self.context.agent))
        .bind(self.context.requester).bind(json!(&*self))
        .fetch_optional(&mut **tx).await?;
        // Never settle an unrelated actor on a forged or stale marker. If
        // only the file is lost, the verified owner can still close the run.
        let request = request.ok_or_else(invalid)?;
        let Ok(input) = hydrate_input(run, request).await else {
            return Ok(false);
        };
        if input["managed_work"] != json!(&*self) {
            return Ok(false);
        }
        let Ok(frozen) = serde_json::from_value::<Frozen>(input) else {
            return Ok(false);
        };
        self.prompt = frozen.prompt;
        self.system = frozen.system_prompt;
        self.contributions = frozen.contributions;
        self.original_prompt = frozen.original_prompt;
        Ok(true)
    }
}
