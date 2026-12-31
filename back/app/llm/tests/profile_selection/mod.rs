use uuid::Uuid;

use super::*;

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_standalone_profile_selection_freezes_only_the_exact_configured_alternate() {
    let database_url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPool::connect(&database_url).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    assert_eq!(
        resolve_standalone(&pool, Some(-1), 1, Some(LOW.model), "agent.exec", true)
            .await
            .unwrap(),
        StandaloneProfileSelection::default(),
    );
    let mut transaction = pool.begin().await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO users (email, hashed_password, is_active)
         VALUES ($1, 'synthetic', true) RETURNING id",
    )
    .bind(format!("profile-selection-{suffix}@example.invalid"))
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO titles (label, gender) VALUES ('Profile fixture', 'X') RETURNING id",
    )
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers (name, base_url)
         VALUES ($1, 'http://127.0.0.1:1/v1') RETURNING id",
    )
    .bind(format!("Profile fixture {suffix}"))
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    let models = sqlx::query_scalar::<_, i32>(
        "INSERT INTO llms (llm_provider_id, code, llm_name, label)
         VALUES ($1, $2, 'primary', 'Primary'), ($1, $3, 'shared', 'Shared'),
                ($1, $4, 'explicit', 'Explicit') RETURNING id",
    )
    .bind(provider)
    .bind(format!("primary-{suffix}"))
    .bind(format!("shared-{suffix}"))
    .bind(format!("explicit-{suffix}"))
    .fetch_all(&mut *transaction)
    .await
    .unwrap();
    let [primary, shared, explicit]: [i32; 3] = models.try_into().unwrap();
    sqlx::query(
        "UPDATE llm_profiles SET is_default_fallback = false WHERE is_default_fallback",
    )
    .execute(&mut *transaction)
    .await
    .unwrap();
    let profiles = sqlx::query_scalar::<_, i32>(
        "INSERT INTO llm_profiles
            (code, label, created_at, updated_at, is_default_fallback,
             text_low_llm_id, text_low_reasoning_effort, text_high_llm_id,
             text_high_reasoning_effort, text_standard_reasoning_effort)
         VALUES ($1, 'Primary', now(), now(), false, $4, ' Medium ', $4, 'high', 'max'),
                ($2, 'Shared', now(), now(), true, $5, 'minimal', $6, 'high', null),
                ($3, 'Explicit', now(), now(), false, $6, 'max', null, null, null)
         RETURNING id",
    )
    .bind(format!("primary-{suffix}"))
    .bind(format!("shared-{suffix}"))
    .bind(format!("explicit-{suffix}"))
    .bind(primary)
    .bind(shared)
    .bind(explicit)
    .fetch_all(&mut *transaction)
    .await
    .unwrap();
    let [primary_profile, shared_profile, explicit_profile]: [i32; 3] =
        profiles.try_into().unwrap();
    let agents = sqlx::query_scalar::<_, i32>(
        "INSERT INTO agents (user_id, title_id, first_name, last_name, code, profile_id,
                              fallback_profile_id)
         VALUES ($1, $2, 'Fixture', 'Shared fallback', $3, null, null),
                ($1, $2, 'Fixture', 'Explicit fallback', $4, $5, $6) RETURNING id",
    )
    .bind(user)
    .bind(title)
    .bind(format!("shared-{suffix}"))
    .bind(format!("explicit-{suffix}"))
    .bind(primary_profile)
    .bind(explicit_profile)
    .fetch_all(&mut *transaction)
    .await
    .unwrap();
    let [inherited, owned]: [i32; 2] = agents.try_into().unwrap();
    sqlx::query(
        "INSERT INTO params (name, value) VALUES ($1, $2)
         ON CONFLICT (name) DO UPDATE SET value = EXCLUDED.value",
    )
    .bind(CURRENT_PROFILE_PARAM)
    .bind(format!(" {primary_profile} "))
    .execute(&mut *transaction)
    .await
    .unwrap();

    // A browser may have the old catalogue open during a profile change.
    // Tool calls must see the transaction's own bindings and no other
    // reader should see an uncommitted profile or model.
    let crate::core::websocket::Wakeup::Observer(_, connected) = crate::core::websocket::store_wakeup()
        else { unreachable!() };
    connected(&pool, true);
    let published = evaluation_models(&pool).await.unwrap();
    let local = evaluation_models_in(&mut transaction).await.unwrap();
    assert_eq!(local["lab_llm_id"], primary);
    assert_eq!(local["dispatcher_llm_id"], primary);
    assert!(local["llms"].as_array().unwrap().iter().any(|m| m["id"] == shared));
    assert!(!published["llms"].as_array().unwrap().iter().any(|m| m["id"] == shared));
    assert_eq!(evaluation_models(&pool).await.unwrap(), published);

    for (agent, field, purpose, enabled, effort, fallback) in [
        (
            Some(inherited),
            Some(LOW.model),
            "agent.exec",
            true,
            Some("medium"),
            Some((shared_profile, shared, "low")),
        ),
        (
            Some(owned),
            Some(LOW.model),
            "agent.exec",
            true,
            Some("medium"),
            Some((explicit_profile, explicit, "max")),
        ),
        (
            Some(inherited),
            None,
            "agent.planning",
            true,
            None,
            Some((shared_profile, explicit, "high")),
        ),
        (
            Some(inherited),
            None,
            "unknown",
            true,
            None,
            Some((shared_profile, shared, "low")),
        ),
        (
            Some(owned),
            Some(HIGH.model),
            "agent.planning",
            true,
            Some("high"),
            None,
        ),
        (
            Some(owned),
            Some(STANDARD.model),
            "agent.exec",
            true,
            Some("max"),
            None,
        ),
        (
            Some(inherited),
            Some(LOW.model),
            "lab.profile_comparison",
            true,
            Some("medium"),
            None,
        ),
        (
            Some(inherited),
            Some(LOW.model),
            "agent.exec",
            false,
            Some("medium"),
            None,
        ),
        (
            None,
            Some(LOW.model),
            "agent.exec",
            true,
            Some("medium"),
            None,
        ),
    ] {
        let selection = resolve(&mut transaction, agent, primary, field, purpose, enabled)
            .await
            .unwrap();
        assert_eq!(
            selection,
            StandaloneProfileSelection {
                reasoning_effort: effort.map(str::to_owned),
                fallback: fallback.map(|(profile_id, llm_id, effort)| FallbackModel {
                    profile_id,
                    llm_id,
                    reasoning_effort: Some(effort.to_owned()),
                }),
            },
            "{field:?}, {purpose}, {agent:?}",
        );
    }

    sqlx::query("UPDATE params SET value = 'invalid' WHERE name = $1")
        .bind(CURRENT_PROFILE_PARAM)
        .execute(&mut *transaction)
        .await
        .unwrap();
    let unselected = evaluation_models_in(&mut transaction).await.unwrap();
    assert!(unselected["lab_llm_id"].is_null());
    assert!(unselected["dispatcher_llm_id"].is_null());
    assert_eq!(
        resolve(
            &mut transaction,
            Some(inherited),
            primary,
            Some(LOW.model),
            "agent.exec",
            true
        )
        .await
        .unwrap(),
        StandaloneProfileSelection::default(),
    );
    let selection = resolve(
        &mut transaction,
        Some(owned),
        primary,
        Some(LOW.model),
        "agent.exec",
        true,
    )
    .await
    .unwrap();
    let frozen = selection.fallback.unwrap();
    sqlx::query("UPDATE llm_profiles SET text_low_llm_id = $1 WHERE id = $2")
        .bind(primary)
        .bind(explicit_profile)
        .execute(&mut *transaction)
        .await
        .unwrap();
    assert!(
        resolve(
            &mut transaction,
            Some(owned),
            primary,
            Some(LOW.model),
            "agent.exec",
            true
        )
        .await
        .unwrap()
        .fallback
        .is_none()
    );
    assert_eq!(
        (frozen.profile_id, frozen.llm_id),
        (explicit_profile, explicit)
    );
    transaction.rollback().await.unwrap();
    assert_eq!(evaluation_models(&pool).await.unwrap(), published);
    connected(&pool, false);
}
