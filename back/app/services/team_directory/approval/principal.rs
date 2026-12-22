//! Visible MCP tokens have no Work checkpoint. Recover the exact operation
//! from sealed arguments and verify the live token and signed snapshot.
use super::*;
use crate::app::agent::directory::management::Permit;

pub(super) fn sealed_arguments(
    proposal: &DirectoryApprovalProposal,
    arguments: &str,
) -> Result<String, InferenceError> {
    if matches!(proposal.context, ApprovalContext::Principal { .. }) {
        canonical(&json!({"mcp_operation":proposal.operation_id,"arguments":arguments}))
    } else {
        Ok(arguments.to_owned())
    }
}

pub(super) async fn lock_token(
    db: &mut Tx<'_>,
    agent: i32,
    token: i32,
    expected: Option<[u8; 32]>,
) -> Result<ApprovalContext, InferenceError> {
    let hash = crate::app::mcp::lock_visible_token(db, agent, token)
        .await
        .map_err(storage)?
        .ok_or(InferenceError::Forbidden)?;
    let mut token_hash = [0; 32];
    hex::decode_to_slice(hash, &mut token_hash).map_err(|_| InferenceError::Forbidden)?;
    if expected.is_some_and(|previous| previous != token_hash) {
        return Err(InferenceError::Forbidden);
    }
    Ok(ApprovalContext::Principal {
        token_id: token,
        token_hash,
    })
}

pub(crate) async fn scope(
    db: &mut Tx<'_>,
    agent: i32,
    action: Action,
) -> Result<(PolicyScope, Option<[u8; 32]>), InferenceError> {
    if let Action::Service(op) = action {
        let grant = crate::app::services::service_change::grant(db, agent, op).await?;
        return Ok((grant.scope, Some(grant.hash)));
    }
    if let Action::Inspect(op) = action {
        return Ok((inspection::for_receipt(db, agent, op).await?.scope, None));
    }
    if let Some(query) = action.administration() {
        let (service_id, connection_id, permit) =
            Permit::authorize_with_mode(db, agent, query, true).await?;
        Ok((
            PolicyScope {
                service_id,
                connection_id,
            },
            Some(permit.scope_hash()?),
        ))
    } else {
        // A continuation can carry the decision that enabled this exact
        // directory read. A new enabled call uses the ordinary read path.
        let (scope, mode, source) =
            super::super::work_directory_policy(db, agent, action.directory()?).await?;
        if mode != PolicyMode::Ask
            && !(mode == PolicyMode::Enabled && source == PolicySource::Connection)
        {
            return Err(InferenceError::Forbidden);
        }
        Ok((scope, None))
    }
}

pub(crate) async fn propose(
    db: &mut Tx<'_>,
    agent: i32,
    token: i32,
    action: Action,
    operation_id: Uuid,
    input: Value,
) -> Result<DirectoryApprovalProposal, InferenceError> {
    let context = lock_token(db, agent, token, None).await?;
    if matches!(action,Action::MailProcess|Action::MailChange(_)) {
        let mail:crate::bridge::mail::agent::Proposal=serde_json::from_value(input).map_err(|_|InferenceError::Forbidden)?;
        if mail.operation().tool().name!=action.name(){return Err(InferenceError::Forbidden)}
        return Ok(DirectoryApprovalProposal{
            agent_id:agent,operation_id,context,
            scope:PolicyScope{connection_id:mail.account,service_id:mail.service},
            arguments:DirectoryApprovalInput::Mail(mail)
        })
    }
    let (scope, authority) = scope(db, agent, action).await?;
    let arguments = if let Action::Service(op) = action {
        DirectoryApprovalInput::Service(crate::app::services::service_change::Request::new(
            op,
            input,
            authority.ok_or(InferenceError::Forbidden)?,
            operation_id,
        )?)
    } else if let Action::Inspect(op) = action {
        DirectoryApprovalInput::Inspect(op, input)
    } else if let Some(hash) = authority {
        DirectoryApprovalInput::AgentAdmin(
            crate::app::services::agent_admin_request::AgentAdminRequest::new(action, input, hash)?,
        )
    } else {
        let read = action.directory()?;
        let invalid = InferenceError::InvalidRequest("Invalid directory arguments.");
        if !read.valid_arguments(&input)
            || input.as_object().is_none_or(|args| {
                args.keys()
                    .any(|name| read.schema()["properties"].get(name).is_none())
            })
        {
            return Err(invalid);
        }
        match read {
            DirectoryRead::List => {
                DirectoryApprovalInput::List(serde_json::from_value(input).map_err(|_| invalid)?)
            }
            DirectoryRead::Members => {
                DirectoryApprovalInput::Members(serde_json::from_value(input).map_err(|_| invalid)?)
            }
            DirectoryRead::Agents => {
                DirectoryApprovalInput::Agents(serde_json::from_value(input).map_err(|_| invalid)?)
            }
        }
    };
    Ok(DirectoryApprovalProposal {
        agent_id: agent,
        operation_id,
        context,
        scope,
        arguments,
    })
}

pub(crate) async fn recover(
    db: &mut Tx<'_>,
    encryption: &Encryption,
    agent: i32,
    context: &str,
    action: Action,
    request: Uuid,
) -> Result<(DirectoryApprovalProposal, Option<ApprovalProof>), InferenceError> {
    lock_approval_owner(db, agent).await?;
    let token = context
        .strip_prefix("principal:")
        .and_then(|id| id.parse::<i32>().ok())
        .ok_or(InferenceError::Forbidden)?;
    let encrypted:String=sqlx::query_scalar("SELECT encrypted_arguments FROM public.service_action_authorizations
        WHERE id=$1 AND context_key=$2 AND agent_id=$3 AND encrypted_arguments IS NOT NULL
        AND ((mode='ask' AND status IN ('pending','approved'))
             OR (mode='enabled' AND policy_source='connection' AND status='approved' AND decision_source='human')) AND (expires_at IS NULL OR expires_at>clock_timestamp())")
        .bind(request).bind(context).bind(agent).fetch_optional(&mut **db).await.map_err(storage)?.ok_or(InferenceError::Forbidden)?;
    #[derive(Deserialize)]
    struct Envelope {
        mcp_operation: Uuid,
        arguments: String,
    }
    let raw = encryption
        .decrypt(&encrypted)
        .map_err(|_| InferenceError::Forbidden)?;
    let held: Envelope = serde_json::from_str(&raw).map_err(|_| InferenceError::Forbidden)?;
    let input = serde_json::from_str(&held.arguments).map_err(|_| InferenceError::Forbidden)?;
    let proposal = propose(db, agent, token, action, held.mcp_operation, input).await?;
    let current = inspect(db, encryption, &proposal, request).await?;
    if current.status == ApprovalStatus::Closed {
        return Err(InferenceError::Forbidden);
    }
    Ok((proposal, current.proof))
}
