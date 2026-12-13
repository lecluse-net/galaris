use super::super::insert_permit;
use super::*;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

#[test]
fn decision_selector_names_one_exact_profile_and_usage() {
    assert_eq!(
        selector_profile("synthetic/decision/default"),
        Ok("synthetic")
    );
    for selector in [
        "synthetic",
        "synthetic/text/default",
        "synthetic/decision/default/",
        "synthetic/DECISION/default",
        "/decision/default",
        "nested/synthetic/decision/default",
    ] {
        assert!(matches!(
            selector_profile(selector),
            Err(InferenceError::InvalidRequest(_))
        ));
    }
}

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_decision_admission_checks_frozen_scope_model_binding_and_capacity() {
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    crate::app::llm::fixture_catalog::with_catalog_slot(&pool, "openrouter", exercise_decision_admission(pool.clone())).await;
}

async fn exercise_decision_admission(pool: sqlx::PgPool) {
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let suffix = Uuid::new_v4().simple().to_string();
    let mut users = Vec::new();
    for label in ["owner", "other"] {
        users.push(sqlx::query_scalar::<_, i32>(
            "INSERT INTO users (email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id",
        ).bind(format!("decision-{label}-{suffix}@example.invalid")).fetch_one(&pool).await.unwrap());
    }
    let [owner, other] = users.as_slice() else {
        unreachable!()
    };
    let (owner, other) = (*owner, *other);
    let encryption =
        Encryption::from_master_key(Some("synthetic decision profile fixture key"), false).unwrap();
    let key = encryption.encrypt("synthetic-decision-provider-token");
    let provider_id: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,catalog_code,base_url,api_key,user_id,max_concurrent_calls,configuration)
         VALUES($1,'openrouter','http://127.0.0.1:1/api/v1',$2,$3,1,'{\"route\":\"synthetic\"}') RETURNING id",
    ).bind(format!("Decision {suffix}")).bind(key).bind(owner).fetch_one(&pool).await.unwrap();
    let text_provider_id: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,base_url) VALUES($1,'http://127.0.0.1:1/v1') RETURNING id",
    )
    .bind(format!("Text {suffix}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let decision_id: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
         VALUES($1,$2,'synthetic-decision','Decision','decision','[\"decision\"]') RETURNING id",
    ).bind(provider_id).bind(format!("decision-{suffix}")).fetch_one(&pool).await.unwrap();
    let text_id: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label)
         VALUES($1,$2,'synthetic-text','Text') RETURNING id",
    )
    .bind(text_provider_id)
    .bind(format!("text-{suffix}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let code = format!("decision-profile-{suffix}");
    let profile_id: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,decision_llm_id,text_standard_llm_id,text_standard_reasoning_effort,created_at,updated_at)
         VALUES($1,'Synthetic decision',$2,$3,' Minimal ',now(),now()) RETURNING id",
    ).bind(&code).bind(decision_id).bind(text_id).fetch_one(&pool).await.unwrap();
    let selector = format!("{code}/decision/default");

    assert!(matches!(
        resolve_decision_profile(&pool, Some(&encryption), &selector, other, true).await,
        Err(InferenceError::Forbidden)
    ));
    let binding = resolve_decision_profile(&pool, Some(&encryption), &selector, owner, true)
        .await
        .unwrap();
    assert_eq!(binding.profile_id, Some(profile_id));
    assert_eq!(binding.primary_llm_id(), decision_id);
    assert_eq!(binding.text_fallback_llm_id(), Some(text_id));
    assert_eq!(binding.reasoning_effort.as_deref(), Some("low"));
    let frozen = serde_json::to_string(&binding).unwrap();
    assert!(!frozen.contains("synthetic-decision-provider-token"));
    assert!(!frozen.contains("127.0.0.1"));
    assert_eq!(
        serde_json::from_str::<DecisionProfileBinding>(&frozen).unwrap(),
        binding
    );
    let primary = admit_decision_primary(&pool, Some(&encryption), &binding, owner)
        .await
        .unwrap();
    let (fallback, second) = admit_decision_text(&pool, Some(&encryption), &binding, owner)
        .await
        .unwrap();
    assert_eq!(primary.proof.model_name(), "synthetic-decision");
    assert_eq!(primary.proof.provider_id(), provider_id);
    assert_eq!(fallback.model_name, "synthetic-text");
    assert_eq!(second.llm_id(), text_id);
    assert!(second.is_text_fallback());
    assert!(matches!(
        admit_decision_primary(&pool, Some(&encryption), &binding, other).await,
        Err(InferenceError::Forbidden)
    ));

    // Lab binds one explicit Decision model to exactly one evaluation run,
    // even if another run or a profile happens to select the same model.
    let run = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    let lab = resolve_lab_in(&mut tx, owner, decision_id, run).await.unwrap().unwrap();
    let another = resolve_lab_in(&mut tx, owner, decision_id, Uuid::new_v4()).await.unwrap().unwrap();
    assert!(resolve_lab_in(&mut tx, owner, text_id, run).await.unwrap().is_none());
    assert!(resolve_lab_in(&mut tx, other, decision_id, run).await.unwrap().is_none());
    tx.commit().await.unwrap();
    assert_eq!(lab.lab_run(), Some(run));
    assert!(!lab.is_direct_profile() && !lab.has_alternate());
    let mut altered = lab.clone();
    altered.text_fallback = binding.text_fallback.clone();
    assert!(altered.lab_run().is_none());
    let lab_model = admit_decision_primary(&pool, Some(&encryption), &lab, owner)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    for wrong_source in [&binding, &another, &altered] {
        assert!(matches!(
            lock_decision_admission(&mut tx, wrong_source, &lab_model.proof, owner, 1).await,
            Err(AdmissionError::Inference(InferenceError::Forbidden))
        ));
    }
    assert!(lock_decision_admission(&mut tx, &lab, &lab_model.proof, owner, 1).await.is_ok());
    tx.rollback().await.unwrap();

    let mut transaction = pool.begin().await.unwrap();
    assert!(
        lock_decision_admission(&mut transaction, &binding, &primary.proof, owner, 1)
            .await
            .is_ok()
    );
    assert!(
        lock_decision_admission(&mut transaction, &binding, &second, owner, 1)
            .await
            .is_ok()
    );
    assert!(matches!(
        lock_decision_admission(&mut transaction, &binding, &primary.proof, other, 1).await,
        Err(AdmissionError::Inference(InferenceError::Forbidden))
    ));
    transaction.rollback().await.unwrap();

    let mut transaction = pool.begin().await.unwrap();
    sqlx::query("UPDATE llm_providers SET configuration='{}' WHERE id=$1")
        .bind(provider_id)
        .execute(&mut *transaction)
        .await
        .unwrap();
    assert!(matches!(
        lock_decision_admission(&mut transaction, &binding, &primary.proof, owner, 1).await,
        Err(AdmissionError::Inference(CHANGED_MODEL))
    ));
    transaction.rollback().await.unwrap();

    let mut transaction = pool.begin().await.unwrap();
    sqlx::query("UPDATE llm_providers SET api_key='replacement-synthetic-token' WHERE id=$1")
        .bind(provider_id)
        .execute(&mut *transaction)
        .await
        .unwrap();
    assert!(matches!(
        lock_decision_admission(&mut transaction, &binding, &primary.proof, owner, 1).await,
        Err(AdmissionError::Inference(CHANGED_MODEL))
    ));
    transaction.rollback().await.unwrap();

    let mut transaction = pool.begin().await.unwrap();
    sqlx::query("UPDATE llm_profiles SET decision_fallback_policy='disabled' WHERE id=$1")
        .bind(profile_id)
        .execute(&mut *transaction)
        .await
        .unwrap();
    assert!(matches!(
        lock_decision_admission(&mut transaction, &binding, &second, owner, 1).await,
        Err(AdmissionError::Inference(CHANGED_PROFILE))
    ));
    transaction.rollback().await.unwrap();

    let mut transaction = pool.begin().await.unwrap();
    let call_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO llm_calls(id,user_id,llm_id,provider_name,requested_model,effective_model,
            status,stream,request_messages,prompt,system_prompt,response_text,reasoning,tool_calls,usage,
            input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,duration,
            started_at,created_at,updated_at)
         VALUES($1,$2,$3,'Synthetic','synthetic-decision','synthetic-decision',
            'running',false,'[]','','','','','[]','{}',0,0,0,0,0,0,0,now(),now(),now())",
    ).bind(call_id).bind(owner).bind(decision_id).execute(&mut *transaction).await.unwrap();
    insert_permit(&mut transaction, call_id, provider_id, 1)
        .await
        .unwrap();
    assert!(matches!(
        lock_decision_admission(&mut transaction, &binding, &primary.proof, owner, 1).await,
        Err(AdmissionError::ProviderCapacity)
    ));
    transaction.rollback().await.unwrap();

    sqlx::query("UPDATE llm_profiles SET decision_llm_id=$2 WHERE id=$1")
        .bind(profile_id)
        .bind(text_id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        resolve_decision_profile(&pool, Some(&encryption), &selector, owner, false).await,
        Err(InferenceError::ModelNotFound)
    ));
    sqlx::query("UPDATE llms SET service_capabilities='[\"decision\",\"chat\"]' WHERE id=$1")
        .bind(decision_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE llm_profiles SET decision_llm_id=$2,text_standard_llm_id=$2 WHERE id=$1")
        .bind(profile_id)
        .bind(decision_id)
        .execute(&pool)
        .await
        .unwrap();
    let shared = resolve_decision_profile(&pool, Some(&encryption), &selector, owner, false)
        .await
        .unwrap();
    // Both configured legs can use the same model through distinct protocols.
    assert_eq!(shared.text_fallback_llm_id(), Some(shared.primary_llm_id()));
    sqlx::query(
        "UPDATE llm_providers SET catalog_code=NULL,api_key=NULL,is_active=false WHERE id=$1",
    )
    .bind(provider_id)
    .execute(&pool)
    .await
    .unwrap();
}
