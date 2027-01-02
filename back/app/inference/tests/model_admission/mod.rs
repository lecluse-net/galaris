use crate::app::inference::rig::ModelDriver;
use super::*;

fn configured_model() -> ConfiguredModel {
    ConfiguredModel {
        llm_id: 1,
        model_name: "synthetic-model".into(),
        model_code: "synthetic".into(),
        context_length: None,
        input_image: false,
        provider_id: 1,
        provider_name: "Synthetic fixture".into(),
        catalog_code: Some("anthropic-api".into()),
        provider_type: "openai_compatible".into(),
        base_url: "http://127.0.0.1:1/v1".into(),
        api_key: Some("synthetic-key".into()),
        has_oauth: false,
        owner_id: None,
        connection_confirmed: false,
        pricing: TokenPricing::default(),
    }
}

#[test]
fn saved_text_provider_selects_exact_legacy_protocol_without_vendor_io() {
    let mut model = ConfiguredModel {
        catalog_code: None,
        base_url: " HTTPS://API.OPENAI.COM/v1/ ".into(),
        model_name: "gpt-4o".into(),
        ..configured_model()
    };
    assert_eq!(
        model.text_protocol().unwrap(),
        (RigProtocol::OpenAiResponses, true)
    );
    assert!(
        model
            .build_api_key_transport(None, TextWire::Native)
            .unwrap()
            .0
            .supports_image_input()
    );
    model.catalog_code = Some("retired-code".into());
    assert_eq!(
        model.text_protocol().unwrap(),
        (RigProtocol::OpenAiChat, true)
    );
    model.catalog_code = Some("groq".into());
    assert_eq!(
        model.text_protocol().unwrap(),
        (
            RigProtocol::for_provider("openai_compatible", Some("groq")).unwrap(),
            false
        ),
    );
    model.catalog_code = Some("elevenlabs".into());
    assert!(model.text_protocol().is_err());

    model.catalog_code = None;
    let custom = RigProtocol::for_provider("openai_compatible", None).unwrap();
    for endpoint in [
        "https://api.openai.com.example.invalid/v1",
        "https://example.invalid/https://api.openai.com/v1",
        "https://api.openai.com@service.example.invalid/v1",
        "https://api.openai.com:443/v1",
        "https://api.openai.com/v1/extra",
        "https://api.openai.com/v1?redirect=example.invalid",
    ] {
        model.base_url = endpoint.into();
        assert_eq!(
            model.text_protocol().unwrap(),
            (custom, false),
            "{endpoint}"
        );
    }
    model.catalog_code = Some("retired-code".into());
    model.base_url = "https://synthetic-gateway.example.invalid/v1".into();
    assert_eq!(model.text_protocol().unwrap(), (custom, false));
    assert!(
        model
            .build_api_key_transport(None, TextWire::Native)
            .is_ok()
    );

    model.catalog_code = None;
    model.base_url = "https://api.perplexity.ai".into();
    assert_eq!(
        model.text_protocol().unwrap(),
        (
            RigProtocol::for_provider("openai_compatible", Some("perplexity")).unwrap(),
            true
        ),
    );
    model.base_url = "https://api.anthropic.com/v1".into();
    assert_eq!(model.text_protocol().unwrap(), (custom, true));

    model.base_url = "https://chatgpt.com/backend-api/codex".into();
    assert!(model.text_protocol().is_err());
    model.provider_type = "openai_chatgpt".into();
    assert!(model.text_protocol().is_err());
    model.provider_type = "ollama".into();
    model.base_url = "http://127.0.0.1:11434".into();
    model.api_key = None;
    assert!(matches!(model.text_protocol().unwrap(),
        (RigProtocol::ManagedChat(provider), false) if provider.provider.code == "ollama"
    ));
    assert!(
        model
            .build_api_key_transport(None, TextWire::Native)
            .is_ok()
    );
}

#[test]
fn python_encrypted_credentials_and_legacy_unencrypted_keys_stay_compatible() {
    let key = Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false)
        .unwrap();
    let fixture = "gAAAAABrFDXnUCCPTwvEAHSvFUTISFUoEyexAtLqD4TdxlFyg4m4iVEkLLhhl6MuZSge-rNAYPHs6Gcmdqm2BM0WE_H3hfoVubC4p3I2Eodr78Se-uNIviK_nsqzUjF4ALHVt1PZig2I";
    assert_eq!(
        provider_credential(Some(fixture), Some(&key)).unwrap(),
        "synthetic-signing-key-for-interop-tests-01",
    );
    assert!(provider_credential(Some(fixture), None).is_err());
    assert_eq!(
        provider_credential(Some("synthetic-provider-key"), Some(&key)).unwrap(),
        "synthetic-provider-key",
    );
}

#[test]
fn cost_uses_rig_total_input_and_sql_rates_per_million() {
    let rates = TokenPricing {
        is_subscription: false,
        input: Some(2.0),
        cached_input: Some(0.5),
        output: Some(5.0),
    };
    let usage = Usage {
        input_tokens: 1100,
        output_tokens: 200,
        cache_read_tokens: 300,
        cache_write_tokens: 100,
        ..Usage::default()
    };
    assert!((rates.cost(&usage).unwrap() - 0.00275).abs() < 1e-10);
    assert_eq!(
        rates.evidence(&usage)["counters"]["cache_write_tokens"],
        100
    );
    assert_eq!(rates.evidence(&usage)["input_includes_cache"], true);
    assert!(
        TokenPricing {
            input: None,
            ..rates
        }
        .cost(&usage)
        .is_none()
    );
}

#[test]
fn cost_evidence_distinguishes_known_free_rates_and_missing_valuation() {
    let free = TokenPricing {
        is_subscription: false,
        input: Some(0.0),
        cached_input: None,
        output: Some(0.0),
    };
    let usage = Usage {
        input_tokens: 4,
        output_tokens: 1,
        ..Usage::default()
    };
    assert_eq!(free.cost(&usage), Some(0.0));
    assert_eq!(free.evidence(&usage)["source"], "pricing");
    assert_eq!(free.evidence(&Usage::default())["source"], "unknown");
    assert_eq!(
        free.evidence(&Usage {
            token_quality: UsageQuality::Exact,
            ..Usage::default()
        })["source"],
        "pricing",
    );
    assert_eq!(
        TokenPricing {
            input: None,
            ..free
        }
        .evidence(&usage)["source"],
        "unknown",
    );
}

#[test]
fn reservations_keep_dialogue_slots_distinct_from_background_work() {
    assert!(!provider_has_capacity(4, 2, (2, 2, 2)));
    assert!(provider_has_capacity(4, 1, (2, 2, 0)));
    assert!(provider_has_capacity(4, 0, (3, 2, 0)));
    assert!(!provider_has_capacity(4, 1, (3, 2, 1)));
    assert!(!provider_has_capacity(1, 0, (1, 0, 0)));
    assert!(provider_has_capacity(1, 2, (0, 0, 0)));
}

#[test]
fn unauthorized_owner_and_unported_oauth_never_receive_an_outbound_transport() {
    let owned = ConfiguredModel {
        owner_id: Some(12),
        ..configured_model()
    };
    assert!(matches!(
        owned.credential_access(ModelAccess::Scoped(Some(13))),
        Err(InferenceError::Forbidden)
    ));

    let oauth = ConfiguredModel {
        owner_id: Some(12),
        has_oauth: true,
        ..configured_model()
    };
    assert!(matches!(
        oauth.credential_access(ModelAccess::Scoped(Some(12))),
        Err(InferenceError::Unavailable(_))
    ));
    let subscription = ConfiguredModel {
        pricing: TokenPricing {
            is_subscription: true,
            ..TokenPricing::default()
        },
        ..configured_model()
    };
    assert!(matches!(
        subscription.credential_access(ModelAccess::Scoped(Some(12))),
        Ok(None)
    ));
}

#[test]
fn only_a_direct_acknowledged_owner_can_use_the_official_codex_subscription() {
    let mut model = ConfiguredModel {
        catalog_code: Some("openai-chatgpt".into()),
        provider_type: "openai_chatgpt".into(),
        base_url: "https://chatgpt.com/backend-api/codex".into(),
        has_oauth: true,
        owner_id: Some(12),
        connection_confirmed: true,
        pricing: TokenPricing {
            is_subscription: true,
            ..TokenPricing::default()
        },
        ..configured_model()
    };
    let owner = ModelAccess::AuthenticatedDirect {
        user_id: 12,
        refresh_oauth: true,
    };
    assert_eq!(
        model.credential_access(owner).unwrap(),
        Some(CodexAccess {
            owner_id: 12,
            dispatch: true,
        })
    );
    // The editable model flag determines billing, independent of OAuth access.
    model.pricing.is_subscription = false;
    assert!(model.credential_access(owner).unwrap().is_some());
    for access in [ModelAccess::Scoped(None), ModelAccess::Scoped(Some(12))] {
        assert!(matches!(
            model.credential_access(access),
            Err(InferenceError::Forbidden)
        ));
    }
    let foreign = ModelAccess::AuthenticatedDirect {
        user_id: 13,
        refresh_oauth: false,
    };
    assert_eq!(
        model.credential_access(foreign),
        Err(InferenceError::ConnectionDenied)
    );
    model.owner_id = None;
    assert_eq!(
        model.credential_access(owner),
        Err(InferenceError::ConnectionDenied)
    );
    model.owner_id = Some(12);
    model.connection_confirmed = false;
    assert_eq!(
        model.credential_access(owner),
        Err(InferenceError::ConnectionDenied)
    );
    model.connection_confirmed = true;
    model.has_oauth = false;
    assert!(matches!(
        model.credential_access(owner),
        Err(InferenceError::Unavailable(_))
    ));
    model.has_oauth = true;
    model.base_url = "https://chatgpt.com.example.invalid/backend-api/codex".into();
    assert!(matches!(
        model.credential_access(owner),
        Err(InferenceError::Unavailable(_))
    ));
    assert_eq!(
        model.credential_access(foreign),
        Err(InferenceError::Forbidden)
    );
}

#[test]
fn native_anthropic_transport_binds_credentials_to_the_admitted_messages_endpoints() {
    let admitted = configured_model().build(None, None).unwrap();
    let messages = admitted.anthropic_request(false).unwrap().build().unwrap();
    assert_eq!(messages.url().path(), "/v1/messages");
    assert!(messages.headers()["x-api-key"].is_sensitive());
    assert_eq!(messages.headers()["anthropic-version"], "2023-06-01");
    let count = admitted.anthropic_request(true).unwrap().build().unwrap();
    assert_eq!(count.url().path(), "/v1/messages/count_tokens");

    let custom = ConfiguredModel {
        catalog_code: None,
        ..configured_model()
    };
    assert!(
        custom
            .build(None, None)
            .unwrap()
            .anthropic_request(false)
            .is_err()
    );
}

async fn disposable_postgres() -> PgPool {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").expect(
        "Set GALARIS_INFERENCE_TEST_DATABASE_URL to the disposable test PostgreSQL URL",
    );
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    pool
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_capped_requester_and_provider_limits_are_enforced_before_physical_admission()
{
    let pool = disposable_postgres().await;
    let suffix = Uuid::new_v4().simple().to_string();
    let mut transaction = pool.begin().await.unwrap();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers (name, base_url, max_concurrent_calls)
         VALUES ($1, 'http://127.0.0.1:1/v1', 1) RETURNING id",
    )
    .bind(format!("Budget provider {suffix}"))
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    let model: i32 = sqlx::query_scalar(
        "INSERT INTO llms (llm_provider_id, code, llm_name, label)
         VALUES ($1, $2, 'synthetic-model', 'Budget model') RETURNING id",
    )
    .bind(provider)
    .bind(format!("budget-{suffix}"))
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    transaction.commit().await.unwrap();

    // Pause Work after its shared model read, before its provider read.
    // Chat must still admit without waiting for Work to release the model.
    let mut work = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM llms WHERE id=$1 FOR SHARE")
        .bind(model)
        .fetch_one(&mut *work)
        .await
        .unwrap();
    let mut transaction = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL lock_timeout='2s'")
        .execute(&mut *transaction)
        .await
        .unwrap();
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO users (email, hashed_password, is_active)
         VALUES ($1, 'synthetic', true) RETURNING id",
    )
    .bind(format!("model-budget-{suffix}@example.invalid"))
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    sqlx::query("INSERT INTO llm_user_budgets (user_id, monthly_limit) VALUES ($1, 0)")
        .bind(user)
        .execute(&mut *transaction)
        .await
        .unwrap();
    assert!(matches!(
        budget::check(&mut transaction, user).await,
        Err(AdmissionError::BudgetExhausted),
    ));
    assert!(matches!(
        lock_physical_admission(&mut transaction, provider, model, 2, Some(user), None, None)
            .await,
        Err(AdmissionError::BudgetExhausted),
    ));
    sqlx::query("UPDATE llm_user_budgets SET monthly_limit = 0.001 WHERE user_id = $1")
        .bind(user)
        .execute(&mut *transaction)
        .await
        .unwrap();
    let started =
        lock_physical_admission(&mut transaction, provider, model, 2, Some(user), None, None)
            .await
            .unwrap();
    let session_start: DateTime<Utc> = sqlx::query_scalar(
        "SELECT session_started_at FROM llm_user_budgets WHERE user_id = $1",
    )
    .bind(user)
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    assert_eq!(session_start, started);

    // The provider stays exclusive for capacity checks; even after Work
    // releases its own lock, model edits cannot invalidate the admission.
    work.rollback().await.unwrap();
    for (sql, id) in [
        (
            "SELECT id FROM llm_providers WHERE id=$1 FOR SHARE SKIP LOCKED",
            provider,
        ),
        (
            "SELECT id FROM llms WHERE id=$1 FOR NO KEY UPDATE SKIP LOCKED",
            model,
        ),
    ] {
        assert!(
            sqlx::query(sql)
                .bind(id)
                .fetch_optional(&pool)
                .await
                .unwrap()
                .is_none()
        );
    }

    let running_call =
        running_background_call(&mut transaction, user, model, provider, started).await;
    assert!(matches!(
        lock_physical_admission(&mut transaction, provider, model, 2, Some(user), None, None)
            .await,
        Err(AdmissionError::ProviderCapacity),
    ));
    release_permit(&mut transaction, running_call)
        .await
        .unwrap();
    assert!(matches!(
        lock_physical_admission(&mut transaction, provider, model, 2, Some(user), None, None)
            .await,
        Err(AdmissionError::BudgetBusy),
    ));
    sqlx::query(
        "UPDATE llm_calls SET status = 'failed', inference_cost = 0.002,
                deleted_at = clock_timestamp() WHERE id = $1",
    )
    .bind(running_call)
    .execute(&mut *transaction)
    .await
    .unwrap();
    assert!(matches!(
        budget::check(&mut transaction, user).await,
        Err(AdmissionError::BudgetExhausted),
    ));
    transaction.rollback().await.unwrap();
    sqlx::query("DELETE FROM llms WHERE id=$1")
        .bind(model)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM llm_providers WHERE id=$1")
        .bind(provider)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_codex_rechecks_confirmation_owner_and_credential_before_permit() {
    let _fixture = codex::FIXTURE_LOCK.lock().await;
    let pool = disposable_postgres().await;
    let mut transaction = pool.begin().await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let owner: i32 = sqlx::query_scalar(
        "INSERT INTO users (email, hashed_password, is_active)
         VALUES ($1, 'synthetic', true) RETURNING id",
    )
    .bind(format!("codex-owner-{suffix}@example.invalid"))
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers (name, catalog_code, provider_type, base_url, user_id,
                                    subscription_acknowledged, oauth_credentials)
         VALUES ($1, 'openai-chatgpt', 'openai_chatgpt', 'https://chatgpt.com/backend-api/codex',
                 $2, true, 'synthetic-opaque-ciphertext') RETURNING id",
    )
    .bind(format!("Codex fixture {suffix}"))
    .bind(owner)
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    let model: i32 = sqlx::query_scalar(
        "INSERT INTO llms (llm_provider_id, code, llm_name, label, is_subscription)
         VALUES ($1, $2, 'gpt-synthetic', 'Codex fixture', true) RETURNING id",
    )
    .bind(provider)
    .bind(format!("codex-{suffix}"))
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    assert!(
        !lock_connection_denial(&mut transaction, model, owner)
            .await
            .unwrap()
    );
    assert!(
        lock_connection_denial(&mut transaction, model, owner + 1)
            .await
            .unwrap()
    );
    let mut proof = CodexAdmission {
        access: CodexAccess {
            owner_id: owner,
            dispatch: false,
        },
        origin: CodexOrigin::Standalone,
        provider_id: provider,
        llm_id: model,
        model_name_digest: Sha256::digest(b"gpt-synthetic").into(),
        credential_revision: codex::current_credential_revision(
            &mut transaction,
            provider,
            owner,
        )
        .await
        .unwrap(),
        rejected_binding: None,
        is_rejected_call_retry: false,
    };
    assert!(matches!(
        lock_physical_admission(
            &mut transaction,
            provider,
            model,
            1,
            Some(owner),
            None,
            Some(&proof)
        )
        .await,
        Err(AdmissionError::Inference(InferenceError::Forbidden)),
    ));
    proof.access.dispatch = true;
    // A second personal account holds the last slot. Its permit remains
    // physical even after the connection is soft-deleted.
    let second_owner: i32 = sqlx::query_scalar(
        "INSERT INTO users (email, hashed_password, is_active)
         VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("second-{suffix}@example.invalid"))
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    let second: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers (name, catalog_code, provider_type, base_url, user_id, max_concurrent_calls)
         VALUES ($1, 'openai-chatgpt', 'openai_chatgpt', 'https://example.invalid', $2, 1) RETURNING id",
    )
    .bind(format!("Second fixture {suffix}"))
    .bind(second_owner)
    .fetch_one(&mut *transaction).await.unwrap();
    let second_model: i32 = sqlx::query_scalar(
        "INSERT INTO llms (llm_provider_id, code, llm_name, label, is_subscription)
         VALUES ($1, $2, 'gpt-synthetic', 'Second model', true) RETURNING id",
    )
    .bind(second)
    .bind(format!("second-{suffix}"))
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    let running = running_background_call(
        &mut transaction,
        second_owner,
        second_model,
        second,
        Utc::now(),
    )
    .await;
    sqlx::query("DELETE FROM llm_chatgpt_settings")
        .execute(&mut *transaction)
        .await
        .unwrap();
    for retired in [false, true] {
        if retired {
            crate::app::llm::provider_capacity::configure(&mut transaction, 1)
                .await
                .unwrap();
            sqlx::query("UPDATE llm_providers SET deleted_at=now() WHERE id=$1")
                .bind(second)
                .execute(&mut *transaction)
                .await
                .unwrap();
        }
        assert!(matches!(
            lock_physical_admission(
                &mut transaction,
                provider,
                model,
                1,
                Some(owner),
                None,
                Some(&proof)
            )
            .await,
            Err(AdmissionError::ProviderCapacity)
        ));
    }
    let unlocked: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(5497933, 1)")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!unlocked);
    crate::app::llm::provider_capacity::configure(&mut transaction, 0)
        .await
        .unwrap();
    lock_physical_admission(
        &mut transaction,
        provider,
        model,
        1,
        Some(owner),
        None,
        Some(&proof),
    )
    .await
    .unwrap();
    crate::app::llm::provider_capacity::configure(&mut transaction, 1)
        .await
        .unwrap();
    release_permit(&mut transaction, running).await.unwrap();
    let native_request: InferenceRequest = serde_json::from_value(json!({
        "run_id": Uuid::new_v4(),
        "llm_id": model,
        "origin": {"kind": "conversation", "round_id": Uuid::new_v4()},
        "prompt": "Synthetic conversation",
        "purpose": "conversation.text",
    }))
    .unwrap();
    assert!(matches!(
        lock_native_codex_physical_admission(
            &mut transaction,
            &native_request,
            provider,
            1,
            &proof
        )
        .await,
        Err(AdmissionError::Inference(InferenceError::Forbidden)),
    ));
    assert!(matches!(
        lock_physical_admission(
            &mut transaction,
            provider,
            model,
            1,
            None,
            None,
            Some(&proof)
        )
        .await,
        Err(AdmissionError::Inference(InferenceError::Forbidden)),
    ));
    assert!(
        lock_physical_admission(
            &mut transaction,
            provider,
            model,
            1,
            Some(owner),
            None,
            None
        )
        .await
        .is_err()
    );
    assert!(
        lock_physical_admission(
            &mut transaction,
            provider,
            model,
            1,
            Some(owner),
            None,
            Some(&proof)
        )
        .await
        .is_ok()
    );

    sqlx::query("UPDATE llms SET is_subscription = false WHERE id = $1")
        .bind(model)
        .execute(&mut *transaction)
        .await
        .unwrap();
    // Changing how a call is billed must not invalidate an otherwise
    // unchanged connection or the live authority for a continuation.
    assert!(
        lock_physical_admission(
            &mut transaction,
            provider,
            model,
            1,
            Some(owner),
            None,
            Some(&proof)
        )
        .await
        .is_ok()
    );

    sqlx::query("UPDATE llms SET llm_name = 'gpt-new-synthetic' WHERE id = $1")
        .bind(model)
        .execute(&mut *transaction)
        .await
        .unwrap();
    assert!(matches!(
        lock_physical_admission(
            &mut transaction,
            provider,
            model,
            1,
            Some(owner),
            None,
            Some(&proof)
        )
        .await,
        Err(AdmissionError::Inference(InferenceError::Unavailable(_))),
    ));
    sqlx::query("UPDATE llms SET llm_name = 'gpt-synthetic' WHERE id = $1")
        .bind(model)
        .execute(&mut *transaction)
        .await
        .unwrap();

    sqlx::query("UPDATE llm_providers SET oauth_credentials = 'rotated-synthetic-ciphertext' WHERE id = $1")
        .bind(provider)
        .execute(&mut *transaction)
        .await
        .unwrap();
    assert!(matches!(
        lock_physical_admission(
            &mut transaction,
            provider,
            model,
            1,
            Some(owner),
            None,
            Some(&proof)
        )
        .await,
        Err(AdmissionError::Inference(InferenceError::Unavailable(_))),
    ));
    proof.credential_revision =
        codex::current_credential_revision(&mut transaction, provider, owner)
            .await
            .unwrap();
    sqlx::query("UPDATE llm_providers SET subscription_acknowledged = false WHERE id = $1")
        .bind(provider)
        .execute(&mut *transaction)
        .await
        .unwrap();
    assert!(
        lock_connection_denial(&mut transaction, model, owner)
            .await
            .unwrap()
    );
    assert!(matches!(
        lock_physical_admission(
            &mut transaction,
            provider,
            model,
            1,
            Some(owner),
            None,
            Some(&proof)
        )
        .await,
        Err(AdmissionError::Inference(
            InferenceError::ConnectionDenied
        )),
    ));
    sqlx::query("UPDATE llm_providers SET base_url = 'https://example.invalid' WHERE id = $1")
        .bind(provider)
        .execute(&mut *transaction)
        .await
        .unwrap();
    assert!(
        !lock_connection_denial(&mut transaction, model, owner)
            .await
            .unwrap()
    );
    transaction.rollback().await.unwrap();
}
