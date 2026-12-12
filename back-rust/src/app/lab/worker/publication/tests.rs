use super::*;
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Fixture {
    pool: PgPool,
    dataset: Uuid,
    run: Uuid,
    case_id: Uuid,
    token: Uuid,
}

impl Fixture {
    async fn seed() -> Result<Self> {
        let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT current_database()")
                .fetch_one(&pool)
                .await?,
            "rust_test"
        );
        let [dataset, run, case_id, token] = std::array::from_fn(|_| Uuid::new_v4());
        sqlx::query(
            "WITH dataset AS (
                INSERT INTO public.lab_evaluation_datasets(id,name,mechanism)
                VALUES ($1,'Publication '||$1::uuid::text,'planner') RETURNING id
             ), item AS (
                INSERT INTO public.lab_evaluation_cases(id,dataset_id,name)
                SELECT $2,id,'Report' FROM dataset RETURNING dataset_id
             )
             INSERT INTO public.lab_evaluation_runs
                 (id,dataset_id,status,total_cases,repetitions,lease_token,lease_expires_at)
             SELECT $3,dataset_id,'running',2,2,$4,now()+interval '15 minutes' FROM item",
        )
        .bind(dataset)
        .bind(case_id)
        .bind(run)
        .bind(token)
        .execute(&pool)
        .await?;
        Ok(Self {
            pool,
            dataset,
            run,
            case_id,
            token,
        })
    }

    fn candidate(&self) -> CaseEvaluation {
        CaseEvaluation {
            case_id: self.case_id,
            case_snapshot: json!({"id":self.case_id}),
            actual_output: Some(json!({"report":"original"})),
            score_details: json!({"candidate_status":"completed"}),
            structured_score_percent: 80.0,
            cost: 0.25,
            ..Default::default()
        }
    }

    async fn takeover(&self, cancel: bool) -> Result<Uuid> {
        Ok(sqlx::query_scalar(
            "UPDATE public.lab_evaluation_runs SET lease_token=gen_random_uuid(),
                lease_expires_at=now()+interval '15 minutes',cancel_requested=$2
             WHERE id=$1 AND status='running' RETURNING lease_token",
        )
        .bind(self.run)
        .bind(cancel)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn cleanup(self) -> Result<()> {
        sqlx::query("DELETE FROM public.lab_evaluation_datasets WHERE id=$1")
            .bind(self.dataset)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_publication_lost_lease_and_cancelled_candidate() -> Result<()> {
    let f = Fixture::seed().await?;
    let token = f.takeover(false).await?;
    let stale = RunClaim {
        run_id: f.run,
        token: f.token,
        ..Default::default()
    };
    publish_case(&f.pool, f.run, f.token, f.candidate()).await?;
    publish_judgment(&f.pool, &stale, f.candidate()).await?;
    finish_owned_run(&f.pool, f.run, f.token).await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT status='running' AND lease_token=$2 AND completed_cases=0 AND cost=0
            AND NOT EXISTS(SELECT FROM public.lab_evaluation_run_cases WHERE run_id=$1)
         FROM public.lab_evaluation_runs WHERE id=$1",
        )
        .bind(f.run)
        .bind(token)
        .fetch_one(&f.pool)
        .await?
    );

    // The operator cancels after admission. The paid result still belongs to
    // this lease and must be retained for a later resume.
    sqlx::query("UPDATE public.lab_evaluation_runs SET cancel_requested=true WHERE id=$1")
        .bind(f.run)
        .execute(&f.pool)
        .await?;
    publish_case(&f.pool, f.run, token, f.candidate()).await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT status='cancelled' AND phase='finished' AND completed_cases=1
           AND cost=0.25 AND candidate_cost=0.25 AND score_percent IS NULL
           AND structured_score_percent=80 AND lease_token IS NULL AND lease_expires_at IS NULL
         FROM public.lab_evaluation_runs WHERE id=$1",
        )
        .bind(f.run)
        .fetch_one(&f.pool)
        .await?
    );
    f.cleanup().await
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_publication_replays_preserve_candidates_judgments_and_costs() -> Result<()> {
    let f = Fixture::seed().await?;
    tokio::try_join!(
        publish_case(&f.pool, f.run, f.token, f.candidate()),
        publish_case(&f.pool, f.run, f.token, f.candidate())
    )?;
    let mut replay = f.candidate();
    replay.actual_output = Some(json!({"report":"duplicate"}));
    replay.cost = 99.0;
    publish_case(&f.pool, f.run, f.takeover(false).await?, replay).await?;
    let mut second = f.candidate();
    second.case_snapshot["repetition"] = json!(2);
    second.structured_score_percent = 60.0;
    publish_case(&f.pool, f.run, f.takeover(false).await?, second).await?;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT phase='judgment' AND completed_cases=2 AND candidate_cost=0.5
           AND lease_token IS NULL AND lease_expires_at IS NULL
         FROM public.lab_evaluation_runs WHERE id=$1",
        )
        .bind(f.run)
        .fetch_one(&f.pool)
        .await?
    );
    let result_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM public.lab_evaluation_run_cases WHERE run_id=$1 AND repetition=1",
    )
    .bind(f.run)
    .fetch_one(&f.pool)
    .await?;
    let campaign: Uuid = sqlx::query_scalar(
        "INSERT INTO public.lab_judgment_campaigns(id,run_id,status)
         VALUES (gen_random_uuid(),$1,'running') RETURNING id",
    )
    .bind(f.run)
    .fetch_one(&f.pool)
    .await?;
    let mut work = RunClaim {
        run_id: f.run,
        token: f.takeover(false).await?,
        result_id: Some(result_id),
        campaign_id: Some(campaign),
        phase: "judgment".into(),
        ..Default::default()
    };
    let mut judgment = CaseEvaluation {
        score_details: json!({"judge_status":"completed","verdict":"pass",
                              "judge_cost_accounting":{"recorded_cost":0.125}}),
        judge_output: Some(json!({"reason":"original"})),
        score_percent: Some(90.0),
        cost: 0.125,
        ..Default::default()
    };
    publish_judgment(&f.pool, &work, judgment.clone()).await?;
    work.token = f.takeover(true).await?;
    judgment.cost = 99.0;
    judgment.score_percent = Some(0.0);
    judgment.judge_output = Some(json!({"reason":"duplicate"}));
    publish_judgment(&f.pool, &work, judgment).await?;
    let row: (Value, Value, Value, Value) = sqlx::query_as(
        "SELECT c.actual_output,c.judge_output,c.score_details,j.output
         FROM public.lab_evaluation_run_cases c JOIN public.lab_judgment_results j ON j.result_id=c.id
         WHERE c.id=$1 AND j.campaign_id=$2 AND c.verdict='pass' AND c.score_percent=90",
    )
    .bind(result_id)
    .bind(campaign)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(row.0, json!({"report":"original"}));
    assert_eq!(row.1, json!({"reason":"original"}));
    assert_eq!(row.2["candidate_status"], "completed");
    assert_eq!(row.2["judge_status"], "completed");
    assert_eq!(
        row.3,
        json!({"reason":"original","_cost_accounting":{"recorded_cost":0.125}})
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT r.status='cancelled' AND c.status=r.status AND c.finished_at=r.finished_at
           AND r.judged_cases=1 AND r.completed_cases=2 AND r.score_percent=90
           AND r.structured_score_percent=70 AND r.judge_cost=0.125 AND r.cost=0.625
           AND r.lease_token IS NULL AND r.lease_expires_at IS NULL
         FROM public.lab_evaluation_runs r JOIN public.lab_judgment_campaigns c ON c.run_id=r.id
         WHERE r.id=$1",
        )
        .bind(f.run)
        .fetch_one(&f.pool)
        .await?
    );
    f.cleanup().await
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_publication_recovery_finalizes_only_the_latest_campaign() -> Result<()> {
    for (error, score, expected) in [
        (Some("synthetic failure"), None, "failed"),
        (None, None, "partial"),
        (None, Some(60.0_f64), "completed"),
    ] {
        let f = Fixture::seed().await?;
        // Simulate recovery after all cases have been saved and the latest
        // judgment campaign has no remaining work. Rebuild stale totals.
        sqlx::query(
            "INSERT INTO public.lab_evaluation_run_cases
                (id,run_id,case_id,repetition,score_percent,structured_score_percent,error)
             VALUES (gen_random_uuid(),$1,$2,1,$3,50,$4),
                    (gen_random_uuid(),$1,$2,2,$3,90,$4)",
        )
        .bind(f.run)
        .bind(f.case_id)
        .bind(score)
        .bind(error)
        .execute(&f.pool)
        .await?;
        sqlx::query(
            "INSERT INTO public.lab_judgment_campaigns(id,run_id,sequence,status)
             VALUES (gen_random_uuid(),$1,1,'completed'), (gen_random_uuid(),$1,2,'running')",
        )
        .bind(f.run)
        .execute(&f.pool)
        .await?;
        finish_owned_run(&f.pool, f.run, f.token).await?;
        let (status, average, consistent): (String, Option<f64>, bool) = sqlx::query_as(
            "SELECT r.status,r.score_percent,
                r.status=c.status AND r.phase='finished' AND r.completed_cases=2
                AND r.structured_score_percent=70 AND c.finished_at=r.finished_at
                AND previous.status='completed' AND previous.finished_at IS NULL
             FROM public.lab_evaluation_runs r
             JOIN public.lab_judgment_campaigns c ON c.run_id=r.id AND c.sequence=2
             JOIN public.lab_judgment_campaigns previous ON previous.run_id=r.id AND previous.sequence=1
             WHERE r.id=$1",
        )
        .bind(f.run)
        .fetch_one(&f.pool)
        .await?;
        assert_eq!(status, expected);
        assert_eq!(average, score);
        assert!(consistent);
        f.cleanup().await?;
    }
    Ok(())
}
