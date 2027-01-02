use std::{
    fs::DirBuilder,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use futures_util::StreamExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::{EmbeddedOrigin, Fixture, WIRE_MODEL, assert_denied};
use crate::{
    app::{
        conversation::approval_wait::holds_request,
        inference::contracts::{
            InferenceDriver, InferenceError, InferenceRequest, ModelParameters, Output,
        },
        orchestration::{
            checkpoint::Checkpoint,
            claude::{
                ApprovalReceipt, ClaudeConfig, ClaudeDriver, ClaudeGrant, DirectoryProposal,
                PendingToolSession, SessionReceipt,
            },
        },
        services::team_directory,
        orchestration::work::inference::WorkClaim,
    },
    core::crypto::Encryption,
};

const TOOL_CALL: &str = "toolu_synthetic_proposal";

pub(in crate::app::orchestration::embedded_calls) async fn qualify_ask(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    gateway: &str,
    encryption: &Arc<Encryption>,
    requester: i32,
    work: &WorkClaim,
    binary: PathBuf,
    generation_requests: &AtomicUsize,
    count_requests: &AtomicUsize,
) {
    let fixture = Fixture::create(pool, requester, work).await;
    let claim = &fixture.claim;
    let mut db = pool.begin().await.unwrap();
    let tool_policy = sqlx::query(
        "UPDATE public.connection_function_state f SET state = 'ask'
         FROM public.connections c JOIN public.services s ON s.id=c.service_id AND s.code='agent'
         WHERE f.connection_id=c.id AND c.id=ANY($1)
           AND f.capability_kind='tool' AND f.function_name='team_list'",
    )
    .bind(&fixture.connections)
    .execute(&mut *db)
    .await
    .unwrap();
    assert_eq!(tool_policy.rows_affected(), 1);
    let (token, scope) = EmbeddedOrigin::from_deep(claim, Some(WIRE_MODEL.into()))
        .mint_team_directory_proposal(&mut db, encryption)
        .await
        .unwrap();
    let scope: team_directory::PolicyScope = scope.into();
    db.commit().await.unwrap();

    let scratch = PathBuf::from(std::env::var_os("TMPDIR").expect("container scratch path"))
        .join(format!("claude-gateway-ask-{}", claim.submission_id));
    DirBuilder::new().mode(0o700).create(&scratch).unwrap();
    let receipt = ApprovalReceipt::default();
    let completed_session = SessionReceipt::default();
    let config = ClaudeConfig::new(
        binary,
        scratch.clone(),
        gateway.parse().unwrap(),
        WIRE_MODEL.into(),
        ClaudeGrant::new(claim.submission_id, claim.model_id, token.clone()),
    )
    .unwrap()
    .retain_text_session(None, completed_session.clone())
    .mount_team_directory_proposals(DirectoryProposal::new(
        pool.clone(),
        Arc::clone(encryption),
        claim.clone(),
        scope,
        receipt.clone(),
    ));
    let request = InferenceRequest {
        run_id: claim.submission_id,
        llm_id: claim.model_id,
        origin: claim.origin(),
        prompt: "Synthetic question".into(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: "conversation.deep".into(),
        deadline_seconds: None,
    };

    let generations = generation_requests.load(Ordering::SeqCst);
    let counts = count_requests.load(Ordering::SeqCst);
    assert_eq!(fixture.physical_calls(pool).await, 0);
    // The owner has direct dialogue permission. The proposal does not need
    // team rows, so this independent lock detects even an attempted read.
    let mut blocked_directory = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE public.agent_groups IN ACCESS EXCLUSIVE MODE NOWAIT")
        .execute(&mut *blocked_directory)
        .await
        .unwrap();
    let events = tokio::time::timeout(
        Duration::from_secs(30),
        ClaudeDriver::new(config)
            .stream(request)
            .collect::<Vec<_>>(),
    )
    .await;
    blocked_directory.rollback().await.unwrap();
    std::fs::remove_dir_all(&scratch).unwrap();
    let events = events.expect("the CLI must park while team directory reads are blocked");
    assert_eq!(events.len(), 1);
    match events.into_iter().next().unwrap() {
        Err(error) => assert_eq!(
            error,
            InferenceError::Unavailable("Claude Deep is waiting for tool approval.")
        ),
        Ok(_) => panic!("a parked proposal emitted an ordinary driver event"),
    }
    assert!(completed_session.take().is_none());

    let request_id = receipt
        .request_id()
        .expect("the host observed the committed approval");
    let (state, lease_cleared, response, admission, checkpoint): (
        String,
        bool,
        Option<Uuid>,
        Value,
        String,
    ) = sqlx::query_as(
        "SELECT state, lease_token IS NULL AND lease_until IS NULL, response_message_id,
                    inference_admission, encrypted_checkpoint
             FROM public.deep_submissions WHERE id=$1 AND session_id=$2",
    )
    .bind(claim.submission_id)
    .bind(claim.session_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(state, "waiting_approval");
    assert!(lease_cleared);
    assert!(response.is_none());
    assert_eq!(admission["tool_call_limit"], 2);
    assert_eq!(admission["tool_calls_used"], 1);
    assert_eq!(admission["request_limit"], json!(claim.request_limit));
    let sealed = Checkpoint::read_encrypted(
        &checkpoint,
        encryption,
        claim.driver.code(),
        &claim.submission_id.to_string(),
    )
    .unwrap();
    assert_eq!(sealed.status(), "waiting_for_authorization");
    let snapshot = sealed.into_value();
    let pending = &snapshot["data"]["rust_pending_team_list"];
    let arguments = json!({"search":"synthetic approval target","limit":1});
    assert_eq!(pending["request_id"], json!(request_id));
    assert_eq!(pending["call"]["provider_id"], TOOL_CALL);
    assert_eq!(pending["call"]["arguments"], arguments);
    assert!(pending["resolution"].is_null());
    assert!(!checkpoint.contains(TOOL_CALL));
    assert!(!checkpoint.contains("Synthetic question"));
    let stored_tape = &pending["tape"];
    let tape: PendingToolSession = serde_json::from_value(stored_tape.clone())
        .expect("the encrypted wait retains the pinned SDK's suspended session");
    assert_eq!(stored_tape["provider_id"], TOOL_CALL);
    assert_eq!(stored_tape["arguments"], arguments);
    assert!(!tape.id().is_nil());
    assert!(
        tape.prior_tools(TOOL_CALL, arguments.as_object().unwrap())
            .unwrap()
            .is_empty()
    );
    let transcript = stored_tape["transcript"].as_str().unwrap();
    assert!(!transcript.contains("This team directory read is awaiting approval."));
    assert!(!transcript.contains(&request_id.to_string()));
    let placeholder: Value = serde_json::from_str(transcript.lines().last().unwrap()).unwrap();
    assert_eq!(placeholder["sessionId"], json!(tape.id()));
    let pending_result = &placeholder["message"]["content"][0];
    assert_eq!(pending_result["type"], "tool_result");
    assert_eq!(pending_result["tool_use_id"], TOOL_CALL);
    assert_eq!(pending_result["is_error"], true);

    let context = format!(
        "deep:{}:submission:{}",
        claim.session_id, claim.submission_id
    );
    let approval: (String, String, String, i32, i32, i32, bool) = sqlx::query_as(
        "SELECT status, mode, capability_name, approver_user_id, service_id, connection_id,
                encrypted_receipt IS NULL AND claimed_at IS NULL AND finished_at IS NULL
         FROM public.service_action_authorizations WHERE id=$1 AND agent_id=$2 AND context_key=$3",
    )
    .bind(request_id)
    .bind(claim.agent_id)
    .bind(&context)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        approval,
        (
            "pending".to_owned(),
            "ask".to_owned(),
            team_directory::NAME.to_owned(),
            requester,
            scope.service_id,
            scope.connection_id,
            true,
        )
    );
    let reservations: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.service_action_authorizations WHERE agent_id=$1 AND context_key=$2",
    ).bind(claim.agent_id).bind(&context).fetch_one(pool).await.unwrap();
    assert_eq!(reservations, 1);
    let mut db = pool.begin().await.unwrap();
    assert!(
        holds_request(
            &mut db,
            encryption,
            claim.agent_id,
            claim.session_id,
            claim.submission_id,
            request_id,
            scope,
            Some(requester),
        )
        .await
        .unwrap()
    );
    db.commit().await.unwrap();

    let (call_id, call_status, finish_reason, terminal_events): (Uuid, String, String, i64) =
        sqlx::query_as(
            "SELECT c.id, c.status, c.finish_reason,
                    (SELECT count(*) FROM public.llm_call_events e
                     WHERE e.call_id=c.id AND e.payload->>'kind'='result')
             FROM public.llm_calls c WHERE c.deep_session_id=$1 AND c.deep_submission_id=$2
               AND c.agent_run_id=$2 AND c.agent_id=$3 AND c.llm_id=$4 AND c.requester_user_id=$5",
        )
        .bind(claim.session_id)
        .bind(claim.submission_id)
        .bind(claim.agent_id)
        .bind(claim.model_id)
        .bind(requester)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(call_status, "completed");
    assert_eq!(finish_reason, "tool_use");
    assert_eq!(terminal_events, 1);
    let followup = json!({
        "model": WIRE_MODEL, "stream": true, "max_tokens": 64,
        "tools":[{"name":team_directory::WIRE_NAME,"input_schema":team_directory::input_schema()}],
        "messages":[
            {"role":"user","content":"Synthetic question"},
            {"role":"assistant","content":[
                {"type":"tool_use","id":TOOL_CALL,"name":team_directory::WIRE_NAME,"input":arguments}
            ]},
            {"role":"user","content":[
                {"type":"tool_result","tool_use_id":TOOL_CALL,"is_error":true,
                 "content":[{"type":"text","text":"Synthetic approval required"}]}
            ]}
        ]
    });
    assert_denied(client, base, &token, &followup).await;
    assert_eq!(generation_requests.load(Ordering::SeqCst), generations + 1);
    assert_eq!(count_requests.load(Ordering::SeqCst), counts);
    assert_eq!(fixture.physical_calls(pool).await, 1);

    let mut cleanup = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM public.llm_calls WHERE id=$1 AND deep_submission_id=$2")
        .bind(call_id)
        .bind(claim.submission_id)
        .execute(&mut *cleanup)
        .await
        .unwrap();
    sqlx::query("DELETE FROM public.service_action_authorizations WHERE id=$1 AND context_key=$2")
        .bind(request_id)
        .bind(&context)
        .execute(&mut *cleanup)
        .await
        .unwrap();
    cleanup.commit().await.unwrap();
    fixture.remove(pool).await;
}
