//! A review can only inspect outcomes from its own preceding period.
//! The run, scope and occurrence are derived from Work, never from tool input.
use super::*;
use crate::app::{document, tools::{State, Tool}};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Map;
mod evidence;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReviewOperation {
    Evidence,
    Learn,
    Record,
}
impl ReviewOperation {
    pub(crate) const ALL: [Self; 3] = [Self::Evidence, Self::Learn, Self::Record];
    pub(crate) fn tool(self) -> &'static Tool {
        match self {
            Self::Evidence => &Tool {
                name: "goal_retrospective_evidence",
                description: "Inspect your previous calendar period of completed Work, then inspect one returned source_work_uri. Only structured Goal decisions support learning.",
                default: State::Enabled,
                conversation: false,
            },
            Self::Learn => &Tool {
                name: "goal_retrospective_learn",
                description: "Apply one judgement to your personal skills. Supply source_work_uri and an operation with action, evidence_refs from the corresponding learning_evidence_refs, rationale and confidence (0 to 1). CREATE requires a code using the returned skill_code_prefix and a complete SKILL.md in markdown. REINFORCE, WEAKEN and REVISE use target_skill_id. REVISE also needs expected_revision and the complete revised markdown. A zero changed count means no change was applied.",
                default: State::Enabled,
                conversation: false,
            },
            Self::Record => &Tool {
                name: "goal_retrospective_record",
                description: "Write a short HTML summary of your review. Cite Work URIs without private details. Supply goal_revision from the evidence tool as expected_revision.",
                default: State::Enabled,
                conversation: false,
            },
        }
    }
    pub(crate) fn schema(self) -> serde_json::Value {
        match self {
            Self::Evidence => {
                serde_json::json!({"additionalProperties":false,"properties":{"source_work_uri":{"anyOf":[{"type":"string"},{"type":"null"}],"default":null}},"type":"object"})
            }
            Self::Learn => {
                serde_json::json!({"additionalProperties":false,"properties":{"source_work_uri":{"type":"string"},"operation":{"additionalProperties":true,"type":"object"}},"required":["source_work_uri","operation"],"type":"object"})
            }
            Self::Record => {
                serde_json::json!({"additionalProperties":false,"properties":{"expected_revision":{"minimum":1,"type":"integer"},"tracking_content":{"minLength":1,"type":"string"}},"required":["expected_revision","tracking_content"],"type":"object"})
            }
        }
    }
}

/// Goal verifies the occurrence and its evidence. Only the tool caller
/// coordinates a skill change with its commit guard.
pub(crate) enum ReviewResult {
    Complete(Value),
    Learn { agent: i32, prefix: String, evidence: Value, operation: Value },
    Replay { agent: i32, prefix: String, operation: Value, receipt: Value },
}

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
        let cadence: super::super::cadence::Cadence =
            serde_json::from_value(config).map_err(|_| DENIED)?;
        let start = cadence.period_start(end).ok_or(DENIED)?;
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
    ) -> Result<ReviewResult, InferenceError> {
        match self.operation {
            ReviewOperation::Evidence => self.evidence(tx, args).await.map(ReviewResult::Complete),
            ReviewOperation::Learn => {
                if let Some(saved) = receipt {
                    let source = args.get("source_work_uri").ok_or(INVALID)?;
                    let id = source
                        .as_str()
                        .and_then(|s| s.strip_prefix("galaris://work/"))
                        .and_then(|s| Uuid::parse_str(s).ok())
                        .ok_or(INVALID)?;
                    if source != &saved["source_work_uri"]
                        || self.sources(tx, Some(id)).await?.is_empty()
                    {
                        return Err(DENIED);
                    }
                    return Ok(ReviewResult::Replay {
                        agent: self.agent,
                        prefix: self.skill_prefix(),
                        operation: args.get("operation").ok_or(INVALID)?.clone(),
                        receipt: saved.clone(),
                    });
                }
                let mut source = args.clone();
                let operation = source.remove("operation").ok_or(INVALID)?;
                if !source.get("source_work_uri").is_some_and(Value::is_string) {
                    return Err(INVALID);
                }
                let evidence = self.evidence(tx, &source).await?;
                Ok(ReviewResult::Learn {
                    agent: self.agent, prefix: self.skill_prefix(), evidence, operation,
                })
            }
            ReviewOperation::Record => self.record(tx, args, receipt).await.map(ReviewResult::Complete),
        }
    }

    async fn record(
        &self,
        tx: &mut Tx<'_>,
        args: &Map<String, Value>,
        receipt: Option<&Value>,
    ) -> Result<Value, InferenceError> {
        let Record {
            expected_revision,
            tracking_content,
        } = serde_json::from_value(json!(args)).map_err(|_| INVALID)?;
        if expected_revision < 1
            || tracking_content.is_empty()
        {
            return Err(INVALID);
        }
        use crate::core::editorial::fragment::{Profile, normalize_fragment};
        let html =
            normalize_fragment(&tracking_content, Profile::RichText).map_err(|_| INVALID)?;
        if html.is_empty() {
            return Err(INVALID);
        }
        let current =
            document::load_goal_tracking_for_judgement(tx, self.goal, self.agent, self.document)
                .await
                .map_err(storage)?
                .ok_or(DENIED)?;
        if let Some(saved) = receipt {
            return Ok(saved.clone());
        }
        let revision = if expected_revision != self.revision {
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
