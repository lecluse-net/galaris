//! An options request may require provider discovery. Preserve the authorized
//! account and selection and release database locks before network I/O.
use super::*;
use crate::app::agent::directory::DirectoryError;
use crate::{app::llm::personal_preferences::LiveVoices, core::http::AppState};
type Tx<'a> = Transaction<'a, Postgres>;

pub(in crate::app::mcp) struct VoicePlan {
    authority: (i32, i32, (i32, bool, bool)),
    args: Map<String, Value>,
    selection: LiveVoices,
    warning: Option<Value>,
}
const OPTIONS: caps::AgentReference = caps::AgentReference::Options;

pub(super) async fn prepare(
    tx: &mut Tx<'_>,
    principal: &Principal,
    params: &Value,
) -> Result<Dispatch, ApiError> {
    let (service, connection, permit) =
        match agent_management::Permit::authorize(tx, principal.agent_id, OPTIONS).await {
            Ok(data) => data,
            Err(DirectoryError::Storage) => return Err(ApiError::internal()),
            Err(_) => return Ok(Dispatch::Complete(tool_error(NOT_AVAILABLE))),
        };
    let schema = permit.schema();
    let Some(mut args) = call_arguments(params, &schema) else {
        return Ok(Dispatch::Complete(invalid_call(&schema, params)));
    };
    let warning = remove_extra_arguments(&mut args, &schema, OPTIONS.tool().name);
    match permit.read(tx, args.clone(), false).await {
        Ok(_) => (),
        Err(DirectoryError::Storage) => return Err(ApiError::internal()),
        Err(_) => return Ok(Dispatch::Complete(invalid_call(&schema, params))),
    }
    Ok(Dispatch::Voices(Box::new(VoicePlan {
        authority: (service, connection, permit.scope()),
        args,
        selection: LiveVoices::current(tx).await?,
        warning,
    })))
}

impl VoicePlan {
    pub(in crate::app::mcp) async fn discover(
        &self,
        state: &AppState,
    ) -> Vec<(i32, String, String)> {
        self.selection.discover(state).await
    }
    pub(in crate::app::mcp) async fn finish(
        self,
        tx: &mut Tx<'_>,
        principal: &Principal,
        voices: Vec<(i32, String, String)>,
    ) -> Result<Value, ApiError> {
        let (service, connection, permit) =
            match agent_management::Permit::authorize(tx, principal.agent_id, OPTIONS).await {
                Ok(data) => data,
                Err(DirectoryError::Storage) => return Err(ApiError::internal()),
                Err(_) => return Ok(tool_error(NOT_AVAILABLE)),
            };
        if (service, connection, permit.scope()) != self.authority
            || LiveVoices::current(tx).await? != self.selection
        {
            return Ok(tool_error(NOT_AVAILABLE));
        }
        let mut page = permit
            .read(tx, self.args, false)
            .await
            .map_err(|_| ApiError::internal())?;
        permit
            .append_voices(&mut page, voices)
            .map_err(|_| ApiError::internal())?;
        Ok(wrap_result(page, false, self.warning))
    }
}
