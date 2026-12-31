use super::*;
use crate::app::inference::contracts::{InferenceOrigin, ModelParameters, Output};
use serde_json::json;

fn work() -> WorkClaim {
    WorkClaim {
        work_id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        agent_id: 7,
        model_id: 23,
        model_code: "fictional-claude".into(),
        reasoning_effort: Some("high".into()),
        executor_profile_effort: Some("standard".into()),
        request_limit: Some(5),
        driver: WorkDriver::ClaudeEmbedded,
    }
}

fn request(
    origin: InferenceOrigin,
    run_id: Uuid,
    model_id: i32,
    purpose: &str,
) -> InferenceRequest {
    InferenceRequest {
        run_id,
        llm_id: model_id,
        origin,
        prompt: "Reply with a synthetic answer.".into(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters {
            additional: [("reasoning_effort".into(), json!("high"))]
                .into_iter()
                .collect(),
            ..ModelParameters::default()
        },
        output: Output::Text,
        purpose: purpose.into(),
        deadline_seconds: None,
    }
}

#[test]
fn claude_work_uses_only_the_frozen_source_run_and_model() {
    let work = work();
    let lease = Uuid::new_v4();
    let claim = ClaudeClaim::Work(&work, lease);
    let request = request(work.origin(), work.run_id, work.model_id, "agent.exec");
    let origin = claim.admit(&request).unwrap();
    assert_eq!(origin.scope(), work.origin());
    assert_eq!(origin.gateway_model(), WIRE_MODEL);
    assert_ne!(
        origin,
        ClaudeClaim::Work(&work, Uuid::new_v4())
            .admit(&request)
            .unwrap()
    );

    let mut wrong = request.clone();
    wrong.llm_id += 1;
    assert_eq!(claim.admit(&wrong), Err(InferenceError::Forbidden));
    wrong = request.clone();
    wrong.run_id = Uuid::new_v4();
    assert_eq!(claim.admit(&wrong), Err(InferenceError::Forbidden));
    wrong = request.clone();
    wrong
        .parameters
        .additional
        .insert("reasoning_effort".into(), json!("low"));
    assert_eq!(claim.admit(&wrong), Err(InferenceError::Forbidden));
    wrong = request.clone();
    wrong.origin = InferenceOrigin::Conversation {
        round_id: Uuid::new_v4(),
    };
    assert_eq!(claim.admit(&wrong), Err(InferenceError::Forbidden));
    wrong = request;
    wrong.origin = InferenceOrigin::Work {
        work_id: work.work_id,
        attempt_id: Uuid::new_v4(),
    };
    assert_eq!(claim.admit(&wrong), Err(InferenceError::Forbidden));
}

#[test]
fn deep_admission_requires_the_selected_claude_driver() {
    let mut claim = DeepClaim {
        session_id: Uuid::new_v4(),
        submission_id: Uuid::new_v4(),
        lease_token: Uuid::new_v4(),
        agent_id: 7,
        model_id: 23,
        model_code: "fictional-claude".into(),
        reasoning_effort: Some("high".into()),
        request_limit: Some(5),
        driver: DeepDriver::Internal,
    };
    let request = request(
        claim.origin(),
        claim.submission_id,
        claim.model_id,
        "conversation.deep",
    );
    assert_eq!(
        ClaudeClaim::Deep(&claim).admit(&request),
        Err(InferenceError::Forbidden)
    );
    claim.driver = DeepDriver::ClaudeEmbedded;
    assert!(ClaudeClaim::Deep(&claim).admit(&request).is_ok());
    claim.submission_id = Uuid::new_v4();
    assert_eq!(
        ClaudeClaim::Deep(&claim).admit(&request),
        Err(InferenceError::Forbidden)
    );
}

#[tokio::test]
async fn revoked_input_and_early_cancellation_do_not_reach_the_database() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgresql://synthetic@127.0.0.1:1/unused")
        .unwrap();
    pool.close().await;
    let encryption = Encryption::from_master_key(
        Some("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8="),
        false,
    )
    .unwrap();
    let execution = ClaudeExecution::configured(pool, Arc::new(encryption));
    let claim = work();
    let lease = Uuid::new_v4();
    let request = request(claim.origin(), claim.run_id, claim.model_id, "agent.exec");
    let mut wrong = request.clone();
    wrong.llm_id += 1;
    assert!(matches!(
        execution
            .stream_with_cancellation(
                ClaudeClaim::Work(&claim, lease),
                wrong,
                CancellationToken::new()
            )
            .await,
        Err(InferenceError::Forbidden)
    ));
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    assert!(matches!(
        execution
            .stream_with_cancellation(ClaudeClaim::Work(&claim, lease), request, cancellation)
            .await,
        Err(InferenceError::Cancelled)
    ));
}
