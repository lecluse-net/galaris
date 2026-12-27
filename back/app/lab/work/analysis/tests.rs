//! Exercise the real provider transport, using the same temporary Lab profile
//! as the expected-output scenario. Assertions run after profile restoration.
use super::*;
use crate::app::lab::{datasets::from_work::tests::source, routes::tests::reader};
use sqlx::PgPool;
use std::sync::Mutex;

type Error = Box<dyn std::error::Error>;

pub(in crate::app::lab) struct Scenario {
    pool: PgPool,
    work: Uuid,
    editor: String,
    other: String,
    viewer: String,
    messages: Mutex<Vec<String>>,
}

impl Scenario {
    pub(in crate::app::lab) async fn new(pool: &PgPool) -> Result<Self, Error> {
        let (editor, assignment) = reader(pool, "EVALUATION_EDIT").await;
        let (other, second) = reader(pool, "EVALUATION_EDIT").await;
        let (viewer, _) = reader(pool, "EVALUATION_ACCESS").await;
        let work = source(pool, assignment).await;
        let hidden = source(pool, second).await;
        sqlx::query("UPDATE work SET source_work_id=$2,label='Invisible related work' WHERE id=$1")
            .bind(hidden)
            .bind(work)
            .execute(pool)
            .await?;
        sqlx::query("UPDATE work SET data=$2 WHERE id=$1")
            .bind(work)
            .bind(json!({"api-key":"synthetic-private","notes":"x".repeat(15500)}))
            .execute(pool)
            .await?;
        Ok(Self {
            pool: pool.clone(),
            work,
            editor,
            other,
            viewer,
            messages: Mutex::new(Vec::new()),
        })
    }

    pub(in crate::app::lab) async fn response(&self, body: &Value) -> Value {
        let text = body["messages"].to_string();
        if text.contains("Simulate source change") {
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                sqlx::query("UPDATE work SET revision=revision+1 WHERE id=$1")
                    .bind(self.work)
                    .execute(&self.pool),
            )
            .await
            .unwrap()
            .unwrap();
        }
        self.messages.lock().unwrap().push(text);
        json!({"verdict":"inconclusive","confidence":0.45,"summary":"Insufficient evidence",
            "goal_assessment":"Incomplete","observed_outcome":"The report is pending."})
    }

    pub(in crate::app::lab) async fn run(
        &self,
        base: &str,
        client: &reqwest::Client,
    ) -> Result<Vec<(StatusCode, Value)>, Error> {
        let endpoint = format!("{base}/work/{}", self.work);
        let analyze = async |token: &str, input: Value| {
            let response = client
                .post(format!("{endpoint}/analyze"))
                .bearer_auth(token)
                .json(&input)
                .send()
                .await?;
            Ok::<_, reqwest::Error>((response.status(), response.json::<Value>().await?))
        };
        let denied = analyze(&self.viewer, json!({})).await?;
        let missing = analyze(&self.editor, json!({})).await?;
        sqlx::query("INSERT INTO lab_work_items(work_id) VALUES($1)")
            .bind(self.work)
            .execute(&self.pool)
            .await?;
        let hidden = analyze(&self.other, json!({})).await?;
        let long_context = analyze(&self.editor, json!({"user_context":"a".repeat(6001)})).await?;
        let success = analyze(
            &self.editor,
            json!({"language":"zh","user_context":"What blocked this report?"}),
        )
        .await?;
        let stale = analyze(
            &self.editor,
            json!({"user_context":"Simulate source change"}),
        )
        .await?;
        let history = client
            .get(format!("{endpoint}/diagnoses"))
            .bearer_auth(&self.editor)
            .send()
            .await?;
        self.deferred_publication(&success.1).await?;
        Ok(vec![
            denied,
            missing,
            hidden,
            long_context,
            success,
            stale,
            (history.status(), history.json().await?),
        ])
    }

    async fn deferred_publication(&self, diagnosis: &Value) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let revision: i32 = sqlx::query_scalar("SELECT revision FROM work WHERE id=$1")
            .bind(self.work)
            .fetch_one(&mut *tx)
            .await?;
        let user = serde_json::from_value(diagnosis["created_by"].clone())?;
        let op = Execution {
            id: Uuid::new_v4(),
            lease: Uuid::new_v4(),
            agent: 1,
            user,
            model: json!({"label":"Synthetic analysis"}),
            input: json!({"request":{"work_id":self.work},"revisions":{"work_id":self.work,"work_revision":revision}}),
        };
        let staged = || Prepared {
            id: self.work,
            owner: Some(user),
            revision,
            language: "fr".into(),
            evidence: Evidence::default(),
            output: json!({"verdict":"inconclusive","confidence":0.4,"summary":"Insufficient evidence",
                "goal_assessment":"Incomplete","observed_outcome":"The report is pending."}),
            cost: 0.01,
            duration: 1.,
        };
        let mut formerly_global = staged();
        formerly_global.owner = None;
        assert!(
            publish_operation(&mut tx, &op, formerly_global)
                .await
                .is_err()
        );
        let published = publish_operation(&mut tx, &op, staged()).await.unwrap();
        assert_eq!(published["work_id"], json!(self.work));
        assert_eq!(published["work_revision"], revision);
        assert_eq!(published["created_by"], user);
        sqlx::query("UPDATE work SET revision=revision+1 WHERE id=$1")
            .bind(self.work)
            .execute(&mut *tx)
            .await?;
        let historical = publish_operation(&mut tx, &op, staged()).await.unwrap();
        assert_eq!(historical["work_revision"], revision);
        sqlx::query("DELETE FROM lab_work_items WHERE work_id=$1")
            .bind(self.work)
            .execute(&mut *tx)
            .await?;
        assert!(publish_operation(&mut tx, &op, staged()).await.is_err());
        tx.rollback().await?;
        Ok(())
    }

    pub(in crate::app::lab) fn verify(
        &self,
        responses: Vec<(StatusCode, Value)>,
    ) -> Result<(), Error> {
        assert_eq!(
            responses
                .iter()
                .map(|(s, _)| s.as_u16())
                .collect::<Vec<_>>(),
            [403, 404, 404, 200, 200, 200, 200],
            "{responses:?}"
        );
        let diagnosis = &responses[4].1;
        assert_eq!(diagnosis["work_id"], json!(self.work));
        assert_eq!(diagnosis["work_revision"], 3);
        assert_eq!(diagnosis["language"], "zh");
        assert_eq!(diagnosis["verdict"], "inconclusive");
        assert_eq!(diagnosis["prompt_version"], "work-diagnostic-v1");
        assert_eq!(diagnosis["evidence"]["truncated"], false);
        assert_eq!(diagnosis["evidence"]["work_count"], 1);
        assert_eq!(diagnosis["evidence"]["has_agent_configuration"], true);
        assert!(diagnosis["cost"].as_f64().unwrap() > 0.);
        assert!(!diagnosis.to_string().contains("What blocked this report?"));
        assert_eq!(responses[5].1["work_revision"], diagnosis["work_revision"]);
        assert_eq!(
            responses[6].1,
            json!([responses[5].1, diagnosis, responses[3].1])
        );
        let messages = self.messages.lock().unwrap();
        assert_eq!(messages.len(), 3);
        assert!(messages[0].contains(&"a".repeat(6001)));
        let messages = &messages[1..];
        assert!(messages[0].contains("Simplified Chinese"));
        assert!(messages[0].contains("What blocked this report?"));
        assert!(messages[0].contains(&"x".repeat(15500)));
        assert!(!messages[0].contains("section truncated by the Lab"));
        assert!(messages[0].contains("[REDACTED]"));
        assert!(!messages[0].contains("Invisible related work"));
        assert!(!messages[0].contains("synthetic-private"));
        assert!(messages[1].contains("answer in French"));
        Ok(())
    }
}
