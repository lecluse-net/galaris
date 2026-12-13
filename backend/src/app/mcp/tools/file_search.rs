use super::*;
use crate::app::{file_share::managed::Search, llm::embedding_router::Accepted};

pub(in crate::app::mcp) struct Pending {
    search: Search,
    args: Map<String, Value>,
    warning: Option<Value>,
}

const TOOL: Tool = Tool::DocumentRead(caps::DocumentRead::Search);

pub(super) async fn prepare(
    tx: &mut Transaction<'_, Postgres>,
    principal: &Principal,
    params: &Value,
    encryption: Option<&Encryption>,
) -> Result<Dispatch, ApiError> {
    let unavailable = || Dispatch::Complete(tool_error(NOT_AVAILABLE));
    let Some(Authorized::DocumentRead(permit)) = TOOL.authorize(tx, principal).await? else {
        return Ok(unavailable());
    };
    let schema = TOOL.schema();
    let Some(mut args) = call_arguments(params) else {
        return Ok(Dispatch::Complete(invalid_arguments(&schema)));
    };
    let warning = remove_extra_arguments(&mut args, &schema, TOOL.name());
    let lexical = match permit.read(tx, &args).await {
        Ok(data) => data,
        Err(InferenceError::InvalidRequest(_)) => {
            return Ok(Dispatch::Complete(invalid_arguments(&schema)));
        }
        Err(InferenceError::Storage) => return Err(ApiError::internal()),
        Err(_) => return Ok(unavailable()),
    };
    let Some((search, admission)) = Search::prepare(
        tx,
        principal.agent_id,
        &permit,
        &Value::Object(args.clone()),
        encryption,
    )
    .await?
    else {
        return Ok(Dispatch::Complete(wrap_result(
            Value::String(lexical),
            false,
            warning,
        )));
    };
    Ok(Dispatch::FileSearch(
        Box::new(Pending {
            search,
            args,
            warning,
        }),
        Box::new(admission),
    ))
}

impl Pending {
    pub(in crate::app::mcp) async fn finish(
        self,
        tx: &mut Transaction<'_, Postgres>,
        principal: &Principal,
        vectors: Option<Vec<Vec<f64>>>,
    ) -> Result<Value, ApiError> {
        let Some(Authorized::DocumentRead(permit)) = TOOL.authorize(tx, principal).await? else {
            return Ok(tool_error(NOT_AVAILABLE));
        };
        let lexical = match permit.read(tx, &self.args).await {
            Ok(data) => data,
            Err(InferenceError::Storage) => return Err(ApiError::internal()),
            Err(_) => return Ok(tool_error(NOT_AVAILABLE)),
        };
        let payload = if let Some(vectors) = vectors {
            let Some(answer) = self
                .search
                .finish(tx, &permit, &Value::Object(self.args), vectors)
                .await?
            else {
                return Ok(tool_error(NOT_AVAILABLE));
            };
            answer
        } else {
            lexical
        };
        Ok(wrap_result(Value::String(payload), false, self.warning))
    }
}
