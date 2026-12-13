//! Share the isolated profile and loopback provider with editor inference.
use super::*;
use sqlx::PgPool;
use std::sync::Mutex;

type Error = Box<dyn std::error::Error>;

pub(in crate::app::lab) struct Benchmarks {
    pool: PgPool,
    legacy: Uuid,
    dispatch: Uuid,
    stale: Uuid,
    inputs: Mutex<Vec<String>>,
}

impl Benchmarks {
    pub(in crate::app::lab) async fn seed(pool: &PgPool) -> Result<Self, Error> {
        let create = async |mechanism: &str, name: &str| {
            let run = Uuid::new_v4();
            sqlx::query(
                "WITH d AS (INSERT INTO lab_evaluation_datasets(id,mechanism,name)
                 VALUES(gen_random_uuid(),$1,$2) RETURNING id),
                 r AS (INSERT INTO lab_evaluation_runs(id,dataset_id,status,total_cases,completed_cases,score_percent)
                 SELECT $3,id,'completed',1,1,73 FROM d RETURNING id)
                 INSERT INTO lab_evaluation_run_cases(id,run_id,case_snapshot,score_percent)
                 SELECT gen_random_uuid(),id,$4,73 FROM r"
            ).bind(mechanism).bind(format!("Synthetic report {run}")).bind(run)
            .bind(json!({"name":name,"input_data":{"objective":"Explain the result"},"source_capture":{"hidden":"synthetic-private-report"}}))
            .execute(pool).await?;
            Ok::<_, sqlx::Error>(run)
        };
        Ok(Self {
            pool: pool.clone(),
            legacy: create("outcome_reflection", "Frozen case").await?,
            dispatch: create("dispatcher", "Dispatch example").await?,
            stale: create("outcome_reflection", "Concurrent review").await?,
            inputs: Mutex::default(),
        })
    }

    pub(in crate::app::lab) async fn response(&self, request: &Value) -> Value {
        let text = request["messages"].to_string();
        if text.contains("Concurrent review") {
            sqlx::query(
                "UPDATE lab_evaluation_runs SET analysis_markdown='Newer report' WHERE id=$1",
            )
            .bind(self.stale)
            .execute(&self.pool)
            .await
            .unwrap();
        }
        self.inputs.lock().unwrap().push(text);
        json!({"summary":"Summary","conclusion":"Conclusion",
            "case_analyses":[{"case_name":"Proposed heading","assessment":"Complete evidence","score_percent":95}]})
    }

    pub(in crate::app::lab) async fn run(
        &self,
        client: &reqwest::Client,
        base: &str,
        editor: &str,
        viewer: &str,
        dispatch: &str,
    ) -> Result<Vec<(StatusCode, Value)>, Error> {
        let mut responses = Vec::new();
        for (mechanism, id, token) in [
            ("outcome_reflection", self.legacy, viewer),
            ("dispatcher", self.legacy, dispatch),
            ("outcome_reflection", self.legacy, editor),
            ("dispatcher", self.dispatch, dispatch),
            ("outcome_reflection", self.stale, editor),
        ] {
            let result = client
                .post(format!("{base}/{mechanism}/runs/{id}/analyze"))
                .bearer_auth(token)
                .json(&json!({}))
                .send()
                .await?;
            responses.push((result.status(), result.json().await?));
        }
        Ok(responses)
    }

    pub(in crate::app::lab) async fn verify(
        &self,
        responses: Vec<(StatusCode, Value)>,
        model: i32,
    ) -> Result<(), Error> {
        for ((status, body), expected) in responses.iter().zip([
            StatusCode::FORBIDDEN,
            StatusCode::NOT_FOUND,
            StatusCode::OK,
            StatusCode::OK,
            StatusCode::CONFLICT,
        ]) {
            assert_eq!(*status, expected, "{body}");
        }
        let report = &responses[2].1;
        assert_eq!(report["analysis_llm_snapshot"]["id"], model);
        assert_eq!(report["analysis_language"], "fr");
        assert_eq!(report["results"][0]["score_percent"], 73.);
        let markdown = report["analysis_markdown"].as_str().unwrap();
        assert!(markdown.contains("### Frozen case"));
        assert!(markdown.contains("**Score :** —"));
        assert!(!markdown.contains("95 %"));
        assert!(
            responses[3].1["analysis_markdown"]
                .as_str()
                .unwrap()
                .contains("# Analyse du benchmark Dispatcher")
        );
        let saved: String =
            sqlx::query_scalar("SELECT analysis_markdown FROM lab_evaluation_runs WHERE id=$1")
                .bind(self.stale)
                .fetch_one(&self.pool)
                .await?;
        assert_eq!(saved, "Newer report");
        self.deferred_publication(report).await?;
        let inputs = self.inputs.lock().unwrap();
        assert_eq!(inputs.len(), 3);
        assert!(inputs[0].contains("legacy_reference_similarity_percent"));
        assert!(
            inputs
                .iter()
                .all(|text| !text.contains("synthetic-private-report"))
        );
        Ok(())
    }

    async fn deferred_publication(&self, report: &Value) -> Result<(), Error> {
        let mechanism = "outcome_reflection";
        let mut tx = self.pool.begin().await?;
        let (run, version) = locked(&mut tx, mechanism, self.legacy, None).await.unwrap();
        let frozen: Value = sqlx::query_scalar("SELECT $1::jsonb")
            .bind(revisions(&run))
            .fetch_one(&mut *tx)
            .await?;
        let user = sqlx::query_scalar("SELECT updated_by FROM lab_evaluation_runs WHERE id=$1")
            .bind(run.id)
            .fetch_one(&mut *tx)
            .await?;
        let op = Execution {
            id: Uuid::new_v4(),
            lease: Uuid::new_v4(),
            agent: 1,
            user,
            input: json!({"revisions":frozen}),
            model: report["analysis_llm_snapshot"].clone(),
        };
        let staged = || Prepared {
            id: run.id,
            version: version.clone(),
            mechanism: mechanism.into(),
            language: "en".into(),
            markdown: "Deferred report".into(),
            cost: 0.01,
        };
        let mut corrupt = frozen.clone();
        corrupt["run_fingerprint"] = json!("invalid");
        assert!(
            locked(&mut tx, mechanism, run.id, Some(&corrupt))
                .await
                .is_err()
        );
        let published = publish_operation(&mut tx, &op, staged()).await.unwrap();
        assert_eq!(published["analysis_markdown"], "Deferred report");
        assert!(published["agent_reviews"].is_array());
        assert!(published.get("results").is_none() && published.get("campaigns").is_none());
        assert!(publish_operation(&mut tx, &op, staged()).await.is_err());
        tx.rollback().await?;

        // A case-only correction leaves the run fingerprint intact but
        // invalidates the evidence captured when the provider was called.
        let mut tx = self.pool.begin().await?;
        sqlx::query("UPDATE lab_evaluation_run_cases SET error='Changed' WHERE run_id=$1")
            .bind(run.id)
            .execute(&mut *tx)
            .await?;
        assert!(publish_operation(&mut tx, &op, staged()).await.is_err());
        tx.rollback().await?;
        Ok(())
    }
}
