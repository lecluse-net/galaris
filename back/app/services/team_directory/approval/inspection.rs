//! Trace disclosure needs two distinct accounts and a live supervisor.
//! The grant is for a bounded, immutable response, never a future query.
use super::*;
use crate::app::incident::inspection::{self as incident_inspection, InspectionError};
use crate::app::services::native_capabilities::{self as native, Inspection};

// The grant supplies the live scope. Each source owns its projection and redaction.
type ReadTrace = for<'a> fn(
    &'a mut sqlx::PgConnection, Option<i32>, Option<&'a [i32]>, Uuid,
) -> crate::core::events::Reply<'a, Result<String, InferenceError>>;

pub(crate) struct TraceReaders {
    pub(crate) round: ReadTrace,
    pub(crate) voice: ReadTrace,
}

pub(crate) static TRACE_READERS: std::sync::OnceLock<TraceReaders> = std::sync::OnceLock::new();

fn incident_error(error: InspectionError) -> InferenceError {
    match error {
        InspectionError::Forbidden => InferenceError::Forbidden,
        InspectionError::InvalidSelection => InferenceError::InvalidRequest("Invalid incident selection."),
        InspectionError::Storage => InferenceError::Storage,
    }
}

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
    pub(crate) async fn authorize_observation(
        self, db: &mut Tx<'_>, op: Inspection, args: Value, result: &Value,
    ) -> Result<(), InferenceError> {
        use crate::app::{services::round_requests, inference, services::providers::multimedia};
        let denied = InferenceError::Forbidden;
        let id = |field: &str| serde_json::from_value::<Uuid>(args[field].clone()).map_err(|_| denied);
        match op {
            Inspection::Calls => inference::inspection::verify_list(db, self.owner, self.members, args, result).await,
            Inspection::Call => inference::inspection::verify_detail(db, self.owner, self.members.as_deref(), args, result).await,
            Inspection::Incidents | Inspection::Incident => incident_inspection::authorize_observation(
                db, self.members.as_deref(), op == Inspection::Incidents, &args, result,
            ).await.map_err(incident_error),
            Inspection::Round | Inspection::Voice => {
                let voice = op == Inspection::Voice;
                let round = id(if voice { "turn_id" } else { "round_id" })?;
                Box::pin(round_requests::authorize_inspection(
                    db, self.owner, self.members.as_deref(), round, voice, result,
                )).await
            }
            Inspection::Media => {
                let Some([agent]) = self.members.as_deref() else { return Err(denied) };
                multimedia::authorize_generation(db, *agent, id("run_id")?).await
            }
        }
    }

    pub(crate) fn scope_hash(&self) -> Result<[u8; 32], InferenceError> {
        use sha2::{Digest, Sha256};
        Ok(Sha256::digest(serde_json::to_vec(self).map_err(|_| InferenceError::Storage)?).into())
    }
}
enum Access {
    Ask,
    Enabled,
    Receipt,
}

pub(crate) async fn grant(
    db: &mut Tx<'_>,
    agent: i32,
    inspection: Inspection,
) -> Result<Grant, InferenceError> {
    authorize(db, agent, inspection, Access::Ask).await
}
pub(crate) async fn enabled(
    db: &mut Tx<'_>,
    agent: i32,
    inspection: Inspection,
) -> Result<Grant, InferenceError> {
    authorize(db, agent, inspection, Access::Enabled).await
}

// The parked binding can have moved from Ask to a local allow. The
// ledger still verifies the exact account, policy and sealed response.
pub(crate) async fn for_receipt(
    db: &mut Tx<'_>,
    agent: i32,
    inspection: Inspection,
) -> Result<Grant, InferenceError> {
    authorize(db, agent, inspection, Access::Receipt).await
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
            return crate::app::services::providers::multimedia::inspect_generation(db, *agent, run).await;
        }
        if matches!(inspection, Inspection::Round | Inspection::Voice) {
            #[cfg(test)]
            crate::bind_administration();
            let readers = TRACE_READERS.get().ok_or(InferenceError::Storage)?;
            let (read, field, invalid) = if inspection == Inspection::Voice {
                (readers.voice, "turn_id", "Invalid voice turn UUID.")
            } else {
                (readers.round, "round_id", "Invalid conversation UUID.")
            };
            let id = serde_json::from_value(args[field].clone())
                .map_err(|_| InferenceError::InvalidRequest(invalid))?;
            return read(db, self.owner, self.members.as_deref(), id).await;
        }
        if inspection.incident() {
            return incident_inspection::inspect(
                db,
                self.members.as_deref(),
                inspection == Inspection::Incidents,
                args,
            )
            .await
            .map_err(incident_error);
        }
        crate::app::inference::inspection::inspect(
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
    access: Access,
) -> Result<Grant, InferenceError> {
    lock_internal_execute(db).await?;
    let (scope, mode, source) = lock_policy_for(db, agent, Action::Inspect(inspection)).await?;
    let allowed = match access {
        Access::Ask => mode == PolicyMode::Ask,
        Access::Enabled => mode == PolicyMode::Enabled,
        Access::Receipt => {
            mode == PolicyMode::Ask
                || (mode == PolicyMode::Enabled && source == PolicySource::Connection)
        }
    };
    if !allowed {
        return Err(InferenceError::Forbidden);
    }
    let manager = native::lock_active_manager(db, agent).await?;
    if inspection == Inspection::Media {
        return Ok(Grant {
            scope,
            manager,
            owner: Some(manager),
            members: Some(vec![agent]),
            management: None,
        });
    }
    let additional: &[&str] = match inspection {
        Inspection::Voice => &["VOICE_HISTORY_ACCESS", "VOICE_HISTORY_CONTROL"],
        Inspection::Round => &["CONVERSATION_ACCESS", "CONVERSATION_CONTROL"],
        _ => &[],
    };
    let roles: &[&str] = if inspection.incident() {
        &["INCIDENT_ACCESS", "INCIDENT_EDIT"]
    } else {
        &["LLM_CALL_ACCESS", "LLM_CALL_CONTROL"]
    };
    let codes = [roles, additional, &["AGENT_MANAGE_ALL"]].concat();
    let granted = native::manager_grants(db, manager, &codes)
        .await
        .map_err(storage)?;
    if !roles.iter().any(|code| granted.contains(*code))
        || !additional.is_empty() && !additional.iter().any(|code| granted.contains(*code))
    {
        return Err(InferenceError::Forbidden);
    }
    let global = granted.contains("AGENT_MANAGE_ALL");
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
    identity: &Identity,
) -> Result<(configuration::AgentConfiguration, String), InferenceError> {
    let held = for_receipt(db, proposal.agent_id, inspection).await?;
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
    // Until approval, the exact response is part of what is being approved.
    // Once completed, recompute its fingerprint from the authenticated receipt
    // and check the disclosed identities against the live grant. Never select
    // a new page or hydrate a trace again in order to publish the old one.
    let sealed: Option<(Uuid, String, Option<String>)> = sqlx::query_as(
        "SELECT id,configuration_fingerprint,encrypted_receipt
           FROM public.service_action_authorizations
          WHERE operation_key=$1 AND status='completed' AND agent_id=$2
            AND connection_id=$3 AND service_id=$4 AND context_key=$5 AND capability_name=$6",
    ).bind(&identity.operation_key).bind(proposal.agent_id).bind(proposal.scope.connection_id)
        .bind(proposal.scope.service_id).bind(&identity.context_key).bind(inspection.tool().name)
        .fetch_optional(&mut **db).await.map_err(storage)?;
    let content = if let Some((request, configuration, ciphertext)) = sealed {
        let denied = InferenceError::Forbidden;
        let raw = key.decrypt(ciphertext.as_deref().ok_or(denied)?).map_err(|_| denied)?;
        let receipt: DirectoryReceipt = serde_json::from_str(&raw).map_err(|_| denied)?;
        if !receipt.matches(request, proposal.operation_id, &identity.operation_key,
            &fingerprint_bytes(key, &identity.arguments), &configuration)
        {
            return Err(denied);
        }
        let result = Value::String(receipt.content);
        held.authorize_observation(db, inspection, args.clone(), &result).await?;
        let Value::String(content) = result else { return Err(denied) };
        content
    } else {
        held.read(db, inspection, args.clone()).await?
    };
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
