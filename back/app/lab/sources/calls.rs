use super::*;
use crate::app::{
    harness::contracts::InferenceError,
    lab::{datasets::case_edit, from_source::call::markers, mcp::source_import::trace},
    llm::store::trace_references,
};
use futures_util::TryStreamExt;
use regex::Regex;

#[cfg(test)]
mod tests;

// Two full MCP pages and the next-row probe fit even with file-backed
// calls. Neither a large offset nor unmatched prompts can grow this budget.
const SCAN: ScanBudget = ScanBudget { calls: 1024, bytes: 128 * 1024 * 1024 };
const EXHAUSTED: &str = "Lab source search exceeded the trace inspection limit";

struct ScanBudget {
    calls: usize,
    bytes: u64,
}

enum SearchError {
    Exhausted,
    Storage(sqlx::Error),
}

impl From<sqlx::Error> for SearchError {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

impl ScanBudget {
    fn reserve(&mut self, bytes: u64) -> Result<(), SearchError> {
        self.bytes = self.bytes.checked_sub(bytes).ok_or(SearchError::Exhausted)?;
        Ok(())
    }
}

#[derive(FromRow)]
struct Evidence {
    id: Uuid,
    work_id: Option<Uuid>,
    label: Option<String>,
    model: String,
    created_at: DateTime<Utc>,
    prompt: String,
    answer: Value,
    matches_model: bool,
    compact: bool,
}

pub(super) async fn read(
    db: &mut sqlx::PgConnection,
    mechanism: &str,
    owner: Option<i32>,
    pattern: &str,
    limit: i64,
) -> Result<Vec<Candidate>, ApiError> {
    select(db, mechanism, pattern, limit, Listing::Http(owner), SCAN)
        .await
        .map_err(|e| match e {
            SearchError::Exhausted => ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, EXHAUSTED),
            SearchError::Storage(error) => error.into(),
        })
}

/// MCP already holds the global inspection grant. Its labels preserve
/// whitespace and its offset counts matching calls in chronological order.
pub(in crate::app::lab) async fn sources(
    db: &mut sqlx::PgConnection,
    mechanism: &str,
    search: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<Vec<(Uuid, DateTime<Utc>, String)>, InferenceError> {
    let rows = select(db, mechanism, search.unwrap_or("%%"), limit, Listing::Mcp(offset), SCAN)
        .await
        .map_err(|e| match e {
            SearchError::Exhausted => InferenceError::InvalidRequest(EXHAUSTED),
            SearchError::Storage(_) => InferenceError::Storage,
        })?;
    Ok(rows.into_iter().map(|r| (r.source_id, r.created_at, r.input_preview)).collect())
}

enum Listing {
    Http(Option<i32>),
    Mcp(i64),
}

// Preserve ILIKE wildcards without sending the full private prompt to SQL.
fn prompt_filter(pattern: &str) -> Result<Option<Regex>, sqlx::Error> {
    if pattern == "%%" {
        return Ok(None);
    }
    let mut parts = pattern.chars();
    let mut expression = String::from(r"(?is)\A");
    while let Some(c) = parts.next() {
        match c {
            '%' => expression.push_str(".*"),
            '_' => expression.push('.'),
            _ => {
                let literal = if c == '\\' { parts.next().unwrap_or(c) } else { c };
                expression.push_str(&regex::escape(&literal.to_string()));
            }
        }
    }
    expression.push_str(r"\z");
    Regex::new(&expression).map(Some)
        .map_err(|_| sqlx::Error::Protocol("Invalid Lab search".into()))
}

async fn select(
    db: &mut sqlx::PgConnection,
    mechanism: &str,
    pattern: &str,
    limit: i64,
    listing: Listing,
    mut files: ScanBudget,
) -> Result<Vec<Candidate>, SearchError> {
    let (owner, mut skip, direction, next) = match listing {
        Listing::Http(owner) => (owner, 0, "DESC", "<"),
        Listing::Mcp(offset) => (None, offset, "ASC", ">"),
    };
    let http = matches!(listing, Listing::Http(_));
    let matcher = prompt_filter(pattern)?;
    // Only IDs and committed references are paged in memory. An authorized
    // candidate with a matching purpose still needs its actual system marker.
    let scope = format!(
        "SELECT c.id,c.created_at,c.system_prompt='' AS compact
         FROM public.llm_calls c
         LEFT JOIN public.work w ON w.id=c.work_id AND w.deleted_at IS NULL
         WHERE c.deleted_at IS NULL AND c.status IN ('completed','success')
           AND c.usage->>'trace_retention' IS DISTINCT FROM 'expired'
           AND ((c.system_prompt ILIKE ANY($1::text[])
                 AND ($3::text='%%' OR c.prompt ILIKE $3 OR
                     ($5 AND (c.requested_model ILIKE $3 OR c.effective_model ILIKE $3))))
                OR (c.system_prompt='' AND c.purpose=$4 AND EXISTS (
                    SELECT FROM llm_call_events r WHERE r.call_id=c.id AND r.sequence=1
                         AND r.payload->'request' ? 'run_file')))
           AND ($2::integer IS NULL OR EXISTS (
             SELECT FROM public.agents a WHERE a.deleted_at IS NULL AND a.user_id=$2
               AND (a.id=c.agent_id OR a.id=w.agent_id OR EXISTS (
                 SELECT FROM public.conversation_rounds cr
                 JOIN public.messenger_rooms r ON r.id=cr.room_id AND r.deleted_at IS NULL
                 JOIN public.connections conn ON conn.id=r.connection_id AND conn.active
                 WHERE cr.id=c.conversation_round_id AND conn.agent_id=a.id
               ) OR EXISTS (
                 SELECT FROM public.process_runs pr
                 WHERE pr.id=c.process_run_id AND pr.deleted_at IS NULL AND pr.launcher_agent_id=a.id
               ))
           ))
           AND ($6::timestamptz IS NULL OR (c.created_at,c.id) {next} ($6,$7::uuid))
         ORDER BY c.created_at {direction},c.id {direction} LIMIT 64"
    );
    let mut cursor: Option<(DateTime<Utc>, Uuid)> = None;
    let mut rows = Vec::new();
    let mut budget = (4 * limit).min(500);
    loop {
        let keys = sqlx::query_as::<_, (Uuid, DateTime<Utc>, bool)>(&scope)
            .bind(markers(mechanism))
            .bind(owner)
            .bind(pattern)
            .bind(trace::purpose(mechanism))
            .bind(http)
            .bind(cursor.map(|c| c.0))
            .bind(cursor.map(|c| c.1))
            .fetch_all(&mut *db)
            .await?;
        let Some(&(id, date, _)) = keys.last() else { break };
        cursor = Some((date, id));
        let compact: Vec<_> = keys.iter().filter(|k| k.2).map(|k| k.0).collect();
        let mut references = trace_references(db, &compact).await?;
        let ids: Vec<_> = keys.iter().map(|k| k.0).collect();
        let mut evidence = sqlx::query_as::<_, Evidence>(
            "SELECT c.id,c.work_id,w.label,c.created_at,c.system_prompt='' AS compact,
                CASE WHEN $2 THEN c.prompt ELSE left(c.prompt,300) END AS prompt,
                coalesce(nullif(c.effective_model,''),c.requested_model) AS model,
                coalesce(c.requested_model ILIKE $3 OR c.effective_model ILIKE $3,false) AS matches_model,
                CASE WHEN $2 AND c.system_prompt<>'' THEN
                    jsonb_build_object('response',c.response_text,'tools',c.tool_calls)
                    ELSE 'null'::jsonb END AS answer
             FROM unnest($1::uuid[]) WITH ORDINALITY AS k(id,position)
             JOIN public.llm_calls c ON c.id=k.id
             LEFT JOIN public.work w ON w.id=c.work_id AND w.deleted_at IS NULL
             WHERE c.deleted_at IS NULL AND c.usage->>'trace_retention' IS DISTINCT FROM 'expired'
             ORDER BY k.position",
        )
        .bind(&ids)
        .bind(http)
        .bind(pattern)
        .fetch(&mut *db);
        while let Some(mut call) = evidence.try_next().await? {
            if http && budget == 0 {
                return Ok(rows);
            }
            let reference = references.remove(&call.id);
            if call.compact {
                let Some(entry) = &reference else { continue };
                files.calls = files.calls.checked_sub(1).ok_or(SearchError::Exhausted)?;
                files.reserve(entry.prompt_bytes().await?)?;
                let (prompt, system) = entry.prompts().await?;
                if !trace::matches_system(&system, markers(mechanism))
                    || (!(http && call.matches_model)
                        && matcher.as_ref().is_some_and(|filter| !filter.is_match(&prompt)))
                {
                    continue;
                }
                call.prompt = prompt;
            }
            if skip > 0 {
                skip -= 1;
                continue;
            }
            if http {
                budget -= 1;
                if !matches!(mechanism, "planner" | "goal_tracking")
                    && trace::structured(&call.prompt).is_none()
                {
                    continue;
                }
                let output = if let Some(entry) = reference {
                    files.reserve(entry.result_bytes().await?)?;
                    let Some(mut result) = entry.result().await? else { continue };
                    if result["success"] != true {
                        continue;
                    }
                    match result["result"].as_str().map(str::trim) {
                        Some(text) if !text.is_empty() => trace::structured(text),
                        _ => Some(result["structured_output"].take()),
                    }
                } else {
                    trace::output(&call.answer)
                };
                let output = output.and_then(|raw| trace::case_output(mechanism, raw));
                if output.is_none_or(|value| case_edit::validate_output(mechanism, value).is_err()) {
                    continue;
                }
            }
            rows.push(Candidate {
                source_id: call.id,
                source_kind: "llm_call".into(),
                call_id: Some(call.id),
                work_id: call.work_id,
                label: call.label.unwrap_or_else(|| {
                    format!("{mechanism} · {}", call.created_at.format("%Y-%m-%d %H:%M"))
                }),
                model: call.model,
                created_at: call.created_at,
                input_preview: if http {
                    input_preview(&call.prompt)
                } else {
                    call.prompt.chars().take(300).collect()
                },
            });
            if rows.len() == limit as usize {
                return Ok(rows);
            }
        }
        if keys.len() < 64 {
            break;
        }
    }
    Ok(rows)
}
