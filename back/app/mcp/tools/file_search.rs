use super::*;
use crate::app::{
    file_share::managed::Search,
    inference::embedding_router::{self, Accepted},
    memory,
};
use sqlx::Acquire;

enum Source {
    Managed(Search),
    Memory {
        key: String,
        grant: (i32, i32, [u8; 32]),
    },
}

pub(in crate::app::mcp) struct Pending {
    search: Source,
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
    let Some(mut args) = call_arguments(params, schema) else {
        return Ok(Dispatch::Complete(invalid_call(schema, params)));
    };
    let warning = remove_extra_arguments(&mut args, &schema, TOOL.name());
    let lexical = match permit.read(tx, &args).await {
        Ok(data) => data,
        Err(InferenceError::InvalidRequest(_)) => {
            return Ok(Dispatch::Complete(invalid_call(schema, params)));
        }
        Err(InferenceError::Storage) => return Err(ApiError::internal()),
        Err(_) => return Ok(unavailable()),
    };
    let prepared = if args["uri"] == "memory://" {
        let user = permit.search_user();
        let profile = embedding_router::search_profile(tx, user).await?;
        let Some(profile) = profile else {
            return Ok(Dispatch::Complete(wrap_result(
                Value::String(lexical),
                false,
                warning,
            )));
        };
        let mut probe = tx.begin().await?;
        let indexed = memory::indexed_query(
            &mut probe,
            principal.agent_id,
            user,
            permit.memory_origin,
            args["query"].as_str().unwrap_or_default(),
        )
        .await;
        probe.rollback().await?;
        if let Some((key, query)) = indexed.filter(|(key, _)| *key == profile) {
            let grant = (permit.service, permit.connection, permit.signature());
            Accepted::for_file_search(tx, encryption, user, principal.agent_id, vec![query])
                .await?
                .map(|admission| (Source::Memory { key, grant }, admission))
        } else {
            None
        }
    } else {
        Search::prepare(
            tx,
            principal.agent_id,
            &permit,
            &Value::Object(args.clone()),
            encryption,
        )
        .await?
        .map(|(search, admission)| (Source::Managed(search), admission))
    };
    let Some((search, admission)) = prepared else {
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
        if let Source::Memory { key, grant } = &self.search {
            if (permit.service, permit.connection, permit.signature()) != *grant {
                return Ok(tool_error(NOT_AVAILABLE));
            }
            if let Some(rows) = vectors {
                if embedding_router::search_profile(tx, permit.search_user())
                    .await?
                    .as_ref()
                    != Some(key)
                {
                    return Ok(tool_error(NOT_AVAILABLE));
                }
                return match permit
                    .finish_memory_search(tx, &Value::Object(self.args), key.clone(), rows)
                    .await
                {
                    Ok(data) => Ok(wrap_result(Value::String(data), false, self.warning)),
                    Err(InferenceError::Storage) => Err(ApiError::internal()),
                    Err(_) => Ok(tool_error(NOT_AVAILABLE)),
                };
            }
        }
        let lexical = match permit.read(tx, &self.args).await {
            Ok(data) => data,
            Err(InferenceError::Storage) => return Err(ApiError::internal()),
            Err(_) => return Ok(tool_error(NOT_AVAILABLE)),
        };
        let payload = if let (Some(vectors), Source::Managed(search)) = (vectors, self.search) {
            let Some(answer) = search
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
