use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    source_work_uri: Option<String>,
}

impl Review {
    pub(super) async fn sources(
        &self,
        tx: &mut Tx<'_>,
        id: Option<Uuid>,
    ) -> Result<Vec<(Uuid, String)>, InferenceError> {
        sqlx::query_as("SELECT w.id,w.status::text FROM public.work w
        CROSS JOIN LATERAL (SELECT coalesce(max(t.finished_at),w.updated_at,w.created_at) AS finished
        FROM public.work_attempts t WHERE t.work_id=w.id) f
        WHERE w.agent_id=$1 AND w.deleted_at IS NULL AND w.goal_id IS DISTINCT FROM $2
        AND w.status IN ('SUCCESS','ERROR') AND w.lease_token IS NULL AND ($5::uuid IS NULL OR w.id=$5)
        AND f.finished>=$3 AND f.finished<$4 ORDER BY f.finished DESC,w.id LIMIT 13 FOR SHARE OF w")
        .bind(self.agent).bind(self.goal).bind(self.start).bind(self.end).bind(id)
        .fetch_all(&mut **tx).await.map_err(storage)
    }

    pub(super) async fn evidence(
        &self,
        tx: &mut Tx<'_>,
        args: &Map<String, Value>,
    ) -> Result<Value, InferenceError> {
        let Request { source_work_uri } =
            serde_json::from_value(json!(args)).map_err(|_| INVALID)?;
        if let Some(uri) = source_work_uri {
            let id = uri
                .strip_prefix("galaris://work/")
                .and_then(|s| Uuid::parse_str(s).ok())
                .filter(|id| uri == format!("galaris://work/{id}"))
                .ok_or(INVALID)?;
            let (_, status) = self.sources(tx, Some(id)).await?.pop().ok_or(DENIED)?;
            let mut observations = vec![
                json!({"reference":uri,"kind":"terminal_result","status":status,"name":"","detail":"","retryable":null,"duration_seconds":null}),
            ];
            // Only structured decisions can support a change. Prose, provider
            // errors and historic tool arguments can contain private material.
            let judgement: Option<(Uuid, String, bool)> = sqlx::query_as(
                "SELECT c.id,c.verdict::text,c.progress_changed
              FROM public.goal_cycles c JOIN public.goals g ON g.id=c.goal_id JOIN public.work w ON w.id=c.work_id AND w.goal_id=g.id
              WHERE c.work_id=$1 AND g.agent_id=$2 AND g.deleted_at IS NULL AND c.status='DECIDED'
              AND c.verdict IS NOT NULL AND c.progress_changed IS NOT NULL FOR SHARE OF c,g",
            )
            .bind(id)
            .bind(self.agent)
            .fetch_optional(&mut **tx)
            .await
            .map_err(storage)?;
            let mut positive = Vec::new();
            let mut negative = Vec::new();
            let mut signal = if status == "SUCCESS" {
                "unverified_success"
            } else {
                "no_reusable_signal"
            };
            if let Some((cycle, verdict, changed)) = judgement {
                let reference = format!("goal-cycle:{cycle}");
                let name = if changed {
                    "progress_changed"
                } else {
                    "no_progress"
                };
                observations.push(
                    json!({"reference":reference,"kind":"goal_judgement","name":name,
                    "status":verdict,"detail":"","retryable":null,"duration_seconds":null}),
                );
                if changed {
                    signal = "goal_validation";
                    positive.push(reference)
                } else if verdict == "STOP" {
                    signal = "goal_refutation";
                    negative.push(reference)
                }
            }
            return Ok(
                json!({"work_uri":uri,"terminal_status":status,"language":"","label":"","objective":"",
                "final_result":"","normalized_error":"","driver_code":"","model_code":"","effort":"","route":"",
                "observations":observations,"signal":signal,"learning_eligible":!positive.is_empty()||!negative.is_empty(),
                "learning_evidence_refs":{"REINFORCE":positive,"WEAKEN":negative,"CREATE":[],"REVISE":[]}}),
            );
        }
        let rows = self.sources(tx, None).await?;
        let sources = rows
            .iter()
            .take(12)
            .map(|(id, status)| json!({"work_uri":format!("galaris://work/{id}"),"status":status}))
            .collect::<Vec<_>>();
        let slug = self
            .code
            .to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|v| !v.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        if slug.is_empty() {
            return Err(DENIED);
        }
        Ok(
            json!({"goal_uri":format!("galaris://goal/{}",self.goal),"goal_revision":self.revision,
        "period_start":self.start.to_rfc3339(),"period_end":self.end.to_rfc3339(),"skill_code_prefix":format!("learned-{slug}-"),
        "sample_truncated":rows.len()>12,"sources":sources}),
        )
    }
}
