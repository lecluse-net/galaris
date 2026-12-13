use super::super::{NATIVE_TEXT_WORKER, enqueue_round, native_round_subscriber};
use super::{Room, test_pool};
use crate::{
    app::{
        harness::contracts::{AIResult, InferenceError, InferenceRequest, ModelParameters, Output},
        llm::{
            model_admission::{AdmissionError, admit_direct_model, admit_native_codex_model},
            store::{CallAccounting, CallAdmission, InferenceStore, StoreError},
        },
    },
    bridge::openai::codex::FIXTURE_LOCK,
    core::params::crypto::Encryption,
};
use chrono::Utc;
use serde_json::json;
use uuid::Uuid;

const CODEX_ENDPOINT: &str = "https://chatgpt.com/backend-api/codex";

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_native_codex_journal_requires_exact_current_input_and_creates_one_permit() {
    let _fixture = FIXTURE_LOCK.lock().await;
    let pool = test_pool().await;
    let room = Room::create(&pool, CODEX_ENDPOINT).await;
    let round = room.round(&pool).await;
    let encryption =
        Encryption::from_master_key(Some("synthetic native conversation fixture key"), false)
            .unwrap();
    // A fresh synthetic token makes both admissions local. The test stops at
    // the journal boundary and never submits a generation request.
    let credential = encryption.encrypt(
        &json!({
            "access_token": "synthetic-native-access",
            "expires_at": Utc::now().timestamp() + 3600,
        })
        .to_string(),
    );
    sqlx::query(
        "UPDATE llm_providers SET catalog_code='openai-codex', provider_type='openai_codex',
        user_id=$2, subscription_acknowledged=true, oauth_credentials=$3 WHERE id=$1",
    )
    .bind(room.provider_id)
    .bind(room.requester)
    .bind(credential)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE llms SET is_subscription=true WHERE id=$1")
        .bind(room.model_id)
        .execute(&pool)
        .await
        .unwrap();
    let locator = format!(
        "chat:direct:{}:{}:{}",
        room.agent_id, room.requester, room.id
    );
    sqlx::query("UPDATE messenger_rooms SET external_id=$2 WHERE id=$1")
        .bind(room.id)
        .bind(&locator)
        .execute(&pool)
        .await
        .unwrap();
    let input_id: Uuid = sqlx::query_scalar(
        "UPDATE messenger_messages m SET room_id=$2,created_by=$3 FROM conversation_round_messages r
         WHERE r.round_id=$1 AND r.role='input' AND r.message_id=m.id RETURNING m.id",
    ).bind(round.round_id).bind(&locator).bind(room.requester).fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE conversation_rounds SET lease_owner=$2 WHERE id=$1")
        .bind(round.round_id)
        .bind(NATIVE_TEXT_WORKER)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE conversation_round_attempts SET worker_id=$2 WHERE id=$1")
        .bind(round.attempt_id)
        .bind(NATIVE_TEXT_WORKER)
        .execute(&pool)
        .await
        .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("native-codex-{}", room.id.simple()))
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='CHAT_SEND'")
        .bind(role).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(room.requester)
        .bind(role)
        .execute(&pool)
        .await
        .unwrap();
    let outsider: i32 = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id",
    ).bind(format!("native-codex-outsider-{}@example.invalid", room.id.simple()))
        .fetch_one(&pool).await.unwrap();

    let request = InferenceRequest {
        run_id: round.round_id,
        origin: round.origin(),
        llm_id: room.model_id,
        prompt: "Bonjour".into(),
        system_prompt: String::new(),
        history: Vec::new(),
        parameters: ModelParameters::default(),
        output: Output::Text,
        purpose: "conversation.text".into(),
        deadline_seconds: None,
    };
    let store = InferenceStore::new(pool.clone());
    let mut transaction = pool.begin().await.unwrap();
    let id = enqueue_round(&mut transaction, &store, round.clone(), &request)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    let claim = store.claim(id).await.unwrap().unwrap();
    let witness = native_round_subscriber(&pool, id, &request, &claim.authority)
        .await
        .unwrap();
    let native = admit_native_codex_model(&pool, Some(&encryption), &request, &witness)
        .await
        .unwrap();
    let direct = admit_direct_model(&pool, Some(&encryption), room.model_id, room.requester)
        .await
        .unwrap();
    assert!(native.codex.as_ref().unwrap().is_native_round());
    assert!(!direct.codex.as_ref().unwrap().is_native_round());
    let admission = CallAdmission {
        llm_id: room.model_id,
        provider_id: room.provider_id,
        provider_code: native.provider_code.as_deref(),
        provider_name: &native.provider_name,
        model: &native.model_name,
        run_id: request.run_id,
        work_id: None,
        work_attempt_id: None,
        conversation_round_id: Some(round.round_id),
        deep_session_id: None,
        deep_submission_id: None,
        agent_id: Some(room.agent_id),
        purpose: &request.purpose,
        priority: 1,
        codex: native.codex.as_ref(),
    };
    let mut transaction = pool.begin().await.unwrap();
    assert!(matches!(
        store
            .start_native_codex_call_in(
                &mut transaction,
                &claim.lease,
                &request,
                &CallAdmission {
                    codex: direct.codex.as_ref(),
                    ..admission
                },
                None
            )
            .await,
        Err(StoreError::Conflict(_)),
    ));
    transaction.rollback().await.unwrap();

    let mut transaction = pool.begin().await.unwrap();
    sqlx::query("UPDATE llm_providers SET subscription_acknowledged=false WHERE id=$1")
        .bind(room.provider_id)
        .execute(&mut *transaction)
        .await
        .unwrap();
    assert!(matches!(
        store
            .start_native_codex_call_in(&mut transaction, &claim.lease, &request, &admission, None)
            .await,
        Err(StoreError::Admission(AdmissionError::Inference(
            InferenceError::Forbidden
        ))),
    ));
    transaction.rollback().await.unwrap();

    let mut transaction = pool.begin().await.unwrap();
    sqlx::query("UPDATE messenger_messages SET created_by=$2 WHERE id=$1")
        .bind(input_id)
        .bind(outsider)
        .execute(&mut *transaction)
        .await
        .unwrap();
    assert!(matches!(
        store
            .start_native_codex_call_in(&mut transaction, &claim.lease, &request, &admission, None)
            .await,
        Err(StoreError::Admission(AdmissionError::Inference(
            InferenceError::Forbidden
        ))),
    ));
    transaction.rollback().await.unwrap();

    let mut transaction = pool.begin().await.unwrap();
    let call_id = store
        .start_native_codex_call_in(&mut transaction, &claim.lease, &request, &admission, None)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    let receipt: (i32, i32, bool, i64) = sqlx::query_as(
        "SELECT c.user_id, p.provider_id, c.is_subscription,
                (SELECT count(*) FROM llm_calls WHERE inference_attempt_id=c.inference_attempt_id)
         FROM llm_calls c JOIN llm_provider_permits p ON p.call_id=c.id
         WHERE c.id=$1 AND c.conversation_round_id=$2 AND c.status='running'",
    )
    .bind(call_id)
    .bind(round.round_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(receipt, (room.requester, room.provider_id, true, 1));
    store
        .settle_call(
            &claim.lease,
            call_id,
            &AIResult::new(&request),
            CallAccounting {
                is_subscription: true,
                ..CallAccounting::default()
            },
            false,
        )
        .await
        .unwrap();
    sqlx::query("UPDATE llm_providers SET catalog_code=NULL, oauth_credentials=NULL, is_active=false WHERE id=$1")
        .bind(room.provider_id).execute(&pool).await.unwrap();
}
