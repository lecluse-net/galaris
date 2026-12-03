//! A positive proof of a closed normal Conversation catalogue.
//!
//! Eligible native names are overapproximated deliberately. We may reject a
//! catalogue whose remaining names are unavailable for this turn, but may
//! never confuse unavailable discovery with a proof that no tool can execute.

use std::{collections::{BTreeMap, BTreeSet}, sync::OnceLock};
use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::function_policy::{Account, State, committed, committed_tools_disabled};
use crate::mcp_read::ReadTransport;

type Tx<'a> = Transaction<'a, Postgres>;
type Catalog = BTreeMap<String, Vec<String>>;
static ALLOWED: OnceLock<Catalog> = OnceLock::new();

fn builtins() -> &'static Catalog {
    ALLOWED.get_or_init(|| serde_json::from_str(include_str!("conversation_tool_catalog.json"))
        .expect("compiled Conversation tool catalogue"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Empty {
    Proven,
    Unsupported,
    Busy,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ReadTool {
    pub service_id: i32,
    pub connection_id: i32,
    pub public_name: String,
    // Old encrypted Chat checkpoints omit the field and mean HTTP only.
    #[serde(default, skip_serializing_if = "ReadTransport::is_streamable")]
    pub transport: ReadTransport,
}

pub enum Profile { Empty, OneRead(ReadTool), Unsupported, Busy }

pub async fn prove_empty(tx: &mut Tx<'_>, agent: i32) -> Result<Empty, Error> {
    Ok(match profile(tx, agent, false).await? {
        Profile::Empty => Empty::Proven,
        Profile::Busy => Empty::Busy,
        Profile::Unsupported | Profile::OneRead(_) => Empty::Unsupported,
    })
}

/// A pre-existing signed Streamable HTTP or SSE Service with one declared
/// external Conversation name and an already Enabled function. Remote tools/list
/// can confirm a read-only schema later, never enlarge this closed list.
pub async fn prove_text_profile(tx: &mut Tx<'_>, agent: i32) -> Result<Profile, Error> {
    profile(tx, agent, true).await
}

async fn profile(tx: &mut Tx<'_>, agent: i32, allow_read: bool) -> Result<Profile, Error> {
    let services: Vec<i32> = query_scalar(
        "SELECT DISTINCT service_id FROM public.connections WHERE agent_id=$1 AND active ORDER BY service_id",
    ).bind(agent).fetch_all(&mut **tx).await?;
    for service in &services {
        // The same domain key fences connection and Service policy edits.
        // Do not wait on a Service writer while holding the Chat room mutex.
        if !query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock_shared(147, $1)")
            .bind(service).fetch_one(&mut **tx).await?
        {
            return Ok(Profile::Busy);
        }
    }
    let rows = query(
        "SELECT c.id, c.service_id, s.code, s.conversation_tools,
                CASE WHEN c.singleton_key=0 AND s.can_disable
                  AND NULLIF(s.catalog->>'plugin_code','') IS NOT NULL
                  AND NULLIF(s.catalog->>'plugin_version','') IS NOT NULL
                  AND s.rest_config IS NULL AND s.file_share_config IS NULL
                  AND s.messenger_config IS NULL AND s.listener_config IS NULL
                  AND s.mail_config IS NULL AND s.calendar_config IS NULL THEN
                  CASE WHEN s.capabilities='[\"http.mcp\"]'::jsonb AND s.mcp_config->>'type'='http' THEN 'http'
                       WHEN s.capabilities='[\"sse.mcp\"]'::jsonb AND s.mcp_config->>'type'='sse' THEN 'sse' END
                END AS signed_read_transport
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.active ORDER BY c.service_id,c.id FOR SHARE OF c,s",
    ).bind(agent).fetch_all(&mut **tx).await?;
    let mut read_tool = None;
    for row in rows {
        let service: i32 = row.try_get("service_id")?;
        if services.binary_search(&service).is_err() { return Ok(Profile::Busy); }
        let account = Account { connection: row.try_get("id")?, service, agent };
        let code: &str = row.try_get("code")?;
        let declared: Value = row.try_get("conversation_tools")?;
        let Some(declared) = declared.as_object() else { return Ok(Profile::Unsupported); };
        let mut names: BTreeSet<String> = builtins().get(code).into_iter().flatten().cloned().collect();
        for (origin, entries) in declared {
            let Some(entries) = entries.as_array() else { return Ok(Profile::Unsupported); };
            if origin == "external" {
                if entries.is_empty() { continue; }
                if !allow_read || read_tool.is_some() || builtins().contains_key(code) {
                    return Ok(Profile::Unsupported);
                }
                let transport = match row.try_get::<Option<&str>, _>("signed_read_transport")? {
                    Some("http") => ReadTransport::Streamable,
                    Some("sse") => ReadTransport::Sse,
                    _ => return Ok(Profile::Unsupported),
                };
                let [raw] = entries.as_slice() else { return Ok(Profile::Unsupported) };
                let Some(raw) = raw.as_str().filter(|name| !name.is_empty()) else { return Ok(Profile::Unsupported) };
                let public_name = format!("{code}_{raw}");
                if public_name.len() > 64 || raw == "rest_request" || !public_name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                    || !committed(tx, Account { ..account }, raw, "tool", State::Ask).await?.is_some_and(|decision| decision.state == State::Enabled)
                {
                    return Ok(Profile::Unsupported);
                }
                read_tool = Some(ReadTool { connection_id: account.connection, service_id: service, public_name, transport });
            } else if origin == "native" {
                for entry in entries {
                    let Some(name) = entry.as_str().filter(|name| !name.is_empty()) else {
                        return Ok(Profile::Unsupported);
                    };
                    names.insert(name.into());
                }
            } else {
                return Ok(Profile::Unsupported);
            }
        }
        if !committed_tools_disabled(tx, &account, &names.into_iter().collect::<Vec<_>>()).await? {
            return Ok(Profile::Unsupported);
        }
    }
    Ok(read_tool.map_or(Profile::Empty, Profile::OneRead))
}
