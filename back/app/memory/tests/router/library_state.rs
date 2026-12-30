use std::time::Duration;

use sqlx::PgPool;

use super::*;

#[path = "library_state/duplicates.rs"]
mod duplicates;
#[path = "library_state/recent.rs"]
mod recent;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

async fn wait_for_database_waiter(db: &PgPool, blocker: i32) -> TestResult<i32> {
    let waiter = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let waiter = sqlx::query_scalar(
                "SELECT pid FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid))",
            )
            .bind(blocker)
            .fetch_optional(db)
            .await?;
            if let Some(waiter) = waiter {
                return Ok::<i32, sqlx::Error>(waiter);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    Ok(waiter)
}

async fn set_parameter(db: &PgPool, name: &str, value: &str) -> TestResult<()> {
    sqlx::query("INSERT INTO public.params (name, value) VALUES ($1, $2)
                 ON CONFLICT (name) DO UPDATE SET value = EXCLUDED.value")
        .bind(name)
        .bind(value)
        .execute(db)
        .await?;
    Ok(())
}

pub(super) async fn seed_reader(
    db: &mut PgConnection,
    user: i32,
    codes: &[&str],
) -> TestResult<i32> {
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles (code) VALUES ($1) RETURNING id")
        .bind(format!("findings-{}", Uuid::new_v4().simple()))
        .fetch_one(&mut *db)
        .await?;
    sqlx::query("INSERT INTO public.assignments (user_id, role_id, is_default) VALUES ($1, $2, true)")
        .bind(user)
        .bind(role)
        .execute(&mut *db)
        .await?;
    sqlx::query("INSERT INTO public.role_privileges (role_id, privilege_id)
                 SELECT $1, id FROM public.privileges WHERE code = ANY($2)")
        .bind(role)
        .bind(codes)
        .execute(&mut *db)
        .await?;
    Ok(role)
}

// Equal detection dates verify the documented UUID tie-break before LIMIT.
async fn seed_finding(
    db: &mut PgConnection,
    primary: Uuid,
    related: Option<Uuid>,
    kind: &str,
    status: &str,
    reason: Option<&str>,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let mut details = json!({"fixture": "preserve"});
    if let Some(reason) = reason {
        details["obsolete_reason"] = json!(reason);
    }
    sqlx::query(
        "INSERT INTO public.memory_findings
         (id, kind, primary_item_id, related_item_id, primary_revision, related_revision,
          score, threshold, proposed_action, status, fingerprint, details, detected_at, resolved_at)
         VALUES ($1, $2, $3, $4, 4, CASE WHEN $4 IS NOT NULL THEN 4 END,
                 CASE WHEN $4 IS NOT NULL THEN 0.90 END, 0.85, 'review', $5, $6, $7,
                 '2025-01-01T00:00:00Z', CASE WHEN $5 <> 'pending' THEN now() END)",
    )
    .bind(id)
    .bind(kind)
    .bind(primary)
    .bind(related)
    .bind(status)
    .bind(id.simple().to_string())
    .bind(details)
    .execute(db)
    .await?;
    Ok(id)
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_library_state_http_enforces_live_policy_and_scope() -> TestResult<()> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, owner, email) = seed_agent(&mut tx).await?;
    let (foreign_agent, foreign_owner, foreign_email) = seed_agent(&mut tx).await?;
    let (_, global_user, global_email) = seed_agent(&mut tx).await?;
    let (_, denied_user, denied_email) = seed_agent(&mut tx).await?;
    let role = seed_reader(&mut tx, owner, &["MEMORY_ACCESS", "DREAM_EDIT"]).await?;
    let foreign_role = seed_reader(&mut tx, foreign_owner, &["MEMORY_ACCESS"]).await?;
    let global_role = seed_reader(&mut tx, global_user, &["MEMORY_EDIT", "AGENT_MANAGE_ALL"]).await?;
    let denied_role = seed_reader(&mut tx, denied_user, &["AGENT_MANAGE_ALL"]).await?;
    let primary = seed_memory(&mut tx, agent).await?;
    let related = seed_memory(&mut tx, agent).await?;
    let stale_item = seed_memory(&mut tx, agent).await?;
    let forgotten_item = seed_memory(&mut tx, agent).await?;
    let foreign = seed_memory(&mut tx, foreign_agent).await?;
    let foreign_related = seed_memory(&mut tx, foreign_agent).await?;
    sqlx::query("UPDATE public.memory_items SET created_at=now() - interval '48 hours', updated_at=NULL WHERE id=$1")
        .bind(primary)
        .execute(&mut *tx)
        .await?;
    let duplicate = seed_finding(&mut tx, primary, Some(related), "duplicate", "pending", None).await?;
    let aging = seed_finding(&mut tx, primary, None, "aging", "obsolete", Some("policy_threshold")).await?;
    let stale = seed_finding(&mut tx, primary, Some(stale_item), "contradiction", "pending", None).await?;
    let applied = seed_finding(&mut tx, related, Some(primary), "duplicate", "applied", None).await?;
    let superseded = seed_finding(&mut tx, related, Some(primary), "duplicate", "obsolete", Some("superseded")).await?;
    let foreign_finding = seed_finding(&mut tx, foreign, Some(foreign_related), "duplicate", "pending", None).await?;
    let cross_scope = seed_finding(&mut tx, primary, Some(foreign), "duplicate", "pending", None).await?;
    let forgotten = seed_finding(
        &mut tx,
        forgotten_item,
        None,
        "aging",
        "obsolete",
        Some("policy_threshold"),
    ).await?;
    sqlx::query("UPDATE public.memory_items SET deleted_at=now() WHERE id=$1")
        .bind(forgotten_item)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    set_parameter(&pool, "MEMORY_AGING_MODE", "off").await?;
    set_parameter(&pool, "MEMORY_AGING_AFTER_DAYS", "1.0").await?;
    set_parameter(&pool, "MEMORY_DUPLICATE_SIMILARITY_THRESHOLD", "0.95").await?;
    set_parameter(&pool, "MEMORY_TEMPORAL_LOOKAHEAD_HOURS", "745").await?;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")?;
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await?;
    let bearer = |email: &str, user_id, role_id| {
        encode(
            &Header::default(),
            &json!({"sub":email,"user_id":user_id,"role_id":role_id,"exp":Utc::now().timestamp()+120}),
            &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
        )
    };
    let owner_token = bearer(&email, owner, role)?;
    let foreign_token = bearer(&foreign_email, foreign_owner, foreign_role)?;
    let denied_token = bearer(&denied_email, denied_user, denied_role)?;
    let global_token = bearer(&global_email, global_user, global_role)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/api/memory", listener.local_addr()?);
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::app::memory::routes().with_state(state)).await
    });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    recent::exercise(
        &pool, agent, foreign_agent, &owner_token, &global_token, &denied_token,
        |token, suffix| client.get(format!("{endpoint}/recent{suffix}")).bearer_auth(token),
    ).await?;
    let duplicates = |token: &str, suffix: &str| {
        client.get(format!("{endpoint}/duplicates/preview{suffix}")).bearer_auth(token)
    };
    assert_eq!(duplicates(&owner_token, "").send().await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(duplicates(&denied_token, "").send().await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(duplicates(&foreign_token, &format!("?agent_id={agent}")).send().await?.status(), StatusCode::NOT_FOUND);
    duplicates(&global_token, "?limit=501").send().await?.error_for_status()?;
    for query in ["?limit=0", "?agent_id=-1"] {
        assert_eq!(duplicates(&global_token, query).send().await?.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let empty: Value = duplicates(&owner_token, &format!("?agent_id={agent}"))
        .send().await?.error_for_status()?.json().await?;
    assert_eq!(empty["total_pairs"], 0);
    assert_eq!(empty["pairs"], json!([]));
    duplicates::exercise(&pool, agent, foreign_agent, || {
        duplicates(&owner_token, &format!("?agent_id={agent}&limit=1"))
    }).await?;
    let retention = |token: &str, suffix: &str| {
        client.get(format!("{endpoint}/retention/preview{suffix}")).bearer_auth(token)
    };
    for token in [&owner_token, &denied_token] {
        assert_eq!(retention(token, "").send().await?.status(), StatusCode::FORBIDDEN);
    }
    for days in [36501, i32::MAX] {
        let long: Value = retention(&global_token, &format!("?days={days}"))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert_eq!(long["days"], days);
    }
    for query in ["?days=-1", "?days=invalid"] {
        assert_eq!(retention(&global_token, query).send().await?.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let before: Value = retention(&global_token, "").send().await?.error_for_status()?.json().await?;
    assert_eq!(before["days"], 365);
    let mut tx = pool.begin().await?;
    let inactive = seed_memory(&mut tx, agent).await?;
    let expired = seed_memory(&mut tx, foreign_agent).await?;
    let document = seed_memory(&mut tx, agent).await?;
    let managed = seed_memory(&mut tx, agent).await?;
    sqlx::query(
        "UPDATE public.memory_items SET created_at=now()-interval '400 days', updated_at=NULL,
                valid_until=CASE WHEN id=$1 THEN now()-interval '1 day' END,
                node_kind=CASE WHEN id=$2 THEN 'document' ELSE 'memory' END,
                source_managed=(id=$3), read_only=(id=$3),
                managed_source_kind=CASE WHEN id=$3 THEN 'topic' END,
                managed_source_ref=CASE WHEN id=$3 THEN id::text END
         WHERE id=ANY($4)",
    )
    .bind(expired)
    .bind(document)
    .bind(managed)
    .bind([inactive, expired, document, managed, forgotten_item].as_slice())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let impact: Value = retention(&global_token, "").send().await?.error_for_status()?.json().await?;
    assert_eq!(impact["total_candidates"], before["total_candidates"].as_i64().unwrap() + 2);
    assert_eq!(impact["inactive_count"], before["inactive_count"].as_i64().unwrap() + 1);
    assert!(impact["oldest_activity_at"].is_string());
    let expiry: Value = retention(&global_token, "?days=0").send().await?.error_for_status()?.json().await?;
    assert_eq!(expiry["inactivity_enabled"], false);
    assert_eq!(expiry["inactive_count"], 0);
    assert_eq!(expiry["total_candidates"], before["expired_count"].as_i64().unwrap() + 1);
    assert_eq!(expiry["expired_count"], impact["expired_count"]);
    assert_eq!(sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM public.memory_items WHERE id IN ($1,$2)
         AND deleted_at IS NULL AND last_accessed_at IS NULL",
    ).bind(inactive).bind(expired).fetch_one(&pool).await?, 2);

    let status = |token: &str| client.get(format!("{endpoint}/link-reconciliation")).bearer_auth(token);
    for token in [&owner_token, &global_token] {
        assert_eq!(status(token).send().await?.status(), StatusCode::FORBIDDEN);
    }
    sqlx::query("INSERT INTO public.role_privileges (role_id,privilege_id)
                 SELECT $1,id FROM public.privileges WHERE code='DREAM_CONFIG_ACCESS'")
        .bind(global_role)
        .execute(&pool)
        .await?;
    set_parameter(&pool, "MEMORY_LINK_RECONCILIATION_TRIGGER_MODE", "scheduled").await?;
    set_parameter(&pool, "MEMORY_LINK_RECONCILIATION_INTERVAL_HOURS", "6").await?;
    let completed = sqlx::query_scalar::<_, chrono::DateTime<Utc>>(
        "INSERT INTO public.memory_automation_jobs
         (id,kind,idempotency_key,status,created_at,updated_at)
         VALUES(gen_random_uuid(),'link_reconcile','link_reconcile_global:scheduled:'||gen_random_uuid(),
                'success',now()-interval '1 hour',now()-interval '1 hour') RETURNING updated_at",
    ).fetch_one(&pool).await?;
    sqlx::query(
        "INSERT INTO public.memory_automation_jobs (id,kind,idempotency_key,status,payload,created_at)
         VALUES(gen_random_uuid(),'link_reconcile','link_reconcile_global:dream:'||gen_random_uuid(),
                'running',jsonb_build_object('trigger','after_dream'),now()),
               (gen_random_uuid(),'link_reconcile','item:'||gen_random_uuid(),'error','{}',now()+interval '1 minute')",
    ).execute(&pool).await?;
    let sweep: Value = status(&global_token).send().await?.error_for_status()?.json().await?;
    assert_eq!(sweep["latest_job_status"], "running");
    assert_eq!(sweep["latest_job_trigger"], "after_dream");
    assert_eq!(sweep["job_pending"], true);
    assert_eq!(sweep["after_dream_enabled"], false);
    assert_eq!(sweep["last_completed_at"], json!(completed));
    assert_eq!(sweep["next_scheduled_at"], json!(completed + chrono::Duration::hours(6)));
    set_parameter(&pool, "MEMORY_LINK_RECONCILIATION_TRIGGER_MODE", "after_dream").await?;
    let sweep: Value = status(&global_token).send().await?.error_for_status()?.json().await?;
    assert_eq!(sweep["after_dream_enabled"], true);
    assert_eq!(sweep["scheduled_enabled"], false);
    assert!(sweep["next_scheduled_at"].is_null());

    let defaults = || client.get(format!("{endpoint}/temporal/defaults"));
    let findings = |token: &str, suffix: &str| {
        client.get(format!("{endpoint}/findings?agent_id={agent}{suffix}")).bearer_auth(token)
    };

    assert_eq!(defaults().send().await?.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(defaults().bearer_auth(&denied_token).send().await?.status(), StatusCode::FORBIDDEN);
    let calendar: Value = defaults().bearer_auth(&owner_token).send().await?.error_for_status()?.json().await?;
    assert_eq!(calendar["lookahead_hours"], 24);
    assert!(calendar["timezone"].as_str().unwrap().parse::<chrono_tz::Tz>().is_ok());
    if std::env::var("TZ").as_deref() == Ok("Europe/Paris") {
        assert_eq!(calendar["timezone"], "Europe/Paris");
    }
    set_parameter(&pool, "MEMORY_TEMPORAL_LOOKAHEAD_HOURS", "0.0").await?;
    let calendar: Value = defaults().bearer_auth(&owner_token).send().await?.error_for_status()?.json().await?;
    assert_eq!(calendar["lookahead_hours"], 0);

    assert_eq!(findings(&denied_token, "").send().await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(findings(&foreign_token, "").send().await?.status(), StatusCode::NOT_FOUND);
    findings(&owner_token, "&limit=501").send().await?.error_for_status()?;
    for query in ["&limit=0", "&item_id=invalid", "&finding_status=wrong"] {
        assert_eq!(findings(&owner_token, query).send().await?.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let pending: Vec<Value> = findings(&owner_token, "").send().await?.error_for_status()?.json().await?;
    assert!(pending.is_empty());
    let obsolete: Vec<Value> = findings(&global_token, "&finding_status=obsolete")
        .send().await?.error_for_status()?.json().await?;
    let mut ids = [duplicate, aging, stale, superseded];
    ids.sort();
    assert_eq!(obsolete.iter().map(|row| row["id"].clone()).collect::<Vec<_>>(), ids.map(|id| json!(id)));
    let row = obsolete.iter().find(|row| row["id"] == json!(duplicate)).unwrap();
    assert_eq!(row["threshold"], 0.95);
    assert_eq!(row["details"], json!({"fixture":"preserve", "obsolete_reason":"policy_threshold"}));
    assert!(!row["resolved_at"].is_null());
    assert_eq!(row.as_object().unwrap().len(), 13);
    let first: Vec<Value> = findings(&owner_token, "&finding_status=obsolete&limit=1")
        .send().await?.error_for_status()?.json().await?;
    assert_eq!(first, obsolete[..1]);

    let unchanged = |id| sqlx::query_as::<_, (String, f64)>(
        "SELECT status, threshold FROM public.memory_findings WHERE id=$1",
    ).bind(id).fetch_one(&pool);
    assert_eq!(unchanged(foreign_finding).await?, ("pending".into(), 0.85));
    assert_eq!(unchanged(cross_scope).await?, ("pending".into(), 0.85));
    assert_eq!(unchanged(applied).await?, ("applied".into(), 0.85));
    assert_eq!(unchanged(forgotten).await?, ("obsolete".into(), 0.85));

    set_parameter(&pool, "MEMORY_DUPLICATE_SIMILARITY_THRESHOLD", "0.85").await?;
    set_parameter(&pool, "MEMORY_AGING_MODE", "manual").await?;
    let mut revision = pool.begin().await?;
    let revision_writer = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *revision)
        .await?;
    sqlx::query("UPDATE public.memory_items SET revision=5 WHERE id=$1")
        .bind(stale_item)
        .execute(&mut *revision)
        .await?;
    let request = tokio::spawn(findings(&owner_token, &format!("&item_id={related}")).send());
    let reconciling = wait_for_database_waiter(&pool, revision_writer).await?;
    let parameter_writer = tokio::spawn({
        let pool = pool.clone();
        async move { set_parameter(&pool, "MEMORY_DUPLICATE_SIMILARITY_THRESHOLD", "0.84").await.unwrap() }
    });
    wait_for_database_waiter(&pool, reconciling).await?;
    revision.commit().await?;
    let pending: Vec<Value> = request.await??.error_for_status()?.json().await?;
    parameter_writer.await?;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0]["id"], json!(duplicate));
    assert_eq!(pending[0]["details"], json!({"fixture":"preserve"}));
    assert_eq!(pending[0]["resolved_at"], Value::Null);

    // The filtered request still reconciled a finding for a different item.
    assert_eq!(unchanged(aging).await?, ("pending".into(), 1.0));
    assert_eq!(unchanged(stale).await?, ("obsolete".into(), 0.85));
    let pending: Vec<Value> = findings(&owner_token, "&limit=500").send().await?.error_for_status()?.json().await?;
    assert_eq!(pending.len(), 2);
    assert!(pending.iter().any(|row| row["id"] == json!(aging) && row["threshold"] == 1.0));

    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1").bind(role).execute(&pool).await?;
    assert_eq!(findings(&owner_token, "").send().await?.status(), StatusCode::FORBIDDEN);
    server.abort();
    Ok(())
}
