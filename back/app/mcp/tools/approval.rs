//! MCP continuations identify a single intent. A continuation does not
//! authorize execution. Only a current human decision can do that.
use super::*;
use crate::app::services::team_directory::approval::{
    self as ledger, Action, ApprovalOutcome, ApprovalStatus,
};
use uuid::Uuid;
const META: &str = "galaris.authorization/v1";
const EXECUTION: &str = "galaris.execution/v1";
type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Default)]
pub(super) struct Discovery {
    generations: Option<Vec<crate::app::multimedia::contracts::Operation>>,
}

pub(super) async fn offered(
    tx: &mut Tx<'_>,
    principal: &Principal,
    tool: Tool,
    encryption: Option<&Encryption>,
    discovery: Option<&mut Discovery>,
) -> Result<bool, ApiError> {
    let Some(key) = encryption else {
        return Ok(false);
    };
    let Some(action) = Action::from_name(tool.name()).filter(|_| principal.internal_driver) else {
        return Ok(false);
    };
    if let Action::Service(caps::ServiceChange::Generation(op)) = action {
        if principal.managed || principal.task.is_some() {
            return Ok(false);
        }
        let available = if let Some(discovery) = discovery {
            let offers = match &mut discovery.generations {
                Some(offers) => offers,
                slot @ None => slot.insert(crate::app::multimedia::generation_offers_in(
                    tx, key, principal.agent_id, principal.token_id,
                ).await?),
            };
            offers.contains(&op)
        } else {
            crate::app::multimedia::generation_available_in(
                tx, key, principal.agent_id, principal.token_id, op,
            ).await?
        };
        if !available {
            return Ok(false);
        }
    }
    match ledger::principal::scope(tx, principal.agent_id, action).await {
        Ok(_) if action == ledger::dispatch::ACTION || action==Action::Service(caps::ServiceChange::GenerateImage) => {
            match ledger::dispatch::check_available(tx, key, principal.agent_id).await {
                Ok(_) => Ok(true),
                Err(InferenceError::Storage) => Err(ApiError::internal()),
                Err(_) => Ok(false),
            }
        }
        Ok(_) => Ok(true),
        Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => Ok(false),
        Err(_) => Err(ApiError::internal()),
    }
}

pub(in crate::app::mcp) fn control(request: Uuid, continuation: Option<String>) -> Value {
    let (status, disposition, message) = if continuation.is_some() {
        (
            "pending",
            "authorization_required",
            "Human approval is required.",
        )
    } else {
        (
            "closed",
            "authorization_closed",
            "Approval unavailable or expired.",
        )
    };
    json!({"isError":true,"content":[{"type":"text","text":message}],
           "_meta":{(META):{"request_id":request,"status":status,"disposition":disposition,"continuation":continuation}}})
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Continuation {
    principal: i32,
    agent: i32,
    name: String,
    operation: Uuid,
    request: Uuid,
}

pub(super) async fn call(
    tx: &mut Tx<'_>,
    principal: &Principal,
    tool: Tool,
    params: &Value,
    key: &Encryption,
) -> Result<Dispatch, InferenceError> {
    let action = Action::from_name(tool.name()).ok_or(InferenceError::Forbidden)?;
    let meta = &params["_meta"];
    let mut operation = None;
    if let Some(execution) = meta.get(EXECUTION) {
        operation = Some(
            execution["operation_id"]
                .as_str()
                .and_then(|id| Uuid::parse_str(id).ok())
                .ok_or(InferenceError::Forbidden)?,
        );
    }
    let args = if matches!(tool, Tool::Mail(_)) {
        // Mail already checked the public arguments. Preserve the adapter's
        // exact account-bound proposal when recording the approval.
        params["arguments"].as_object().cloned().ok_or(InferenceError::Forbidden)?
    } else {
        let schema = tool.schema();
        let Some(args) = call_arguments(params, schema) else {
            return Ok(Dispatch::Complete(invalid_call(schema, params)));
        };
        if unknown_fields(schema, &args) {
            return Ok(Dispatch::Complete(invalid_call(schema, params)));
        }
        args
    };
    // Visible MCP clients can retry with just an invocation key. The ledger
    // also binds the operation to the token, account, tool and arguments.
    if matches!(action, Action::Service(caps::ServiceChange::Generation(_)))
        && let Some(invocation) = args.get("invocation_key").and_then(Value::as_str)
    {
        let digest = key.authenticate(b"mcp.multimedia.invocation.v1\0", invocation.as_bytes());
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&digest[..16]);
        operation = Some(Uuid::from_bytes(bytes));
    }
    let mut request = None;
    if let Some(auth) = meta.get(META) {
        let raw = key
            .decrypt(
                auth["continuation"]
                    .as_str()
                    .ok_or(InferenceError::Forbidden)?,
            )
            .map_err(|_| InferenceError::Forbidden)?;
        let saved: Continuation =
            serde_json::from_str(&raw).map_err(|_| InferenceError::Forbidden)?;
        if saved.principal != principal.token_id
            || saved.agent != principal.agent_id
            || saved.name != tool.name()
            || operation.is_some_and(|id| id != saved.operation)
            || auth
                .get("request_id")
                .is_some_and(|id| *id != json!(saved.request))
        {
            return Err(InferenceError::Forbidden);
        }
        operation = Some(saved.operation);
        request = Some(saved.request);
    }
    let operation = operation.unwrap_or_else(Uuid::new_v4);
    let proposal = ledger::principal::propose(
        tx,
        principal.agent_id,
        principal.token_id,
        action,
        operation,
        Value::Object(args),
    )
    .await?;
    let decision = match request {
        Some(id) => ledger::inspect(tx, key, &proposal, id).await?,
        None => ledger::reserve(tx, key, &proposal).await?,
    };
    let id = decision.id;
    if matches!(action, Action::Service(caps::ServiceChange::Generation(_)))
        && matches!(decision.status, ApprovalStatus::Approved | ApprovalStatus::Completed)
    {
        let result = Box::pin(ledger::generation(tx, key, &proposal, id)).await?;
        return Ok(Dispatch::Complete(super::approval_result(result)));
    }
    if decision.status == ApprovalStatus::Approved && action.dispatch() {
        return Ok(Dispatch::Deferred(Box::new(
            ledger::dispatch::start(tx, key, proposal, id).await?,
        )));
    }
    let reply: Result<Value, InferenceError> = match decision.status {
        ApprovalStatus::Pending => {
            let continuation = Continuation {
                principal: principal.token_id,
                agent: principal.agent_id,
                name: tool.name().to_owned(),
                operation,
                request: id,
            };
            let raw = serde_json::to_string(&continuation).map_err(|_| InferenceError::Storage)?;
            Ok(control(id, Some(key.encrypt(&raw))))
        }
        ApprovalStatus::Closed => Ok(control(id, None)),
        ApprovalStatus::Approved | ApprovalStatus::Completed => {
            match ledger::complete(tx, key, &proposal, id).await? {
                ApprovalOutcome::Completed(data) => {
                    if decision.status == ApprovalStatus::Completed {
                        proposal.authorize_directory_receipt(tx, &data).await?;
                    }
                    let payload = if action.administration().is_some() || matches!(action,Action::MailProcess|Action::MailChange(_))
                        || matches!(action, Action::Service(caps::ServiceChange::Process(_) | caps::ServiceChange::PdfPage | caps::ServiceChange::AnalysisStart | caps::ServiceChange::AnalysisCancel |caps::ServiceChange::Goal(_)|caps::ServiceChange::Topic(_)|caps::ServiceChange::Lab(_)))
                        || matches!(action,Action::Service(caps::ServiceChange::Skill(op)) if !op.auxiliary())
                        || matches!(action,Action::Inspect(op) if op.structured())
                    {
                        serde_json::from_str(&data).map_err(|_| InferenceError::Storage)?
                    } else {
                        Value::String(data)
                    };
                    Ok(super::approval_result(payload))
                }
                ApprovalOutcome::CompletedMissing => Ok(tool_error(
                    crate::app::services::team_directory::TEAM_NOT_FOUND_MESSAGE,
                )),
                _ => Ok(control(id, None)),
            }
        }
    };
    reply.map(Dispatch::Complete)
}
