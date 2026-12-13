//! Reopen a persisted MCP App against its original account and live read tool.
use super::{Account, AccountRow, Encryption, Inventory, Kind, Tx, capabilities, http, protocol};
use crate::core::http::ApiError;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::time::Duration;
use tokio::time::timeout;

const MIME: &str = "text/html;profile=mcp-app";

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Binding {
    tool: String,
    uri: String,
    read_html: bool,
}

fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "MCP App unavailable")
}

fn failed() -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, "Invalid MCP App response")
}

/// The persisted connection is unambiguous even if other accounts were added
/// after presentation. Do not select a replacement by service or tool name.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn account(
    tx: &mut Tx<'_>,
    key: &Encryption,
    agent: i32,
    connection: i32,
    service: i32,
    tool: &str,
    uri: &str,
    read_html: bool,
) -> Result<Account, ApiError> {
    if !uri.starts_with("ui://")
        || !(6..=1000).contains(&uri.chars().count())
        || !(1..=255).contains(&tool.chars().count())
        || tool.contains('\0')
        || uri.contains('\0')
    {
        return Err(denied());
    }
    capabilities::lock_service_policy_read(tx, service).await?;
    let rows = sqlx::query_as::<_, AccountRow>(
        "SELECT a.user_id,a.authorization_version,s.code,s.id,c.id,s.mcp_config,s.calendar_config
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON c.agent_id=a.id
         WHERE c.agent_id=$1 AND c.id=$2 AND s.id=$3 AND c.active AND s.can_disable
           AND s.mcp_config->>'type'='http'
           AND jsonb_typeof(s.conversation_tools->'external')='array'
           AND (s.conversation_tools->'external') ? $4
         FOR SHARE OF s,c,a",
    )
    .bind(agent)
    .bind(connection)
    .bind(service)
    .bind(tool)
    .fetch_all(&mut **tx)
    .await?;
    let mut account = super::load_accounts(tx, agent, key, Kind::Tool, rows)
        .await?
        .pop()
        .ok_or_else(denied)?;
    if !matches!(account.policy(tool, None), Some((_, false))) {
        return Err(denied());
    }
    if read_html {
        let resource = capabilities::Capability {
            name: uri,
            kind: Kind::Resource,
            default: capabilities::State::Enabled,
            native: false,
        };
        let policy = capabilities::resolve(tx, connection, service, resource)
            .await
            .map_err(|error| match error {
                capabilities::Error::Storage(error) => ApiError::from(error),
                _ => denied(),
            })?;
        if policy.effective_state != capabilities::State::Enabled {
            return Err(denied());
        }
    }
    account.presentation = Some(Binding {
        tool: tool.into(),
        uri: uri.into(),
        read_html,
    });
    Ok(account)
}

pub(crate) struct View {
    account: Account,
    session: http::Session,
    arguments: Option<Value>,
}

fn validate(
    tools: &[Value],
    tool: &str,
    uri: &str,
    arguments: Option<&Value>,
) -> Result<(), ApiError> {
    let mut matching = tools.iter().filter(|item| item["name"] == tool);
    let definition = matching.next().ok_or_else(denied)?;
    let ui = &definition["_meta"]["ui"];
    let visibility = &ui["visibility"];
    if matching.next().is_some()
        || definition["annotations"]["readOnlyHint"] != true
        || ui["resourceUri"] != uri
        || !(visibility.is_null()
            || visibility
                .as_array()
                .is_some_and(|targets| targets.iter().any(|target| target == "app")))
    {
        return Err(denied());
    }
    if let Some(args) = arguments {
        let schema = &definition["inputSchema"];
        if !schema.is_object()
            || schema.to_string().len() > 32768
            || !http::safe_schema(schema)
            || !protocol::arguments(Kind::Tool, definition, args)
        {
            return Err(failed());
        }
    }
    Ok(())
}

pub(crate) async fn prepare(
    pool: &PgPool,
    account: Account,
    tool: &str,
    uri: &str,
    arguments: Option<&Value>,
) -> Result<View, ApiError> {
    let binding = account.presentation.as_ref().ok_or_else(denied)?;
    if !account.current()
        || binding.tool != tool
        || binding.uri != uri
        || binding.read_html != arguments.is_none()
    {
        return Err(denied());
    }
    let target = Inventory {
        protected: Vec::new(),
        legacy_sse: false,
        grant: account.grant.clone(),
        url: account.url.clone(),
        headers: account.headers.clone(),
    };
    let capabilities = json!({"extensions":{"io.modelcontextprotocol/ui":{"mimeTypes":[MIME]}}});
    let (mut session, _) = timeout(
        Duration::from_secs(5),
        http::Session::connect_with(pool, &target, "tools", capabilities),
    )
    .await
    .ok()
    .flatten()
    .ok_or_else(failed)?;
    let tools = timeout(Duration::from_secs(10), session.pages("tools", false))
        .await
        .ok()
        .flatten()
        .ok_or_else(failed)?;
    validate(&tools, tool, uri, arguments)?;
    Ok(View {
        account,
        session,
        arguments: arguments.cloned(),
    })
}

impl View {
    /// Consume the session once, only after the caller has reloaded all grants.
    pub(crate) async fn request(mut self, current: &Account) -> Result<Value, ApiError> {
        if current != &self.account || !current.current() {
            return Err(denied());
        }
        let binding = current.presentation.as_ref().ok_or_else(denied)?;
        let (method, params) = match self.arguments {
            Some(args) => ("tools/call", json!({"name":binding.tool,"arguments":args})),
            None => ("resources/read", json!({"uri":binding.uri})),
        };
        let response = timeout(
            Duration::from_secs(10),
            self.session.exchange(method, Some(10), params),
        )
        .await
        .ok()
        .flatten()
        .ok_or_else(failed)?;
        if binding.read_html {
            document(&response, &binding.uri).ok_or_else(failed)
        } else {
            if response.get("isError").is_some_and(|error| error != false) {
                return Err(failed());
            }
            response["structuredContent"]
                .get("table")
                .filter(|table| table.is_object())
                .cloned()
                .ok_or_else(failed)
        }
    }
}

fn document(response: &Value, uri: &str) -> Option<Value> {
    let [item] = response["contents"].as_array()?.as_slice() else {
        return None;
    };
    let text = item["text"].as_str()?;
    (item["uri"] == uri
        && item["mimeType"] == MIME
        && item.get("blob").is_none()
        && (1..=256_000).contains(&text.len()))
    .then(|| json!({"html":text}))
}

#[cfg(test)]
mod tests {
    use super::*;
    const URI: &str = "ui://garden/calendar";

    #[test]
    fn chat_mcp_app_requires_one_visible_read_tool_with_a_matching_live_contract() {
        let tool = json!({
            "name":"calendar",
            "annotations":{"readOnlyHint":true},
            "_meta":{"ui":{"resourceUri":URI}},
            "inputSchema":{"type":"object","properties":{"month":{"type":"integer"}}}
        });
        let args = json!({"month":5});
        let check = |tools: &[Value]| validate(tools, "calendar", URI, Some(&args)).is_ok();
        assert!(check(std::slice::from_ref(&tool)));
        assert!(!check(&[tool.clone(), tool.clone()]));
        assert!(
            validate(
                std::slice::from_ref(&tool),
                "calendar",
                URI,
                Some(&json!({"month":"May"}))
            )
            .is_err()
        );
        for (path, replacement) in [
            ("/annotations/readOnlyHint", json!(false)),
            ("/_meta/ui/resourceUri", json!("ui://garden/catalog")),
            (
                "/_meta/ui",
                json!({"resourceUri":URI,"visibility":["model"]}),
            ),
            ("/inputSchema", json!({"$ref":"urn:unsupported"})),
        ] {
            let mut changed = tool.clone();
            *changed.pointer_mut(path).unwrap() = replacement;
            assert!(!check(&[changed]));
        }
    }

    #[test]
    fn chat_mcp_app_limits_a_single_exact_html_document_in_utf8_bytes() {
        let item = json!({"uri":URI,"mimeType":MIME,"text":"é".repeat(128_000)});
        assert!(document(&json!({"contents":[item]}), URI).is_some());
        assert!(document(&json!({"contents":[item,item]}), URI).is_none());
        assert!(document(&json!({"contents":[item]}), "ui://garden/other").is_none());
        let mut too_big = item;
        too_big["text"] = json!("é".repeat(128_001));
        assert!(document(&json!({"contents":[too_big]}), URI).is_none());
    }
}
