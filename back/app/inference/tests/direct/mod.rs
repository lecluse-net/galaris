use super::*;
use crate::app::inference::rig::{RigDriver, RigProtocol, RigProviderSettings};

fn standalone() -> Value {
    let examples: Value = serde_json::from_str(include_str!(
        "../../../orchestration/tests/execution/wire/examples.json"
    ))
    .unwrap();
    examples["standalone"][0].clone()
}

#[test]
fn direct_projection_preserves_prompt_order_and_rejects_unsupported_content() {
    let mut frame = standalone();
    let native = translate(Uuid::new_v4(), &frame).unwrap();
    assert_eq!(native.llm_id, 7);
    assert_eq!(native.origin, InferenceOrigin::Standalone);
    assert!(matches!(native.output, Output::Json { .. }));
    InferenceFacade::validate(&native).unwrap();
    let prompts = &mut frame["content"]["prompts"];
    let current = prompts[0].take();
    *prompts = json!([
        {"kind":"system","parts":[{"kind":"text","format":"plain","text":"System"}]},
        {"kind":"history","role":"assistant","author_ref":"sample",
         "parts":[{"kind":"text","format":"plain","text":"Previously"}]},
        current
    ]);
    let native = translate(Uuid::new_v4(), &frame).unwrap();
    assert_eq!(native.system_prompt, "System");
    assert_eq!(native.history[0].role, PromptRole::Assistant);
    assert_eq!(native.history[0].content, "Previously");
    assert_eq!(native.prompt, "Extract the name Atlas.");
    for (path, option) in [
        (
            "/content/prompts/2/parts/0",
            json!({"kind":"resource","resource":{"uri":"document://synthetic"}}),
        ),
        (
            "/content/tools",
            json!([{"name":"example","description":"Example","arguments_schema":{}}]),
        ),
        (
            "/output",
            json!({"kind":"registered","contract":"unknown/v1","mode":"tool"}),
        ),
        ("/output/mode", json!("prompted")),
    ] {
        let mut unsupported = frame.clone();
        *unsupported.pointer_mut(path).unwrap() = option;
        assert_eq!(
            translate(Uuid::new_v4(), &unsupported).unwrap_err(),
            UNSUPPORTED
        );
    }
    frame["limits"]["tool_calls"] = json!(12);
    frame["limits"]["parallel_tools"] = json!(2);
    // A nonzero allowance does not require the use of any tools.
    assert!(translate(Uuid::new_v4(), &frame).is_ok());
    for field in ["context_tokens", "cost_usd"] {
        let mut unsupported = frame.clone();
        unsupported["limits"][field] = if field == "cost_usd" {
            json!("0")
        } else {
            json!(1)
        };
        assert_eq!(
            translate(Uuid::new_v4(), &unsupported).unwrap_err(),
            UNSUPPORTED
        );
    }
    frame["output"] = json!({
        "kind":"registered",
        "contract":crate::app::inference::structured_output::DOCUMENT_SUMMARY,
        "mode":"prompted"
    });
    let native = translate(Uuid::new_v4(), &frame).unwrap();
    InferenceFacade::validate(&native).unwrap();
    let prepared = InferenceFacade::request_for_driver(&native).unwrap();
    assert!(matches!(prepared.output, Output::Text));
    frame["content"]["prompts"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
    assert_eq!(translate(Uuid::new_v4(), &frame).unwrap_err(), UNSUPPORTED);
}

#[tokio::test]
async fn direct_preflight_rejects_provider_sampling_changes_without_sending() {
    let driver = RigDriver::new(RigProviderSettings {
        protocol: RigProtocol::Anthropic,
        base_url: "http://127.0.0.1:1/v1".into(),
        api_key: "synthetic-only".into(),
        model: "claude-sonnet-4-6".into(),
    })
    .unwrap();
    let mut frame = standalone();
    frame["output"] = json!({"kind":"text","format":"plain"});
    let mut native = translate(Uuid::new_v4(), &frame).unwrap();
    native.parameters.max_output_tokens = Some(64);
    driver.validate_direct_request(&native).unwrap();
    native.parameters.temperature = Some(1.5);
    assert!(driver.validate_direct_request(&native).is_err());
}

#[test]
fn deadline_is_the_first_of_all_applicable_limits() {
    let now = Utc::now();
    let mut limits = json!({
        "deadline_at": now + chrono::Duration::seconds(30),
        "duration_ms": 12000, "idle_ms": 2000, "output_bytes": 1000
    });
    let policy = ExecutionPolicy {
        max_stream_bytes: 4096,
        max_message_bytes: 2048,
        stream_close_timeout_seconds: 0.5,
        execution_timeout_seconds: Some(5.0),
        idle_timeout_seconds: Some(3.0),
        ..Default::default()
    };
    constrain_limits(&mut limits, &policy).unwrap();
    assert_eq!(limits["idle_ms"], 2000);
    assert_eq!(limits["output_bytes"], 1000);
    assert_eq!(
        direct_deadline(&limits, now).unwrap(),
        Some(now + chrono::Duration::seconds(5))
    );
    // A later replay gets at most the remaining absolute allowance.
    assert_eq!(
        direct_deadline(&limits, now + chrono::Duration::seconds(28)).unwrap(),
        Some(now + chrono::Duration::seconds(30))
    );
    assert_eq!(
        direct_deadline(&limits, now + chrono::Duration::seconds(30)),
        Err(InferenceError::Deadline)
    );
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_agent_call_rechecks_harness_revision_and_effective_capabilities() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
        "rust_test",
    );
    sqlx::query(
        "INSERT INTO public.harness_execution_configurations(id, provider_code, revision, policy)
         VALUES($1,'internal',7,'{}')
         ON CONFLICT(provider_code) DO UPDATE SET revision=7,policy='{}',deleted_at=NULL",
    )
    .bind(Uuid::new_v4())
    .execute(&mut *tx)
    .await
    .unwrap();
    let mut frame = json!({"direct_target":"driver:internal:7"});
    recheck_target(&mut tx, &frame).await.unwrap();
    assert!(
        target_policy(&mut tx, &frame["direct_target"], Some(&json!(["unknown"])))
            .await
            .is_err()
    );
    sqlx::query(
        "UPDATE public.harness_execution_configurations SET revision=8,
         policy=$1 WHERE provider_code='internal'",
    )
    .bind(json!({"disabled_capabilities":["taskless_runs"]}))
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        recheck_target(&mut tx, &frame).await,
        Err(InferenceError::Forbidden)
    );
    frame["direct_target"] = json!("driver:internal:8");
    assert_eq!(
        recheck_target(&mut tx, &frame).await,
        Err(InferenceError::Forbidden)
    );
    tx.rollback().await.unwrap();
}
