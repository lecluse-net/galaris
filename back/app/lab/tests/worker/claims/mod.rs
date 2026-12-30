use super::super::CaseEvaluation;
use super::*;
use tokio::time::{Duration, timeout};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_worker_claims_exclude_competitors_and_recover_pending_repetitions()
-> Result<(), sqlx::Error> {
    let pool =
        PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap()).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let dataset = Uuid::new_v4();
    let case = Uuid::new_v4();
    let run = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO lab_evaluation_datasets(id,mechanism,name) VALUES($1,'future_mechanism',$2)",
    )
    .bind(dataset)
    .bind(format!("Synthetic claims {dataset}"))
    .execute(&pool)
    .await?;
    sqlx::query("INSERT INTO lab_evaluation_cases(id,dataset_id,name) VALUES($1,$2,'Garden')")
        .bind(case)
        .bind(dataset)
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO lab_evaluation_runs(id,dataset_id,configuration_snapshot,case_snapshots,total_cases,repetitions)
                 VALUES($1,$2,$3,$4,2,2)")
        .bind(run).bind(dataset)
        .bind(json!({"nested":{"prompt":"frozen"},"rubric":{"version":"synthetic"},"judge_reasoning_effort":"low"}))
        .bind(json!([{"id":case,"input_data":{"text":"first"}},{"id":case,"repetition":2}]))
        .execute(&pool).await?;
    let claim = || claim_next_run(&pool, Some(run));
    assert_eq!(claim().await?.processed, 0);
    let cancelled = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO lab_evaluation_runs(id,dataset_id,status,cancel_requested)
         VALUES(gen_random_uuid(),$1,'running',true) RETURNING id",
    )
    .bind(dataset)
    .fetch_one(&pool)
    .await?;
    let stopped = claim_next_run(&pool, Some(cancelled)).await?;
    assert_eq!(stopped.processed, 1);
    assert!(stopped.work.is_none());
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM lab_evaluation_runs WHERE id=$1")
            .bind(cancelled)
            .fetch_one(&pool)
            .await?,
        "cancelled"
    );
    sqlx::query("UPDATE lab_evaluation_datasets SET mechanism='planner' WHERE id=$1")
        .bind(dataset)
        .execute(&pool)
        .await?;
    let mut lock = pool.begin().await?;
    sqlx::query("SELECT id FROM lab_evaluation_runs WHERE id=$1 FOR UPDATE")
        .bind(run)
        .execute(&mut *lock)
        .await?;
    assert_eq!(
        timeout(Duration::from_secs(3), claim())
            .await
            .expect("claim must skip locked rows")?
            .processed,
        0
    );
    lock.rollback().await?;

    let (a, b) = tokio::try_join!(claim(), claim())?;
    assert_eq!(a.processed + b.processed, 1);
    let first = a.work.or(b.work).unwrap();
    assert_eq!(first.phase, "execution");
    assert_eq!(claim().await?.processed, 0);
    let expire = || {
        sqlx::query(
            "UPDATE lab_evaluation_runs SET lease_expires_at=now()-interval '1 second'
                           WHERE id=$1",
        )
        .bind(run)
        .execute(&pool)
    };
    expire().await?;
    let retry = claim().await?.work.unwrap();
    assert_ne!(retry.token, first.token);
    assert_eq!(first.case_snapshot, retry.case_snapshot);
    assert_eq!(first.configuration_snapshot["nested"]["prompt"], "frozen");
    let result = |work: &RunClaim| CaseEvaluation {
        case_id: case,
        case_snapshot: work.case_snapshot.clone().unwrap(),
        actual_output: Some(json!({"answer":"Open"})),
        score_details: json!({"checks":[{"status":"ok"}]}),
        ..Default::default()
    };
    publication::publish_case(&pool, run, first.token, result(&first)).await?;
    assert_eq!(claim().await?.processed, 0);
    publication::publish_case(&pool, run, retry.token, result(&retry)).await?;
    let second = claim().await?.work.unwrap();
    assert_eq!(second.phase, "execution");
    assert_eq!(second.case_snapshot.as_ref().unwrap()["repetition"], 2);
    publication::publish_case(&pool, run, second.token, result(&second)).await?;
    let judgment = claim().await?.work.unwrap();
    assert_eq!(judgment.phase, "judgment");
    assert_eq!(judgment.actual_output, Some(json!({"answer":"Open"})));
    assert_eq!(judgment.candidate_checks, Some(json!([{"status":"ok"}])));
    let config = judgment.judgment_configuration.as_ref().unwrap();
    assert_eq!(config["rubric"]["version"], "synthetic");
    assert_eq!(config["reasoning_effort"], "low");
    let version = || {
        sqlx::query_scalar::<_, String>(
            "SELECT xmin::text FROM lab_judgment_campaigns WHERE id=$1 AND status='running'",
        )
        .bind(judgment.campaign_id)
        .fetch_one(&pool)
    };
    let started = version().await?;
    expire().await?;
    let recovery = claim().await?.work.unwrap();
    assert_eq!(version().await?, started);
    assert_eq!(recovery.campaign_id, judgment.campaign_id);
    assert_eq!(recovery.result_id, judgment.result_id);
    assert_ne!(recovery.token, judgment.token);
    publication::publish_judgment(
        &pool,
        &recovery,
        CaseEvaluation {
            score_details: json!({"judge_status":"completed","verdict":"pass"}),
            score_percent: Some(100.),
            ..Default::default()
        },
    )
    .await?;
    let remaining = claim().await?.work.unwrap();
    assert_ne!(remaining.result_id, judgment.result_id);
    assert_eq!(remaining.campaign_id, judgment.campaign_id);
    // Loss of an agent while a worker is offline fences the replacement.
    sqlx::query(
        "UPDATE lab_evaluation_runs SET requester_action='lab_run_start',
                 lease_expires_at=now()-interval '1 second' WHERE id=$1",
    )
    .bind(run)
    .execute(&pool)
    .await?;
    let revoked = claim().await?;
    assert_eq!(revoked.processed, 1);
    assert!(revoked.work.is_none());
    assert_eq!(
        sqlx::query_as::<_, (String, String)>(
            "SELECT status,stop_reason FROM lab_evaluation_runs WHERE id=$1"
        )
        .bind(run)
        .fetch_one(&pool)
        .await?,
        ("cancelled".into(), "authorization_revoked".into())
    );
    assert_eq!(claim().await?.processed, 0);

    let capped = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO lab_evaluation_runs(id,dataset_id,max_cost,candidate_cost,judge_cost)
        VALUES(gen_random_uuid(),$1,1.0,0.75,0.25) RETURNING id",
    )
    .bind(dataset)
    .fetch_one(&pool)
    .await?;
    let exhausted = claim_next_run(&pool, Some(capped)).await?;
    assert!(exhausted.work.is_none());
    assert_eq!(exhausted.processed, 1);
    assert_eq!(
        sqlx::query_as::<_, (String, String)>(
            "SELECT status,stop_reason FROM lab_evaluation_runs WHERE id=$1"
        )
        .bind(capped)
        .fetch_one(&pool)
        .await?,
        ("partial".into(), "budget_exhausted".into())
    );
    check_unavailable_goal_model(&pool, dataset, case).await?;
    sqlx::query("DELETE FROM lab_evaluation_datasets WHERE id=$1")
        .bind(dataset)
        .execute(&pool)
        .await?;
    Ok(())
}

async fn check_unavailable_goal_model(
    pool: &PgPool,
    dataset: Uuid,
    case: Uuid,
) -> Result<(), sqlx::Error> {
    let state = crate::core::http::AppState {
        pool: pool.clone(),
        secure_cookies: false,
        shutdown: tokio_util::sync::CancellationToken::new(),
        encryption: None,
    };
    sqlx::query("UPDATE lab_evaluation_datasets SET mechanism='goal_tracking' WHERE id=$1")
        .bind(dataset)
        .execute(pool)
        .await?;
    let provider = sqlx::query_scalar::<_, i32>(
        "INSERT INTO llm_providers(name,base_url,is_active)
         VALUES($1,'https://synthetic.invalid',true) RETURNING id",
    )
    .bind(format!("Synthetic goal {dataset}"))
    .fetch_one(pool)
    .await?;
    for deleted in [false, true] {
        let model = sqlx::query_scalar::<_,i32>(
            r#"INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
               VALUES($1,$2,$2,'Synthetic decision','decision','["decision"]') RETURNING id"#,
        )
        .bind(provider)
        .bind(format!("goal-{dataset}-{deleted}"))
        .fetch_one(pool)
        .await?;
        let (snapshot, decision) = crate::app::lab::datasets::runs::binding_model(
            &mut *pool.acquire().await?,
            model,
            "goal_tracking",
        )
        .await
        .unwrap()
        .unwrap();
        assert!(decision);
        let id = sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO lab_evaluation_runs(id,dataset_id,llm_id,llm_snapshot,case_snapshots,total_cases)
             VALUES(gen_random_uuid(),$1,$2,$3,$4,1) RETURNING id",
        )
        .bind(dataset)
        .bind(model)
        .bind(snapshot)
        .bind(json!([{"id":case,"resolved_input":{"cycle_result":{"status":"done"}}}]))
        .fetch_one(pool)
        .await?;
        let change = if deleted {
            "DELETE FROM llms WHERE id=$1"
        } else {
            r#"UPDATE llms SET primary_capability='chat',service_capabilities='["chat"]' WHERE id=$1"#
        };
        sqlx::query(change).bind(model).execute(pool).await?;
        for expected in [1, 1, 0] {
            assert_eq!(
                super::super::process_next(&state, Some(id)).await?,
                expected
            );
        }
        let stopped = sqlx::query_scalar::<_, bool>(
            "SELECT r.status='failed' AND r.lease_token IS NULL AND c.error IS NOT NULL
           AND c.score_details->>'judge_status'='skipped' AND r.cost=0
         FROM lab_evaluation_runs r JOIN lab_evaluation_run_cases c ON c.run_id=r.id
         WHERE r.id=$1",
        )
        .bind(id)
        .fetch_one(pool)
        .await?;
        assert!(stopped);
        if !deleted {
            sqlx::query("DELETE FROM llms WHERE id=$1")
                .bind(model)
                .execute(pool)
                .await?;
        }
    }
    sqlx::query("DELETE FROM llm_providers WHERE id=$1")
        .bind(provider)
        .execute(pool)
        .await?;
    Ok(())
}
