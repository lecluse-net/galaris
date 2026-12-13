//! Trace disclosure needs two distinct accounts and a live supervisor.
//! The grant is for a bounded, immutable response, never a future query.
use super::*;
use crate::app::services::native_capabilities::{self as native, Inspection};

#[derive(serde::Serialize)]
pub(crate) struct Grant {
    #[serde(skip)]
    pub(crate) scope: PolicyScope,
    pub(crate) manager: i32,
    owner: Option<i32>,
    members: Option<Vec<i32>>,
    management: Option<(i32, i32)>,
}

impl Grant {
    pub(crate) fn scope_hash(&self) -> Result<[u8; 32], InferenceError> {
        use sha2::{Digest, Sha256};
        Ok(Sha256::digest(serde_json::to_vec(self).map_err(|_| InferenceError::Storage)?).into())
    }
}
pub(crate) async fn grant(
    db: &mut Tx<'_>,
    agent: i32,
    inspection: Inspection,
) -> Result<Grant, InferenceError> {
    authorize(db, agent, inspection, PolicyMode::Ask).await
}
pub(crate) async fn enabled(
    db: &mut Tx<'_>,
    agent: i32,
    inspection: Inspection,
) -> Result<Grant, InferenceError> {
    authorize(db, agent, inspection, PolicyMode::Enabled).await
}

impl Grant {
    pub(crate) async fn read(
        self,
        db: &mut Tx<'_>,
        inspection: Inspection,
        args: Value,
    ) -> Result<String, InferenceError> {
        if inspection == Inspection::Media {
            let Some([agent]) = self.members.as_deref() else {
                return Err(InferenceError::Forbidden);
            };
            let run = serde_json::from_value(args["run_id"].clone())
                .map_err(|_| InferenceError::InvalidRequest("Invalid generation UUID."))?;
            return crate::app::multimedia::inspect_generation(db, *agent, run).await;
        }
        if inspection == Inspection::Round {
            let round = serde_json::from_value(args["round_id"].clone())
                .map_err(|_| InferenceError::InvalidRequest("Invalid conversation UUID."))?;
            return Box::pin(crate::app::conversation::inspect_round(
                db,
                self.owner,
                self.members.as_deref(),
                round,
            ))
            .await;
        }
        if inspection == Inspection::Voice {
            let turn = serde_json::from_value(args["turn_id"].clone())
                .map_err(|_| InferenceError::InvalidRequest("Invalid voice turn UUID."))?;
            return Box::pin(crate::app::voice::inspect_turn(
                db,
                self.owner,
                self.members.as_deref(),
                turn,
            ))
            .await;
        }
        if inspection.incident() {
            return crate::app::incident::inspection::inspect(
                db,
                self.members.as_deref(),
                inspection == Inspection::Incidents,
                args,
            )
            .await;
        }
        crate::app::llm::inspection::inspect(
            db,
            self.owner,
            self.members,
            inspection == Inspection::Calls,
            args,
        )
        .await
    }
}

async fn authorize(
    db: &mut Tx<'_>,
    agent: i32,
    inspection: Inspection,
    expected: PolicyMode,
) -> Result<Grant, InferenceError> {
    lock_internal_execute(db).await?;
    let (scope, mode, _) = lock_policy_for(db, agent, Action::Inspect(inspection)).await?;
    if mode != expected {
        return Err(InferenceError::Forbidden);
    }
    native::lock_active_manager(db, agent).await?;
    let manager: i32 = sqlx::query_scalar("SELECT user_id FROM public.agents WHERE id=$1")
        .bind(agent)
        .fetch_one(&mut **db)
        .await
        .map_err(storage)?;
    if inspection == Inspection::Media {
        return Ok(Grant {
            scope,
            manager,
            owner: Some(manager),
            members: Some(vec![agent]),
            management: None,
        });
    }
    if inspection == Inspection::Voice
        && !authorize::lock_any(
            db,
            manager,
            None,
            &["VOICE_HISTORY_ACCESS", "VOICE_HISTORY_CONTROL"],
        )
        .await
        .map_err(storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    if inspection == Inspection::Round
        && !authorize::lock_any(
            db,
            manager,
            None,
            &["CONVERSATION_ACCESS", "CONVERSATION_CONTROL"],
        )
        .await
        .map_err(storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    let roles = if inspection.incident() {
        &["INCIDENT_ACCESS", "INCIDENT_EDIT"]
    } else {
        &["LLM_CALL_ACCESS", "LLM_CALL_CONTROL"]
    };
    if !authorize::lock_any(db, manager, None, roles)
        .await
        .map_err(storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    let global = authorize::lock_any(db, manager, None, &["AGENT_MANAGE_ALL"])
        .await
        .map_err(storage)?;
    let management = native::lock_native_account(db, agent, "service").await?;
    let members = match native::local_management_scope(db, management.1)
        .await?
        .as_deref()
    {
        Some("personal") => Some(vec![agent]),
        Some("team") => Some(
            crate::app::agent::directory::active_team_agent_ids(db, agent)
                .await
                .map_err(storage)?,
        ),
        Some("all") => None,
        _ => return Err(InferenceError::Forbidden),
    };
    Ok(Grant {
        scope,
        manager,
        owner: (!global).then_some(manager),
        members,
        management: Some(management),
    })
}

pub(super) async fn snapshot(
    db: &mut Tx<'_>,
    key: &Encryption,
    proposal: &DirectoryApprovalProposal,
    inspection: Inspection,
    args: &Value,
) -> Result<(configuration::AgentConfiguration, String), InferenceError> {
    let held = grant(db, proposal.agent_id, inspection).await?;
    if held.scope != proposal.scope
        || matches!(proposal.context,ApprovalContext::Work{requester_user_id,..} if held.manager!=requester_user_id)
    {
        return Err(InferenceError::Forbidden);
    }
    let (label, schema): (String, Value) = sqlx::query_as(
        "SELECT label,connection_schema FROM public.services WHERE id=$1 AND code=$2",
    )
    .bind(held.scope.service_id)
    .bind(inspection.service())
    .fetch_one(&mut **db)
    .await
    .map_err(storage)?;
    let mut tool = json!({"name":inspection.tool().name,"management":held.management,"owner":held.owner,
        "members":held.members,"schema":schema});
    let content = held.read(db, inspection, args.clone()).await?;
    tool["response"] = json!(fingerprint_bytes(key, &content));
    Ok((
        configuration::AgentConfiguration {
            label,
            params: Default::default(),
            tool,
        },
        content,
    ))
}
