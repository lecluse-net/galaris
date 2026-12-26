use super::*;
use crate::{app::services::native_capabilities::mail::Read, bridge::mail::agent::Plan};

pub(in crate::app::mcp) struct Pending {
    direct: Option<crate::bridge::mail::agent::Direct>,
    request: Plan,
    arguments: Value,
    operation: Read,
    warning: Option<Value>,
}
pub(super) async fn prepare(
    tx: &mut Transaction<'_, Postgres>,
    key: Option<&Encryption>,
    principal: &Principal,
    params: &Value,
    op: Read,
) -> Result<Dispatch, ApiError> {
    let Some(key) = key.filter(|_| principal.internal_driver) else {
        return Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE)));
    };
    let schema = Tool::Mail(op).schema();
    let Some(mut args) = call_arguments(params, schema) else {
        return Ok(Dispatch::Complete(invalid_call(schema, params)));
    };
    if matches!(op, Read::Change(_) | Read::Process) && unknown_fields(schema, &args) {
        return Ok(Dispatch::Complete(invalid_call(schema, params)));
    }
    let warning = remove_extra_arguments(&mut args, schema, op.tool().name);
    let arguments = Value::Object(args);
    let mut request =
        match Box::pin(Plan::prepare(tx, key, principal.agent_id, op, &arguments)).await {
            Ok(plan) => plan,
            Err(InferenceError::InvalidRequest(_)) => {
                return Ok(Dispatch::Complete(invalid_call(schema, params)));
            }
            Err(InferenceError::Storage) => return Err(ApiError::internal()),
            Err(_) => return Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE))),
        };
    if matches!(op, Read::Change(_))
        && (request.pending() || params["_meta"].get("galaris.authorization/v1").is_some())
    {
        let Some(proposal) = request.proposal() else {
            return Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE)));
        };
        let mut meta = params["_meta"].clone();
        if let Some(id) = proposal.delivery {
            if !meta.is_object() {
                meta = json!({})
            }
            meta["galaris.execution/v1"] = json!({"operation_id":id});
        }
        let internal = json!({"name":op.tool().name,"arguments":proposal,"_meta":meta});
        return match Box::pin(approval::call(
            tx,
            principal,
            Tool::Mail(op),
            &internal,
            key,
        ))
        .await
        {
            Ok(reply) => Ok(reply),
            Err(InferenceError::Storage) => Err(ApiError::internal()),
            Err(_) => Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE))),
        };
    }
    if request.pending()
        || (matches!(op, Read::Get | Read::Process)
            && params["_meta"].get("galaris.authorization/v1").is_some())
    {
        let Some(proposal) = request.proposal() else {
            return Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE)));
        };
        let mut meta = params["_meta"].clone();
        if !meta.is_object() {
            meta = json!({})
        }
        // Retrying the same receipt under a fresh model call id must not
        // create another decision for this message.
        meta["galaris.execution/v1"] = json!({"operation_id":proposal.receipt});
        let internal = json!({"name":"mail_process","arguments":proposal,"_meta":meta});
        let decision = Box::pin(approval::call(
            tx,
            principal,
            Tool::Mail(Read::Process),
            &internal,
            key,
        ))
        .await;
        match decision {
            Ok(Dispatch::Complete(reply)) if op == Read::Get && reply["isError"] == false => {
                request = match Box::pin(Plan::prepare(tx, key, principal.agent_id, op, &arguments))
                    .await
                {
                    Ok(grant) if !grant.pending() => grant,
                    Err(InferenceError::Storage) => return Err(ApiError::internal()),
                    _ => return Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE))),
                };
            }
            Ok(reply) => return Ok(reply),
            Err(InferenceError::Storage) => return Err(ApiError::internal()),
            Err(_) => return Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE))),
        }
    }
    if op == Read::Process {
        let result = match request.process(tx).await {
            Ok(result) => with_warning(approval_result(result), warning),
            Err(InferenceError::Storage) => return Err(ApiError::internal()),
            Err(_) => tool_error(NOT_AVAILABLE),
        };
        return Ok(Dispatch::Complete(result));
    }
    let direct = if request.requires_source() {
        None
    } else {
        match request.direct(tx).await {
            Ok(direct) => direct,
            Err(InferenceError::Storage) => return Err(ApiError::internal()),
            Err(_) => return Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE))),
        }
    };
    Ok(Dispatch::Mail(Box::new(Pending {
        direct,
        request,
        arguments,
        operation: op,
        warning,
    })))
}

impl Pending {
    pub(in crate::app::mcp) fn archive(
        &self,
        result: &Value,
    ) -> Option<crate::bridge::mail::agent::Archive> {
        if crate::bridge::mail::agent::Archive::needed(result) {
            self.request.archive()
        } else {
            None
        }
    }
    pub(in crate::app::mcp) fn requires_source(&self) -> bool {
        self.request.requires_source()
    }
    pub(in crate::app::mcp) async fn verify_source(&self) -> bool {
        self.request.verify_source().await.is_ok()
    }
    pub(in crate::app::mcp) async fn claim_submission(
        &mut self,
        tx: &mut Transaction<'_, Postgres>,
        key: &Encryption,
        agent: i32,
    ) -> Result<bool, ApiError> {
        if !self.current(tx, key, agent).await? {
            return Ok(false);
        }
        self.direct = match self.request.direct(tx).await {
            Ok(value) => value,
            Err(InferenceError::Storage) => return Err(ApiError::internal()),
            Err(_) => return Ok(false),
        };
        Ok(self.direct.is_some())
    }
    pub(in crate::app::mcp) fn status(&self) -> bool {
        self.operation == Read::Status
    }
    pub(in crate::app::mcp) async fn check_status(&self, folders: Value) -> Option<Value> {
        self.request.status(folders).await
    }
    pub(in crate::app::mcp) async fn execute(&mut self, pool: &sqlx::PgPool) -> Option<Value> {
        if let Some(submission) = self.direct.take() {
            return submission.execute(pool).await;
        }
        self.request.execute().await
    }
    pub(in crate::app::mcp) async fn current(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        key: &Encryption,
        agent: i32,
    ) -> Result<bool, ApiError> {
        match self.request.revalidate(tx, key, agent, &self.arguments).await {
            Ok(current) => Ok(current),
            Err(InferenceError::Storage) => Err(ApiError::internal()),
            _ => Ok(false),
        }
    }
    pub(in crate::app::mcp) async fn finish(
        self,
        tx: &mut Transaction<'_, Postgres>,
        key: &Encryption,
        agent: i32,
        response: Option<Value>,
    ) -> Result<Value, ApiError> {
        if !self.current(tx, key, agent).await? {
            return Ok(tool_error(NOT_AVAILABLE));
        }
        Ok(match response {
            Some(result) => {
                self.request.record(tx, &result).await?;
                with_warning(approval_result(result), self.warning)
            }
            None => tool_error("Mail provider unavailable."),
        })
    }
}
