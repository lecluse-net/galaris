//! Native Chat directory discovery. A Messenger identity is not a contact
//! permission, room invitation or delivery grant.
use super::Tx;
use crate::app::harness::contracts::InferenceError;
use caseless::Caseless;
use serde_json::Value;
use uuid::Uuid;
const STORAGE: InferenceError = InferenceError::Storage;
const INVALID: InferenceError =
    InferenceError::InvalidRequest("Use a text query or an exact internal address.");

#[derive(sqlx::FromRow)]
struct Person {
    source: i32,
    agent: bool,
    external: String,
    name: String,
    identity: Option<Uuid>,
}

pub(crate) async fn search(
    tx: &mut Tx<'_>,
    agent: i32,
    service: i32,
    query: Option<&Value>,
    record_access: bool,
    french: bool,
) -> Result<Value, InferenceError> {
    let query = match query {
        None => "",
        Some(Value::String(query)) if !query.contains('\0') => query,
        _ => return Err(INVALID),
    };
    let entries = identities(tx, agent, service, query, record_access, Some(500)).await?;
    let text = if entries.is_empty() {
        if french {
            "Aucun utilisateur trouvé."
        } else {
            "No users found."
        }
        .to_owned()
    } else {
        entries.into_iter().map(|person| {
            let suffix = if let Some(agent) = person.agent_id {format!("agent; agent_id: {agent}")} else {"human".to_owned()};
            format!("{} (id: {}; external_id: {}; service_code: chat; channel: internal; type: {suffix})",person.display_name,person.id,person.external_id)
        }).collect::<Vec<_>>().join("\n")
    };
    Ok(Value::String(text))
}

#[derive(sqlx::FromRow)]
pub(in crate::app::messenger) struct Identity {
    pub id: Uuid,
    pub display_name: String,
    pub external_id: String,
    pub agent_id: Option<i32>,
}

// The MCP tool bounds its output. The administrative directory returns all matches.
pub(in crate::app::messenger) async fn identities(
    tx: &mut Tx<'_>,
    agent: i32,
    service: i32,
    query: &str,
    record_access: bool,
    limit: Option<i64>,
) -> Result<Vec<Identity>, InferenceError> {
    let value = query
        .trim()
        .chars()
        .take(500)
        .collect::<String>()
        .to_lowercase();
    let exact = value.split_once(':').is_some_and(|(key, id)| {
        matches!(key, "user" | "agent") && !id.is_empty() && id.bytes().all(|n| n.is_ascii_digit())
    });
    let terms = value
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let people=sqlx::query_as::<_,Person>("WITH humans AS (
        SELECT u.id AS source,false AS agent,'user:'||u.id AS external,
            coalesce(nullif(u.display_name,''),u.email) AS name
        FROM public.users u WHERE u.is_active AND ($2::text IS NULL OR 'user:'||u.id=$2)
          AND NOT EXISTS(SELECT FROM unnest($3::text[]) t(term)
            WHERE strpos(lower(concat_ws(' ',u.display_name,u.email,'user:'||u.id)),t.term)=0)
        ORDER BY u.id LIMIT $5 FOR SHARE OF u
      ), colleagues AS (
        SELECT a.id AS source,true AS agent,'agent:'||a.id AS external,
            coalesce(nullif(btrim(concat_ws(' ',a.first_name,a.last_name)),''),a.code) AS name
        FROM public.agents a WHERE a.deleted_at IS NULL AND a.id<>$1 AND ($2::text IS NULL OR 'agent:'||a.id=$2)
          AND NOT EXISTS(SELECT FROM unnest($3::text[]) t(term)
            WHERE strpos(lower(concat_ws(' ',a.first_name,a.last_name,a.code,a.job_title,'agent:'||a.id)),t.term)=0)
        ORDER BY a.id LIMIT $5 FOR SHARE OF a
      ), directory AS (SELECT * FROM humans UNION ALL SELECT * FROM colleagues)
      SELECT d.*,m.id AS identity FROM directory d LEFT JOIN public.messenger_users m
        ON m.service_id=$4 AND m.external_id=d.external
      WHERE m.id IS NULL OR (m.deleted_at IS NULL AND m.is_ai=d.agent
        AND m.galaris_user_id IS NOT DISTINCT FROM CASE WHEN NOT d.agent THEN d.source END
        AND m.agent_id IS NOT DISTINCT FROM CASE WHEN d.agent THEN d.source END)
      ORDER BY d.external LIMIT $5")
        .bind(agent).bind(exact.then_some(&value)).bind(terms).bind(service).bind(limit.map(|n| n+1))
        .fetch_all(&mut **tx).await.map_err(|_|STORAGE)?;
    if limit.is_some_and(|n| people.len() as i64 > n) {
        return Err(InferenceError::InvalidRequest(
            "Narrow the search to at most 500 results.",
        ));
    }
    let mut missing = Vec::new();
    let mut entries = Vec::new();
    for person in people {
        let id = match person.identity {
            Some(id) => id,
            None if record_access => {
                let id = Uuid::new_v4();
                missing.push(
                    serde_json::json!({"id":id,"name":person.name,"address":person.external,
                    "person":person.source,"is_ai":person.agent}),
                );
                id
            }
            None => return Err(InferenceError::Forbidden),
        };
        entries.push(Identity {
            id,
            display_name: person.name,
            external_id: person.external,
            agent_id: person.agent.then_some(person.source),
        });
    }
    if !missing.is_empty() {
        let inserted=sqlx::query("INSERT INTO public.messenger_users(id,service_id,external_id,display_name,agent_id,galaris_user_id,is_ai)
            SELECT id,$1,address,left(name,500),CASE WHEN is_ai THEN person END,CASE WHEN NOT is_ai THEN person END,is_ai
            FROM jsonb_to_recordset($2::jsonb) AS p(id uuid,name text,address text,person integer,is_ai boolean)
            ORDER BY address ON CONFLICT DO NOTHING")
            .bind(service).bind(serde_json::json!(missing)).execute(&mut **tx).await.map_err(|_|STORAGE)?;
        if inserted.rows_affected() != missing.len() as u64 {
            return Err(InferenceError::Forbidden);
        }
    }
    entries.sort_by_cached_key(|entry| {
        (
            entry
                .display_name
                .chars()
                .default_case_fold()
                .collect::<String>(),
            entry.id,
        )
    });
    Ok(entries)
}
