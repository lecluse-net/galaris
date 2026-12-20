//! Requeue missing publications without refreezing inputs or deleting evidence.
use super::{Admission, Run};
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};
use axum::{
    Json,
    extract::{Path, State, rejection::PathRejection},
    http::{HeaderMap, StatusCode},
};
use uuid::Uuid;

pub(super) async fn resume(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<(String, Uuid)>, PathRejection>,
) -> Result<Json<Run>, ApiError> {
    let Path((mechanism, id)) = path
        .map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid evaluation run"))?;
    let admission = Admission::begin(&state, &actor, &headers, &mechanism).await?;
    admission.resume(id).await.map(Json)
}

impl Admission<'_> {
    async fn resume(mut self, id: Uuid) -> Result<Run, ApiError> {
        let tx = &mut self.tx;
        let mechanism = self.mechanism;
        let (status, _) = super::lock_state(tx, mechanism, id)
            .await?
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Benchmark not found"))?;
        if status != "cancelled" {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Only a cancelled benchmark can be resumed",
            ));
        }
        // The run lock serializes resume with rejudgment, claim and cancellation.
        // Preserve scores and the original budget even if the worker has finished
        // publishing every candidate and only judgment remains.
        let run = sqlx::query_as::<_, Run>(concat!(
            "WITH resumed AS (
                 UPDATE lab_judgment_campaigns SET status='queued',finished_at=NULL,
                    updated_at=clock_timestamp(),updated_by=$2
                 WHERE id=(SELECT id FROM lab_judgment_campaigns WHERE run_id=$1 AND deleted_at IS NULL
                           ORDER BY sequence DESC LIMIT 1 FOR UPDATE)
             )
             UPDATE lab_evaluation_runs r SET status='queued',
               phase=CASE WHEN completed_cases<total_cases THEN 'execution' ELSE 'judgment' END,
               cancel_requested=false,finished_at=NULL,lease_token=NULL,lease_expires_at=NULL,
               updated_at=clock_timestamp(),updated_by=$2
             WHERE id=$1 RETURNING ",
            include_str!("../run_columns.sql")
        ))
        .bind(id)
        .bind(self.user)
        .fetch_one(&mut **tx)
        .await?;
        self.queue(run).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::{
            lab::routes::tests::{reader, serve},
            llm::rig::provider_transport,
        },
        core::websocket::CHANNEL,
    };
    use serde_json::{Value, json};
    use sqlx::{PgPool, postgres::PgListener};

    #[tokio::test]
    #[ignore = "requires synchronized disposable PostgreSQL"]
    async fn postgres_lab_datasets_resume_once_without_replacing_candidate_evidence() {
        let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT current_database()")
                .fetch_one(&pool)
                .await
                .unwrap(),
            "rust_test"
        );
        let (editor, _) = reader(&pool, "PLANNER_EVALUATION_EDIT").await;
        let (viewer, _) = reader(&pool, "PLANNER_EVALUATION_ACCESS").await;
        let (other, _) = reader(&pool, "DISPATCHER_EVALUATION_EDIT").await;
        let run = Uuid::new_v4();
        let dataset = Uuid::new_v4();
        let frozen = json!([{"input":{"task":"Synthetic"},"repetition":1}]);
        sqlx::query(
            "WITH dataset AS (
               INSERT INTO lab_evaluation_datasets(id,mechanism,name)
               VALUES($1,'planner',$4) RETURNING id
             ), benchmark AS (
               INSERT INTO lab_evaluation_runs(id,dataset_id,status,phase,total_cases,completed_cases,
                   judged_cases,candidate_cost,judge_cost,case_snapshots,cancel_requested,finished_at,
                   lease_token,lease_expires_at,repetitions)
               SELECT $2,id,'cancelled','finished',3,2,1,1.25,0.5,$3,true,now(),gen_random_uuid(),
                      now()+interval '1 minute',3 FROM dataset RETURNING id
             ), results AS (
               INSERT INTO lab_evaluation_run_cases(id,run_id,case_snapshot,actual_output,score_details)
               SELECT gen_random_uuid(),id,$3::jsonb->0,'{\"report\":42}','{}' FROM benchmark
             )
             INSERT INTO lab_judgment_campaigns(id,run_id,sequence,status,finished_at,deleted_at)
             SELECT gen_random_uuid(),id,seq,'cancelled',now(),CASE WHEN seq=3 THEN now() END
             FROM benchmark CROSS JOIN generate_series(1,3) seq"
        ).bind(dataset).bind(run).bind(&frozen).bind(format!("Synthetic resume {dataset}")).execute(&pool).await.unwrap();
        let (base, shutdown, task) = serve(&pool).await;
        let transport = provider_transport().unwrap();
        let client = transport.inner().unwrap();
        let resume = |token: &str, mechanism: &str| {
            client
                .post(format!("{base}/{mechanism}/runs/{run}/resume"))
                .bearer_auth(token)
                .send()
        };
        let mut listener = PgListener::connect_with(&pool).await.unwrap();
        listener.listen(CHANNEL).await.unwrap();
        for (token, mechanism, status) in [
            (&viewer, "planner", StatusCode::FORBIDDEN),
            (&other, "planner", StatusCode::FORBIDDEN),
            (&other, "dispatcher", StatusCode::NOT_FOUND),
        ] {
            assert_eq!(resume(token, mechanism).await.unwrap().status(), status);
        }
        let (a, b) = tokio::join!(resume(&editor, "planner"), resume(&editor, "planner"));
        let (mut a, mut b) = (a.unwrap(), b.unwrap());
        if a.status() != StatusCode::OK {
            std::mem::swap(&mut a, &mut b);
        }
        assert_eq!(a.status(), StatusCode::OK);
        assert_eq!(b.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let receipt: Value = serde_json::from_str(&a.text().await.unwrap()).unwrap();
        assert_eq!(receipt["status"], "queued");
        assert_eq!(receipt["phase"], "execution");
        assert_eq!(receipt["cancel_requested"], false);
        assert_eq!(receipt["completed_cases"], 2);
        assert_eq!(receipt["judged_cases"], 1);
        assert_eq!(receipt["candidate_cost"], 1.25);
        assert_eq!(receipt["judge_cost"], 0.5);
        assert_eq!(receipt["repetitions"], 3);
        assert!(receipt["finished_at"].is_null());
        assert!(receipt.get("lease_token").is_none() && receipt.get("case_snapshots").is_none());
        let preserved: bool = sqlx::query_scalar(
            "SELECT r.case_snapshots=$2 AND r.lease_token IS NULL AND r.lease_expires_at IS NULL
               AND (SELECT array_agg(status::text ORDER BY sequence) FROM lab_judgment_campaigns
                    WHERE run_id=r.id)=ARRAY['cancelled','queued','cancelled']
               AND (SELECT bool_and((finished_at IS NULL)=(sequence=2)) FROM lab_judgment_campaigns
                    WHERE run_id=r.id)
               AND (SELECT actual_output FROM lab_evaluation_run_cases WHERE run_id=r.id)=$3
             FROM lab_evaluation_runs r WHERE id=$1",
        )
        .bind(run)
        .bind(&frozen)
        .bind(json!({"report":42}))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(preserved);
        // A sentinel after the HTTP responses bounds the committed notifications
        // without assumptions about concurrent tests using the same channel.
        let marker = json!({"name":"test.barrier","data":{"id":run}});
        sqlx::query("SELECT pg_notify($1,$2)")
            .bind(CHANNEL)
            .bind(marker.to_string())
            .execute(&pool)
            .await
            .unwrap();
        let count = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let mut wakes = 0;
            loop {
                let notice = listener.recv().await.unwrap();
                let Ok(event) = serde_json::from_str::<Value>(notice.payload()) else {
                    continue;
                };
                if event == marker {
                    break wakes;
                }
                if event["name"] == "lab.wake" && event["data"]["id"] == json!(run) {
                    assert_eq!(
                        event,
                        json!({"name":"lab.wake","room":null,"data":{"id":run}})
                    );
                    wakes += 1;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(count, 1);

        sqlx::query("UPDATE lab_evaluation_runs SET status='cancelled',completed_cases=total_cases WHERE id=$1")
            .bind(run).execute(&pool).await.unwrap();
        let judgment = resume(&editor, "planner").await.unwrap();
        assert_eq!(judgment.status(), StatusCode::OK);
        assert_eq!(
            serde_json::from_str::<Value>(&judgment.text().await.unwrap()).unwrap()["phase"],
            "judgment"
        );
        for phase in ["running", "completed", "partial", "failed"] {
            sqlx::query("UPDATE lab_evaluation_runs SET status=$2 WHERE id=$1")
                .bind(run)
                .bind(phase)
                .execute(&pool)
                .await
                .unwrap();
            assert_eq!(
                resume(&editor, "planner").await.unwrap().status(),
                StatusCode::UNPROCESSABLE_ENTITY
            );
        }
        sqlx::query("UPDATE lab_evaluation_datasets SET deleted_at=now() WHERE id=$1")
            .bind(dataset)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            resume(&editor, "planner").await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        shutdown.cancel();
        task.await.unwrap();
    }
}
