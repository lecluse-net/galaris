//! A weekly review can only inspect outcomes from its own preceding period.
//! The run, scope and occurrence are derived from Work, never from tool input.
use super::*;
use crate::app::{document, services::native_capabilities::ReviewOperation};
use chrono::{DateTime, Days, TimeZone, Utc};
use serde::Deserialize;
use serde_json::Map;
mod evidence;

pub(crate) struct Review {
    agent: i32,
    user: i32,
    code: String,
    cycle: Uuid,
    goal: Uuid,
    document: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    revision: i32,
    operation: ReviewOperation,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    expected_revision: i32,
    tracking_content: String,
}

impl Review {
    pub(crate) async fn admit(
        tx: &mut Tx<'_>,
        work: Uuid,
        agent: i32,
        operation: ReviewOperation,
    ) -> Result<Self, InferenceError> {
        let (goal,user,code,cycle,document,revision,end,config):(Uuid,i32,String,Uuid,Uuid,i32,DateTime<Utc>,Value)=sqlx::query_as(
        "SELECT g.id,a.user_id,a.code,c.id,g.tracking_document_id,g.revision,o.scheduled_at,p.config
        FROM public.work w JOIN public.goals g ON g.id=w.goal_id AND g.agent_id=w.agent_id
        JOIN public.agents a ON a.id=w.agent_id AND a.user_id=w.requester_user_id
        JOIN public.goal_cycles c ON c.goal_id=g.id AND c.work_id=w.id
        JOIN public.goal_occurrences o ON o.goal_id=g.id AND o.cycle_id=c.id AND o.state='linked'
        JOIN public.goal_calendar_plans p ON p.goal_id=g.id AND p.id=o.plan_id
        WHERE w.id=$1 AND w.agent_id=$2 AND a.deleted_at IS NULL AND g.deleted_at IS NULL
          AND g.is_weekly_retrospective AND g.status='ACTIVE' AND w.deleted_at IS NULL
          AND w.status='EXEC' AND NOT w.paused AND NOT w.cancel_requested
          AND c.status='RUNNING' AND c.verdict IS NULL AND o.scheduled_at<=clock_timestamp()
          AND w.data->'goal_cycle_id'=to_jsonb(c.id)
          AND w.data->'native_goal_admission'=jsonb_build_object('schema_version','galaris.goal-work-admission/v1','goal_id',g.id,'cycle_id',c.id)
        FOR SHARE OF a,w,c,o,p FOR NO KEY UPDATE OF g").bind(work).bind(agent).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
        if config["frequency"] != "WEEKLY" {
            return Err(DENIED);
        }
        let zone: chrono_tz::Tz = config["timezone"]
            .as_str()
            .ok_or(DENIED)?
            .parse()
            .map_err(|_| DENIED)?;
        let interval = config
            .get("interval")
            .map_or(Some(1), Value::as_u64)
            .filter(|n| (1..=365).contains(n))
            .ok_or(DENIED)?;
        let wall = end
            .with_timezone(&zone)
            .naive_local()
            .checked_sub_days(Days::new(7 * interval))
            .ok_or(DENIED)?;
        let start = zone
            .from_local_datetime(&wall)
            .earliest()
            .ok_or(DENIED)?
            .with_timezone(&Utc);
        Ok(Self {
            goal,
            user,
            code,
            agent,
            cycle,
            document,
            start,
            end,
            revision,
            operation,
        })
    }

    pub(crate) fn signature(&self) -> [u8; 32] {
        Sha256::digest(
            json!([
                self.goal,
                self.cycle,
                self.agent,
                self.user,
                self.code,
                self.document,
                self.start,
                self.end
            ])
            .to_string(),
        )
        .into()
    }
    pub(crate) async fn call(
        &self,
        tx: &mut Tx<'_>,
        args: &Map<String, Value>,
        receipt: Option<&Value>,
    ) -> Result<Value, InferenceError> {
        match self.operation {
            ReviewOperation::Evidence => {
                let mut value = self.evidence(tx, args).await?;
                // This cycle's record tool advances the revision. The source
                // list and its date bounds still need exact revalidation.
                if let Some(old) = receipt
                    .and_then(|v| v.get("goal_revision"))
                    .and_then(Value::as_i64)
                    && old > 0
                    && old <= i64::from(self.revision)
                    && value.get("goal_revision").is_some()
                {
                    value["goal_revision"] = json!(old);
                }
                Ok(value)
            }
            ReviewOperation::Learn => {
                let mut source = args.clone();
                let operation = source.remove("operation").ok_or(INVALID)?;
                if !source.get("source_work_uri").is_some_and(Value::is_string) {
                    return Err(INVALID);
                }
                let evidence = self.evidence(tx, &source).await?;
                Box::pin(crate::app::skill::learning::apply_judgement(
                    tx, self.agent, &evidence, &operation, receipt,
                ))
                .await
            }
            ReviewOperation::Record => self.record(tx, args, receipt.is_some()).await,
        }
    }

    async fn record(
        &self,
        tx: &mut Tx<'_>,
        args: &Map<String, Value>,
        verify: bool,
    ) -> Result<Value, InferenceError> {
        let Record {
            expected_revision,
            tracking_content,
        } = serde_json::from_value(json!(args)).map_err(|_| INVALID)?;
        if expected_revision < 1
            || tracking_content.is_empty()
            || tracking_content.chars().count() > 8000
        {
            return Err(INVALID);
        }
        use crate::core::editorial::fragment::{Profile, normalize_fragment};
        let html =
            normalize_fragment(&tracking_content, Profile::RichText, false).map_err(|_| INVALID)?;
        if html.is_empty() {
            return Err(INVALID);
        }
        let current =
            document::load_goal_tracking_for_judgement(tx, self.goal, self.agent, self.document)
                .await
                .map_err(storage)?
                .ok_or(DENIED)?;
        let revision = if verify || expected_revision != self.revision {
            if current.content != html || expected_revision > self.revision {
                return Err(INVALID);
            }
            self.revision
        } else {
            document::update_goal_tracking_as(
                tx,
                self.user,
                false,
                self.agent,
                self.goal,
                self.document,
                None,
                Some(&tracking_content),
            )
            .await
            .map_err(rejected)?;
            let revision:i32=sqlx::query_scalar("UPDATE public.goals SET revision=revision+1,updated_by=$2,updated_at=clock_timestamp()
                WHERE id=$1 AND revision=$3 RETURNING revision").bind(self.goal).bind(self.user).bind(expected_revision).fetch_one(&mut **tx).await.map_err(storage)?;
            crate::app::memory::stage_goal_projections(tx, &[self.goal])
                .await
                .map_err(storage)?;
            crate::core::websocket::notify(tx, "goal.update", None, json!({"id":self.goal}))
                .await
                .map_err(storage)?;
            revision
        };
        Ok(json!({"goal_uri":format!("galaris://goal/{}",self.goal),"goal_revision":revision}))
    }
}
