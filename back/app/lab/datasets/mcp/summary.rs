//! Project summary pages in PostgreSQL so the Rust worker never fetches the
//! omitted configurations, captures and result payloads. Keep the same date
//! and number serialization as the full HTTP records.
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Serialize, FromRow)]
pub(super) struct Dataset {
    id: Uuid,
    revision: i32,
    name: String,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
}

#[derive(Serialize, FromRow)]
pub(super) struct Case {
    #[serde(flatten)]
    #[sqlx(flatten)]
    item: Dataset,
    readiness: String,
    enabled: bool,
}

#[derive(Serialize, FromRow)]
pub(super) struct Campaign {
    id: Uuid,
    status: String,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
}

#[derive(Serialize, FromRow)]
pub(super) struct Run {
    #[serde(flatten)]
    #[sqlx(flatten)]
    item: Campaign,
    score_percent: Option<f64>,
}

#[derive(Serialize, FromRow)]
pub(super) struct ResultRow {
    id: Uuid,
    repetition: i32,
    verdict: Option<String>,
    score_percent: Option<f64>,
    #[serde(serialize_with = "crate::core::http::timestamp")]
    created_at: DateTime<Utc>,
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_summary_pages_keep_public_values_and_skip_large_evidence()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::app::services::native_capabilities::LabRead::*;
    use crate::app::lab::mcp::authorize_observation;
    use serde_json::json;
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let mut tx = pool.begin().await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut *tx)
            .await?,
        "rust_test",
    );
    let key = format!("fixture_{}", Uuid::new_v4().simple());
    let (dataset, run, campaign, result) = sqlx::query_as::<_, (Uuid, Uuid, Uuid, Uuid)>(
        "WITH d AS (
             INSERT INTO lab_evaluation_datasets(id,mechanism,name)
             VALUES(gen_random_uuid(),$1,'Fixture') RETURNING id
         ), c AS (
             INSERT INTO lab_evaluation_cases(id,dataset_id,name)
             SELECT gen_random_uuid(),id,'Example' FROM d RETURNING id
         ), r AS (
             INSERT INTO lab_evaluation_runs(id,dataset_id,score_percent)
             SELECT gen_random_uuid(),id,12.5 FROM d RETURNING id
         ), o AS (
             INSERT INTO lab_evaluation_run_cases(id,run_id,case_id,score_percent,case_snapshot)
             SELECT gen_random_uuid(),r.id,c.id,12.5,jsonb_build_object('input_data',c.id) FROM r,c RETURNING id
         ), j AS (
             INSERT INTO lab_judgment_campaigns(id,run_id,configuration)
             SELECT gen_random_uuid(),id,jsonb_build_object('rubric','fixture') FROM r RETURNING id
         ), judged AS (
             INSERT INTO lab_judgment_results(id,campaign_id,result_id,status,verdict,output)
             SELECT gen_random_uuid(),j.id,o.id,'completed','fail',to_jsonb(42) FROM j,o
         )
         SELECT d.id,r.id,j.id,o.id FROM d,r,j,o",
    )
    .bind(&key)
    .fetch_one(&mut *tx)
    .await?;
    for (op, parent, fields) in [
        (DatasetList, None, "id revision name created_at"),
        (
            CaseList,
            Some(dataset),
            "id revision name readiness enabled created_at",
        ),
        (RunList, Some(dataset), "id status score_percent created_at"),
        (
            RunResults,
            Some(run),
            "id repetition verdict score_percent created_at",
        ),
        (CampaignList, Some(run), "id status created_at"),
        (
            CampaignGet,
            Some(campaign),
            "id result_id status verdict score_percent",
        ),
    ] {
        let full = super::query(&mut tx, &key, op, parent, Some(&json!({})), 0, None)
            .await
            .unwrap();
        let brief = super::query(
            &mut tx,
            &key,
            op,
            parent,
            Some(&json!({"summary_only":true})),
            0,
            None,
        )
        .await
        .unwrap();
        let mut expected = json!({});
        for field in fields.split_whitespace() {
            expected[field] = full["items"][0].get(field).unwrap().clone();
        }
        assert_eq!(brief["items"], json!([expected]));
        assert_eq!(brief["next_offset"], full["next_offset"]);
        let args = json!({"mechanism":key, "dataset_id":dataset, "run_id":run, "campaign_id":campaign});
        for observed in [&brief, &full] {
            authorize_observation(&mut tx, 0, op, args.as_object().unwrap(), observed).await.unwrap();
        }
        let mut hidden = brief.clone();
        hidden["items"][0]["id"] = json!(Uuid::new_v4());
        assert!(authorize_observation(&mut tx, 0, op, args.as_object().unwrap(), &hidden).await.is_err());
        let mut other = args.clone();
        other["mechanism"] = json!("foreign");
        assert!(authorize_observation(&mut tx, 0, op, other.as_object().unwrap(), &brief).await.is_err());
    }
    sqlx::query(
        "UPDATE lab_evaluation_cases SET source_capture=to_jsonb(repeat('e',1000001))
         WHERE dataset_id=$1",
    )
    .bind(dataset)
    .execute(&mut *tx)
    .await?;
    let full = super::query(
        &mut tx,
        &key,
        CaseList,
        Some(dataset),
        Some(&json!({})),
        0,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        full["items"][0]["source_capture"].as_str().unwrap().len(),
        1_000_001
    );
    let page = super::query(
        &mut tx,
        &key,
        CaseList,
        Some(dataset),
        Some(&json!({"summary_only":true})),
        0,
        None,
    )
    .await
    .unwrap();
    assert_eq!(page["items"][0]["name"], "Example");

    // A copy returns the parent and the aggregate counts, even when a
    // captured case would exceed the public response size on its own.
    use super::super::commands;
    use crate::app::services::native_capabilities::LabChange;
    let copy = json!({"dataset_id":dataset,"revision":1,"name":"Copy"});
    let proof = commands::snapshot(&mut tx, 0, LabChange::Clone, &key, &copy)
        .await
        .unwrap();
    assert_eq!(proof["eligible"], true);
    let cloned = commands::apply(&mut tx, 0, None, LabChange::Clone, &key, &copy)
        .await
        .unwrap();
    assert_ne!(cloned["id"], json!(dataset));
    assert_eq!(cloned["case_count"], 1);
    assert_eq!(cloned["ready_case_count"], 1);

    let empty = super::query(
        &mut tx,
        &key,
        ReviewList,
        Some(campaign),
        Some(&json!({})),
        0,
        None,
    )
    .await
    .unwrap();
    assert_eq!(empty["agents"]["items"], json!([]));
    assert_eq!(empty["humans"]["items"], json!([]));
    assert!(
        super::query(
            &mut tx,
            "other",
            ReviewList,
            Some(campaign),
            Some(&json!({})),
            0,
            None
        )
        .await
        .is_err()
    );
    let agent: i32 = sqlx::query_scalar(
        "WITH reviewer AS (
             INSERT INTO users(email,hashed_password,is_active)
             VALUES($1,'synthetic',true) RETURNING id
         ), title AS (
             INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id
         ), author AS (
             INSERT INTO agents(code,user_id,title_id,first_name,last_name)
             SELECT $2,reviewer.id,title.id,'Synthetic','Reviewer' FROM reviewer,title RETURNING id
         ), human AS (
             INSERT INTO lab_human_reviews(id,campaign_id,result_id,reviewer_id,assessment,score_percent,verdict)
             SELECT gen_random_uuid(),$3,$4,id,'{}',100,'pass' FROM reviewer
         ), extra AS (
             INSERT INTO lab_evaluation_run_cases(id,run_id)
             SELECT gen_random_uuid(),$5 FROM generate_series(1,10) RETURNING id
         ), submitted AS (
             INSERT INTO lab_agent_reviews(id,campaign_id,result_id,agent_id,assessment,score_percent,verdict)
             SELECT gen_random_uuid(),$3,item.id,author.id,'{}',0,'fail'
             FROM author CROSS JOIN (SELECT id FROM extra UNION ALL SELECT $4) item
         ) SELECT id FROM author",
    )
    .bind(format!("{key}@example.invalid"))
    .bind(&key)
    .bind(campaign)
    .bind(result)
    .bind(run)
    .fetch_one(&mut *tx)
    .await?;
    for reader in [0, agent] {
        let candidate = super::query(
            &mut tx,
            &key,
            ReviewGet,
            Some(campaign),
            None,
            reader,
            Some(result),
        )
        .await
        .unwrap();
        assert_eq!(
            candidate.get("automatic_judgment").cloned(),
            (reader == agent).then_some(json!(42))
        );
        let args = json!({"mechanism":key,"campaign_id":campaign,"result_id":result});
        authorize_observation(&mut tx, reader, ReviewGet, args.as_object().unwrap(), &candidate)
            .await.unwrap();
        if reader == agent {
            assert!(authorize_observation(&mut tx, 0, ReviewGet, args.as_object().unwrap(), &candidate)
                .await.is_err());
            sqlx::query("UPDATE lab_judgment_results SET deleted_at=now() WHERE campaign_id=$1 AND result_id=$2")
                .bind(campaign).bind(result).execute(&mut *tx).await?;
            assert!(matches!(
                authorize_observation(&mut tx, agent, ReviewGet, args.as_object().unwrap(), &candidate).await,
                Err(crate::app::harness::contracts::InferenceError::Forbidden)
            ));
        }
    }
    for (offset, agent_count, human_count) in [(0, 10, 1), (10, 1, 0)] {
        let page = super::query(
            &mut tx,
            &key,
            ReviewList,
            Some(campaign),
            Some(&json!({"limit":10,"offset":offset})),
            agent,
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            page["agents"]["items"].as_array().unwrap().len(),
            agent_count
        );
        assert_eq!(
            page["humans"]["items"].as_array().unwrap().len(),
            human_count
        );
        assert_eq!(
            page["agents"]["next_offset"],
            json!((offset == 0).then_some(10))
        );
        assert!(page["humans"]["next_offset"].is_null());
        let args = json!({"mechanism":key,"campaign_id":campaign,"pagination":{"limit":10,"offset":offset}});
        authorize_observation(&mut tx, agent, ReviewList, args.as_object().unwrap(), &page)
            .await.unwrap();
    }
    tx.rollback().await?;
    Ok(())
}
