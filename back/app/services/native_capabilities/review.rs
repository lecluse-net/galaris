use super::*;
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
                description: "Apply one verified judgement to an existing personal skill. Use the exact source_work_uri and operation {action:REINFORCE or WEAKEN,target_skill_id,expected_revision,evidence_refs,rationale,confidence}. Use only the corresponding nonempty learning_evidence_refs from the source Work.",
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
                serde_json::json!({"additionalProperties":false,"properties":{"expected_revision":{"minimum":1,"type":"integer"},"tracking_content":{"maxLength":8000,"minLength":1,"type":"string"}},"required":["expected_revision","tracking_content"],"type":"object"})
            }
        }
    }
    pub(crate) async fn account(
        self,
        tx: &mut Transaction<'_, Postgres>,
        agent: i32,
    ) -> Result<(i32, i32), InferenceError> {
        Self::require(tx, agent, &[self.tool()]).await
    }

    pub(crate) async fn cycle_account(
        tx: &mut Transaction<'_, Postgres>,
        agent: i32,
    ) -> Result<(i32, i32), InferenceError> {
        Self::require(tx, agent, &[Self::Evidence.tool(), Self::Record.tool()]).await
    }

    async fn require(
        tx: &mut Transaction<'_, Postgres>,
        agent: i32,
        tools: &[&Tool],
    ) -> Result<(i32, i32), InferenceError> {
        lock_active_manager(tx, agent).await?;
        lock_internal_execute(tx).await?;
        let (service, connection) = lock_native_account(tx, agent, "goal").await?;
        require_all(tx, service, connection, tools).await?;
        Ok((service, connection))
    }
}

pub(crate) const ASK_REFERRER: Tool = Tool {
    name: "goal_ask_referrer",
    description: "Ask the current Goal's configured human referrer a single question. Use only if an answer is required. Ask once, with this tool alone. The cycle waits for a private reply.",
    default: State::Enabled,
    conversation: false,
};
pub(crate) async fn referrer_account(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<(i32, i32), InferenceError> {
    lock_active_manager(tx, agent).await?;
    lock_internal_execute(tx).await?;
    let (service, connection) = lock_native_account(tx, agent, "goal").await?;
    require_enabled(tx, service, connection, &ASK_REFERRER).await?;
    Ok((service, connection))
}
