use crate::{
    app::{
        inference::contracts::{
            InferenceOrigin, InferenceRequest, ModelParameters, Output, UsageQuality,
        },
        inference::model_admission::decision::{
            admit_decision_primary, admit_decision_text, resolve_decision_profile, resolve_lab_in,
        },
    },
    core::{database, settings::Settings},
};

use super::*;

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_bound_decision_admits_only_one_text_successor_and_records_native_trace() {
    let settings = Settings::from_env().unwrap();
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    crate::app::llm::fixture_catalog::with_catalog_slot(
        &pool,
        "openrouter",
        exercise_bound_decision(pool.clone()),
    )
    .await;
}

async fn exercise_bound_decision(pool: sqlx::PgPool) {
    let store = InferenceStore::new(pool.clone());
    let id = Uuid::new_v4();
    let suffix = id.simple();
    let requester: i32 = sqlx::query_scalar(
        "INSERT INTO users (email,hashed_password,is_active)
         VALUES ($1,'synthetic',TRUE) RETURNING id",
    )
    .bind(format!("decision-journal-{suffix}@example.invalid"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers (name,catalog_code,provider_type,base_url,api_key,max_concurrent_calls)
         VALUES ($1,'openrouter','openai_compatible','http://127.0.0.1:1/api/v1','synthetic',1)
         RETURNING id",
    )
    .bind(format!("decision-journal-{suffix}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let model_ids: Vec<i32> = sqlx::query_scalar(
        "INSERT INTO llms (llm_provider_id,code,llm_name,label,service_capabilities)
         VALUES ($1,$2,'decisions','Decision fixture','[\"decision\"]'),
                ($1,$3,'text','Text fixture','[\"chat\"]') RETURNING id",
    )
    .bind(provider)
    .bind(format!("decision-journal-native-{suffix}"))
    .bind(format!("decision-journal-text-{suffix}"))
    .fetch_all(&pool)
    .await
    .unwrap();
    let [primary_id, text_id] = <[i32; 2]>::try_from(model_ids).unwrap();
    let profile_code = format!("decision-journal-{suffix}");
    let profile_id: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles (code,label,created_at,updated_at,decision_llm_id,
                                  text_standard_llm_id,decision_fallback_policy)
         VALUES ($1,'Decision fixture',now(),now(),$2,$3,'text_on_failure') RETURNING id",
    )
    .bind(&profile_code)
    .bind(primary_id)
    .bind(text_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let selector = format!("{profile_code}/decision/default");
    let binding = resolve_decision_profile(&pool, None, &selector, requester, false)
        .await
        .unwrap();
    let primary = admit_decision_primary(&pool, None, &binding, requester)
        .await
        .unwrap();
    let (text, text_proof) = admit_decision_text(&pool, None, &binding, requester)
        .await
        .unwrap();
    let authority = InferenceAuthority {
        requester_user_id: Some(requester),
        authenticated_direct: true,
        ..Default::default()
    };
    let request = InferenceRequest {
        run_id: id,
        origin: InferenceOrigin::Standalone,
        llm_id: primary_id,
        prompt: "Choose an option for the fixture.".into(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: Output::Decision {
            questions: serde_json::from_value(json!({
                "fixture": {"instructions":"Choose the fixture.", "criteria":{"yes":"Use it."}}
            }))
            .unwrap(),
        },
        purpose: PURPOSE.into(),
        deadline_seconds: None,
    };
    let mut stored = serde_json::to_value(&request).unwrap();
    stored["decision_profile_binding"] = json!(binding);
    stored["api_request"] = json!({"request_limit":2});
    store.create(id, &stored, &authority, false).await.unwrap();
    let lease = store.claim(id).await.unwrap().unwrap().lease;
    let primary_admission = CallAdmission {
        llm_id: primary_id,
        provider_id: provider,
        priority: 2,
        provider_name: &primary.provider_name,
        provider_code: Some("openrouter"),
        model: &primary.model_name,
        run_id: id,
        work_id: None,
        work_attempt_id: None,
        conversation_round_id: None,
        deep_session_id: None,
        deep_submission_id: None,
        agent_id: None,
        purpose: PURPOSE,
        codex: None,
    };
    let text_admission = CallAdmission {
        llm_id: text_id,
        model: &text.model_name,
        ..primary_admission
    };
    let mut transaction = pool.begin().await.unwrap();
    assert!(matches!(
        store
            .start_call_in(&mut transaction, &lease, &primary_admission)
            .await,
        Err(StoreError::Conflict(_))
    ));
    assert!(matches!(
        store
            .start_decision_call_in(
                &mut transaction,
                None,
                &lease,
                &binding,
                &text_proof,
                &text_admission,
                None
            )
            .await,
        Err(StoreError::Conflict(_))
    ));
    let first = store
        .start_decision_call_in(
            &mut transaction,
            None,
            &lease,
            &binding,
            &primary.proof,
            &primary_admission,
            None,
        )
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    let mut result = AIResult::new(&request);
    result.success = false;
    for protected_status in [401, 402, 403] {
        assert!(
            !store
                .settle_decision_unavailable(
                    &lease,
                    first,
                    &result,
                    CallAccounting::default(),
                    DecisionUnavailableReason::Http(protected_status),
                    None,
                )
                .await
                .unwrap()
        );
    }
    let rejected_trace = DecisionTrace {
        effective_model: "actual-rejected-decision",
        upstream_request_id: Some("synthetic-rejected-id"),
    };
    result.usage.input_tokens = 8;
    result.usage.output_tokens = 2;
    result.usage.cost = 0.125;
    result.usage.token_quality = UsageQuality::Exact;
    result.usage.cost_quality = UsageQuality::Exact;
    assert!(matches!(
        store
            .settle_decision_unavailable(
                &lease,
                first,
                &result,
                CallAccounting {
                    cost: f64::NAN,
                    ..Default::default()
                },
                DecisionUnavailableReason::InvalidResponse,
                Some(rejected_trace),
            )
            .await,
        Err(StoreError::InvalidRequest(_))
    ));
    let running: (String, String, Option<String>, f64, bool) = sqlx::query_as(
        "SELECT status,effective_model,upstream_request_id,cost::double precision,
                EXISTS(SELECT 1 FROM llm_provider_permits WHERE call_id=$1)
           FROM llm_calls WHERE id=$1",
    )
    .bind(first)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        running,
        ("running".into(), "decisions".into(), None, 0.0, true)
    );

    let primary_accounting = CallAccounting {
        cost: 0.125,
        inference_cost: 0.125,
        cost_estimated: false,
        cost_evidence: Some(json!({"version":"llm-cost/v1","source":"provider"})),
        ..Default::default()
    };
    assert!(
        store
            .settle_decision_unavailable(
                &lease,
                first,
                &result,
                primary_accounting.clone(),
                DecisionUnavailableReason::InvalidResponse,
                Some(rejected_trace),
            )
            .await
            .unwrap()
    );
    assert!(matches!(
        store
            .settle_decision_unavailable(
                &lease,
                first,
                &result,
                primary_accounting,
                DecisionUnavailableReason::InvalidResponse,
                Some(DecisionTrace {
                    effective_model: "late-model",
                    upstream_request_id: Some("late-id"),
                }),
            )
            .await,
        Err(StoreError::LostLease)
    ));
    let physical: (String, String, String, i32, i32, f64, String, bool) = sqlx::query_as(
        "SELECT status,effective_model,upstream_request_id,input_tokens,output_tokens,
                cost::double precision,usage#>>'{_galaris_cost,source}',
                EXISTS(SELECT 1 FROM llm_provider_permits WHERE call_id=$1)
           FROM llm_calls WHERE id=$1",
    )
    .bind(first)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        physical,
        (
            "failed".into(),
            "actual-rejected-decision".into(),
            "synthetic-rejected-id".into(),
            8,
            2,
            0.125,
            "provider".into(),
            false
        )
    );
    assert!(
        store
            .read_events(id, lease.attempt_id, 0, 100)
            .await
            .unwrap()
            .events
            .is_empty()
    );
    let mut transaction = pool.begin().await.unwrap();
    assert!(matches!(
        store
            .start_decision_call_in(
                &mut transaction,
                None,
                &lease,
                &binding,
                &text_proof,
                &text_admission,
                Some(Uuid::new_v4()),
            )
            .await,
        Err(StoreError::Conflict(_))
    ));
    let second = store
        .start_decision_call_in(
            &mut transaction,
            None,
            &lease,
            &binding,
            &text_proof,
            &text_admission,
            Some(first),
        )
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    let mut duplicate = pool.begin().await.unwrap();
    assert!(matches!(
        store
            .start_decision_call_in(
                &mut duplicate,
                None,
                &lease,
                &binding,
                &text_proof,
                &text_admission,
                Some(first)
            )
            .await,
        Err(StoreError::Conflict(_))
    ));
    duplicate.rollback().await.unwrap();
    let costs: Vec<(bool, f64, Option<i32>, Option<i32>)> = sqlx::query_as(
        "SELECT stream,cost::double precision,fallback_profile_id,fallback_from_llm_id
           FROM llm_calls WHERE inference_attempt_id=$1 ORDER BY started_at,id",
    )
    .bind(lease.attempt_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        costs,
        [
            (false, 0.125, None, None),
            (true, 0.0, Some(profile_id), Some(primary_id))
        ]
    );
    let alternate_request: Value = sqlx::query_scalar(
        "SELECT payload->'request' FROM llm_call_events WHERE call_id=$1 AND sequence=1",
    )
    .bind(second)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(alternate_request["output"]["kind"], "registered");
    assert_eq!(alternate_request["correlation_ref"], selector);
    assert_eq!(
        alternate_request["decision_profile_binding"],
        json!(binding)
    );
    let reason: String = sqlx::query_scalar("SELECT fallback_reason FROM llm_calls WHERE id=$1")
        .bind(second)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(reason, "Decision provider returned an invalid response.");
    assert!(
        alternate_request["prompt"]
            .as_str()
            .unwrap()
            .contains("Decision questions (JSON):")
    );
    result.success = true;
    result.structured_output = Some(json!({"source":"text"}));
    result.usage.input_tokens = 7;
    result.usage.output_tokens = 3;
    result.usage.cost = 0.25;
    store
        .settle_decision_call(
            &lease,
            second,
            &result,
            CallAccounting {
                cost: 0.25,
                inference_cost: 0.25,
                ..Default::default()
            },
            None,
            false,
        )
        .await
        .unwrap();
    let outcome = store.read(id).await.unwrap();
    assert_eq!(outcome.status, InferenceState::Completed);
    assert_eq!(outcome.cost, 0.375);
    let usage = &outcome.attempts[0].result.as_ref().unwrap()["usage"];
    assert_eq!(usage["input_tokens"], 15);
    assert_eq!(usage["output_tokens"], 5);
    assert_eq!(usage["requests"], 2);

    let native_id = Uuid::new_v4();
    stored["run_id"] = json!(native_id);
    stored["api_request"]["request_limit"] = json!(1);
    store
        .create(native_id, &stored, &authority, false)
        .await
        .unwrap();
    let native_lease = store.claim(native_id).await.unwrap().unwrap().lease;
    let native_admission = CallAdmission {
        run_id: native_id,
        ..primary_admission
    };
    let mut transaction = pool.begin().await.unwrap();
    let native = store
        .start_decision_call_in(
            &mut transaction,
            None,
            &native_lease,
            &binding,
            &primary.proof,
            &native_admission,
            None,
        )
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    result.success = false;
    result.structured_output = None;
    result.usage.input_tokens = 3;
    result.usage.output_tokens = 1;
    result.usage.cost = 0.0;
    let trace = DecisionTrace {
        effective_model: "actual-decision-model",
        upstream_request_id: Some("synthetic-native-id"),
    };
    assert!(
        !store
            .settle_decision_unavailable(
                &native_lease,
                native,
                &result,
                CallAccounting::default(),
                DecisionUnavailableReason::InvalidResponse,
                Some(trace),
            )
            .await
            .unwrap()
    );
    assert_eq!(
        store
            .settle_decision_call(
                &native_lease,
                native,
                &result,
                CallAccounting::default(),
                Some(trace),
                false,
            )
            .await
            .unwrap(),
        InferenceState::Failed
    );
    let trace: (String, String) =
        sqlx::query_as("SELECT effective_model,upstream_request_id FROM llm_calls WHERE id=$1")
            .bind(native)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        trace,
        ("actual-decision-model".into(), "synthetic-native-id".into())
    );

    // Neither a valid model permit nor a matching source label grants a
    // physical Lab call without the original evaluation claim.
    let lab_run = Uuid::new_v4();
    let lab_id = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    let lab_binding = resolve_lab_in(&mut tx, requester, primary_id, lab_run)
        .await
        .unwrap()
        .unwrap();
    tx.commit().await.unwrap();
    let lab_model = admit_decision_primary(&pool, None, &lab_binding, requester)
        .await
        .unwrap();
    let mut lab_request = request.clone();
    lab_request.purpose = "lab.decision".into();
    lab_request.run_id = lab_id;
    let mut stored = json!(lab_request);
    stored["decision_profile_binding"] = json!(lab_binding);
    stored["correlation_ref"] = json!("synthetic-lab");
    let forged = InferenceAuthority {
        requester_user_id: Some(requester),
        source_kind: Some("lab_run".into()),
        source_id: Some(lab_run.to_string()),
        origin_claim: Some(json!({"correlation_ref":"synthetic-lab"})),
        ..Default::default()
    };
    store.create(lab_id, &stored, &forged, false).await.unwrap();
    let lease = store.claim(lab_id).await.unwrap().unwrap().lease;
    let admission = CallAdmission {
        run_id: lab_id,
        purpose: &lab_request.purpose,
        ..native_admission
    };
    let mut tx = pool.begin().await.unwrap();
    assert!(matches!(
        store.start_decision_call_in(
            &mut tx, None, &lease, &lab_binding, &lab_model.proof, &admission, None,
        ).await,
        Err(StoreError::Conflict(_))
    ));
    let admitted: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM llm_calls WHERE inference_attempt_id=$1)",
    )
    .bind(lease.attempt_id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(!admitted);
    tx.rollback().await.unwrap();
    let mut denied = AIResult::new(&lab_request);
    denied.fail(InferenceError::Forbidden);
    store.finish(&lease, &denied, false).await.unwrap();

    sqlx::query("UPDATE llm_providers SET catalog_code=NULL,is_active=false WHERE id=$1")
        .bind(provider)
        .execute(&pool)
        .await
        .unwrap();
}
