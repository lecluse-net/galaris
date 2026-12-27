use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    source_work_uri: Option<String>,
}

impl Review {
    pub(super) fn skill_prefix(&self) -> String {
        let slug = self
            .code
            .to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        if slug.is_empty() {
            format!("learned-{}-", self.agent)
        } else {
            format!("learned-{slug}-")
        }
    }

    pub(super) async fn sources(
        &self,
        tx: &mut Tx<'_>,
        id: Option<Uuid>,
    ) -> Result<Vec<(Uuid, String)>, InferenceError> {
        crate::app::work::review_sources(tx, self.agent, self.goal, self.start, self.end, id.as_ref().map(std::slice::from_ref))
            .await
            .map_err(storage)
    }

    pub(crate) async fn authorize_evidence(
        &self, tx: &mut Tx<'_>, args: &Map<String, Value>, result: &Value,
    ) -> Result<(), InferenceError> {
        let detail = args.get("source_work_uri").filter(|v| !v.is_null());
        let rows = if let Some(uri) = detail {
            if uri != &result["work_uri"] { return Err(DENIED); }
            std::slice::from_ref(result)
        } else {
            result["sources"].as_array().ok_or(DENIED)?.as_slice()
        };
        let ids = rows.iter().map(|row| {
            row["work_uri"].as_str().and_then(|s| s.strip_prefix("galaris://work/"))
                .and_then(|s| Uuid::parse_str(s).ok()).ok_or(DENIED)
        }).collect::<Result<Vec<_>, _>>()?;
        let visible = crate::app::work::review_sources(
            tx, self.agent, self.goal, self.start, self.end, Some(&ids),
        ).await.map_err(storage)?;
        if visible.len() != ids.len() { return Err(DENIED); }
        for item in result["observations"].as_array().into_iter().flatten() {
            if item["kind"] == "goal_judgement" {
                let id = item["reference"].as_str().and_then(|s| s.strip_prefix("goal-cycle:"))
                    .and_then(|s| Uuid::parse_str(s).ok()).ok_or(DENIED)?;
                sqlx::query_scalar::<_, Uuid>(
                    "SELECT c.id FROM public.goal_cycles c JOIN public.goals g ON g.id=c.goal_id
                     JOIN public.work w ON w.id=c.work_id AND w.goal_id=g.id
                     WHERE c.id=$1 AND c.work_id=ANY($2) AND g.agent_id=$3 AND g.deleted_at IS NULL
                     FOR SHARE OF c,g"
                ).bind(id).bind(&ids).bind(self.agent).fetch_optional(&mut **tx).await.map_err(storage)?
                 .ok_or(DENIED)?;
            }
        }
        Ok(())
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
            let eligible = !positive.is_empty() || !negative.is_empty();
            let revision = observations
                .iter()
                .filter(|_| eligible)
                .map(|row| &row["reference"])
                .collect::<Vec<_>>();
            return Ok(
                json!({"work_uri":uri,"terminal_status":status,"language":"","label":"","objective":"",
                "final_result":"","normalized_error":"","driver_code":"","model_code":"","effort":"","route":"",
                "observations":observations,"signal":signal,"learning_eligible":eligible,
                "learning_evidence_refs":{"REINFORCE":positive,"WEAKEN":negative,"CREATE":positive,"REVISE":revision}}),
            );
        }
        let rows = self.sources(tx, None).await?;
        let sources = rows
            .iter()
            .map(|(id, status)| json!({"work_uri":format!("galaris://work/{id}"),"status":status}))
            .collect::<Vec<_>>();
        Ok(
            json!({"goal_uri":format!("galaris://goal/{}",self.goal),"goal_revision":self.revision,
        "period_start":self.start.to_rfc3339(),"period_end":self.end.to_rfc3339(),"skill_code_prefix":self.skill_prefix(),
        "sample_truncated":false,"sources":sources}),
        )
    }
}
