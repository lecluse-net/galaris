//! Agent tools consume the same live accounts and capabilities as the file browser.
use super::{
    archive_read, connected, discovery, documentation_navigation as nav, documentation_read,
};
use crate::{
    app::{inference::contracts::InferenceError, file_share::providers::services::native_capabilities as caps},
    core::{authorize, crypto::Encryption},
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};

type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid connected file request.");

async fn allowed(tx: &mut Tx<'_>, agent: i32, user: i32) -> Result<bool, InferenceError> {
    Ok(crate::app::agent::lock_managed(tx, agent, user, false)
        .await
        .map_err(|_| STORAGE)?
        && authorize::lock_any(tx, user, None, &["FILE_ACCESS", "FILE_EDIT"])
            .await
            .map_err(|_| STORAGE)?)
}

mod declarations;
pub(crate) use declarations::*;

mod change;
pub(crate) use change::{
    Change, change_schema, connected_change, connected_creation, connected_path,
};

async fn operations(
    tx: &mut Tx<'_>,
    user: i32,
    account: (i32, i32),
) -> Result<Vec<&'static str>, InferenceError> {
    use crate::app::connection::capabilities::State;
    use self::FileChange::*;
    let edit = authorize::lock_any(tx, user, None, &["FILE_EDIT"])
        .await
        .map_err(|_| STORAGE)?;
    let reads = [
        &FILE_INFO,
        &FILE_READ,
        &FILE_LIST,
        &FILE_SEARCH,
    ];
    let writes = [
        &FILE_CREATE,
        Write.tool(),
        Append.tool(),
        Edit.tool(),
        Rename.tool(),
        Copy.tool(),
    ];
    let tools = [reads.as_slice(), writes.as_slice()].concat();
    let grants = caps::tool_policies(tx, account.0, Some(account.1), &tools).await?;
    Ok(tools
        .iter()
        .zip(grants)
        .filter_map(|(tool, grant)| {
            let enabled = match grant.effective_state {
                State::Enabled => true,
                State::Ask => writes.iter().any(|op| op.name == tool.name),
                _ => false,
            };
            (enabled && (edit || reads.iter().any(|op| op.name == tool.name))).then_some(tool.name)
        })
        .collect())
}

/// Preserve provider capabilities. Expose which of them can be invoked in
/// this session separately, including tools subject to approval.
fn project(mut item: Value, tools: &[&str]) -> Value {
    let offered: Vec<_> = tools
        .iter()
        .copied()
        .filter(|name| {
            item["capabilities"].as_array().is_some_and(|caps| {
                caps.iter()
                    .any(|cap| cap.as_str() == name.strip_prefix("file_"))
            })
        })
        .collect();
    if offered.contains(&"file_create") {
        item["create_path"] = item["uri"].clone();
    }
    if offered.contains(&"file_search") {
        item["search_uri"] = item["uri"].clone();
        item["search_mode"] = json!("name");
        item["search_modes"] = if tools.contains(&"file_read") {
            json!(["name", "text"])
        } else {
            json!(["name"])
        };
    }
    item["available_tools"] = json!(offered);
    item
}

pub(crate) async fn authorize_roots(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    account: (i32, i32),
    entries: &[&Value],
) -> Result<(), InferenceError> {
    if !allowed(tx, agent, user).await? {
        return Err(DENIED);
    }
    let ops = operations(tx, user, account).await?;
    for entry in entries {
        let uri = entry["uri"].as_str().ok_or(DENIED)?;
        if entry["available_tools"].as_array().ok_or(DENIED)?.iter()
            .any(|tool| !tool.as_str().is_some_and(|name| ops.contains(&name)))
            || connected::binding(tx, agent, uri).await.map_err(|_| STORAGE)?.is_none()
        {
            return Err(DENIED);
        }
    }
    Ok(())
}

pub(crate) async fn roots(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    account: (i32, i32),
) -> Result<Vec<Value>, InferenceError> {
    if !allowed(tx, agent, user).await? {
        return Ok(vec![]);
    }
    let ops = operations(tx, user, account).await?;
    let mut roots = discovery::connected_roots(tx, agent)
        .await
        .map_err(|_| STORAGE)?;
    for item in &mut roots {
        let uri = format!("{}://", item["scheme"].as_str().ok_or(STORAGE)?);
        item["uri"] = json!(uri);
        item["service_code"] = item["scheme"].clone();
        *item = project(item.take(), &ops);
        if item["available_tools"]
            .as_array()
            .is_some_and(|v| v.iter().any(|op| op == "file_list"))
        {
            item["list_uri"] = json!(uri);
        }
    }
    Ok(roots)
}

enum Request {
    Info,
    Read(usize, usize),
    List {
        limit: usize,
        cursor: String,
        query: Option<String>,
        text: bool,
        recursive: bool,
    },
}

pub(crate) struct Plan {
    agent: i32,
    connection: i32,
    client: connected::Transport,
    scheme: String,
    path: String,
    request: Option<Request>,
    operations: Vec<&'static str>,
    pub(crate) signature: [u8; 32],
}

impl Request {
    fn parse(tool: &str, args: &Map<String, Value>) -> Result<Self, InferenceError> {
        let request = match tool {
            "file_read" => {
                let (_, offset, count) =
                    documentation_read::parse_arguments(args.clone()).map_err(|_| INVALID)?;
                Request::Read(offset, count)
            }
            "file_info" => {
                nav::parse_arguments(nav::Tool::Info, args.clone()).map_err(|_| INVALID)?;
                Request::Info
            }
            "file_list" => {
                let (_, nav::Operation::List { limit, cursor }) =
                    nav::parse_arguments(nav::Tool::List, args.clone()).map_err(|_| INVALID)?
                else {
                    return Err(INVALID);
                };
                Request::List {
                    limit,
                    cursor,
                    query: None,
                    text: false,
                    recursive: args
                        .get("recursive")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                }
            }
            "file_search" => {
                let input = Value::Object(args.clone());
                let query = input["query"].as_str().ok_or(INVALID)?.trim();
                if query.is_empty()
                    || !matches!(input["mode"].as_str(), None | Some("name" | "text"))
                {
                    return Err(INVALID);
                }
                let limit = input["max_results"].as_u64().unwrap_or(50);
                if limit == 0 {
                    return Err(INVALID);
                }
                Request::List {
                    limit: limit as usize,
                    cursor: input["cursor"].as_str().unwrap_or_default().into(),
                    query: Some(query.into()),
                    text: input["mode"] == "text",
                    recursive: input["recursive"].as_bool().unwrap_or(true),
                }
            }
            _ => return Err(INVALID),
        };
        Ok(request)
    }
}

pub(crate) async fn mounted(
    tx: &mut Tx<'_>,
    agent: i32,
    args: &Map<String, Value>,
) -> Result<bool, InferenceError> {
    let Some((scheme, _)) = args
        .get("uri")
        .and_then(Value::as_str)
        .and_then(|u| u.split_once("://"))
    else {
        return Ok(false);
    };
    if !archive_read::service_scheme(scheme) {
        return Ok(false);
    }
    Ok(connected::binding(tx, agent, &format!("{scheme}://"))
        .await
        .map_err(|_| STORAGE)?
        .is_some())
}

impl Plan {
    pub(crate) async fn prepare(
        tx: &mut Tx<'_>,
        agent: i32,
        user: i32,
        account: (i32, i32),
        tool: &str,
        args: &Map<String, Value>,
        key: &Encryption,
    ) -> Result<Option<Self>, InferenceError> {
        let Some(uri) = args.get("uri").and_then(Value::as_str) else {
            return Ok(None);
        };
        let Some((scheme, path)) = uri.split_once("://") else {
            return Ok(None);
        };
        if !archive_read::service_scheme(scheme) || !allowed(tx, agent, user).await? {
            return Ok(None);
        }
        // Check the root as well as the exact path. Mixed Messenger accounts
        // and ambiguous services have no routable File Sharing root.
        let root = format!("{scheme}://");
        let Some(binding) = connected::binding(tx, agent, &root)
            .await
            .map_err(|_| STORAGE)?
        else {
            return Ok(None);
        };
        if !crate::app::connection::runtime::lock_file_account(tx, agent, binding.connection_id)
            .await
            .map_err(|_| STORAGE)?
        {
            return Err(DENIED);
        }
        let Some((_, client)) = connected::bound_account(
            tx,
            agent,
            uri,
            Some((binding.connection_id, &binding.stamp)),
            Some(key),
        )
        .await
        .map_err(|_| STORAGE)?
        else {
            return Ok(None);
        };
        // Keep malformed requests on the ordinary rejected-result path.
        let request = Request::parse(tool, args).ok();
        let operations = operations(tx, user, account).await?;
        if matches!(request.as_ref(), Some(Request::List { text: true, .. }))
            && !operations.contains(&"file_read")
        {
            return Err(DENIED);
        }
        let signature = Sha256::digest(
            json!([
                "file-share:v1",
                agent,
                user,
                account,
                tool,
                args,
                binding.connection_id,
                binding.stamp,
                operations
            ])
            .to_string(),
        )
        .into();
        Ok(Some(Self {
            agent,
            connection: binding.connection_id,
            client,
            scheme: scheme.into(),
            path: path.into(),
            request,
            operations,
            signature,
        }))
    }

    pub(crate) async fn execute(&self) -> Result<Value, InferenceError> {
        let uri = format!("{}://{}", self.scheme, self.path);
        let Some(request) = &self.request else {
            return Err(INVALID);
        };
        match request {
            Request::List {
                limit,
                cursor,
                query,
                text,
                recursive,
            } => super::browser::connected_page(
                &self.client,
                self.agent,
                self.connection,
                &uri,
                *limit,
                (!cursor.is_empty()).then_some(cursor.as_str()),
                query.as_deref(),
                *text,
                *recursive,
                |item| project(item, &self.operations),
            )
            .await
            .map_err(|_| DENIED),
            Request::Info => {
                let item = self
                    .client
                    .info(&self.scheme, &self.path)
                    .await
                    .map_err(|_| DENIED)?;
                Ok(project(item, &self.operations))
            }
            Request::Read(offset, count) => {
                let (mime, etag, bytes) = self
                    .client
                    .read_bytes(&self.path)
                    .await
                    .map_err(|_| DENIED)?;
                let text = archive_read::is_text(&mime);
                let mut page = archive_read::page(&uri, &mime, &bytes, text, *offset, *count)?;
                page["etag"] = json!(etag);
                Ok(page)
            }
        }
    }
}

#[cfg(test)]
#[path = "tests/tools/mod.rs"]
mod tests;
