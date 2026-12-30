//! HTTP imports use the manager's live scope. The MCP importer already
//! checks global delegation and shares the extraction of prompts and answers.
use super::*;
use crate::app::lab::{
    datasets::{cases::missing, commands::restore::fingerprint},
    mcp::{source_import::trace, sources},
};

// HTTP also accepts historical call IDs for mechanisms whose current
// capture dialogs use a Work or an execution instead of an inference.
pub(in crate::app::lab) fn markers(key: &str) -> &'static [&'static str] {
    match key {
        "dispatcher" => &["%dispatcher%"],
        "work_analysis" => &[r"%work\_analysis%"],
        "work_executor" => &["%galaris.system-prompt/v1:work%"],
        "conversation_executor" => &["%galaris.system-prompt/v1:conversation%"],
        "voice_executor" => &["%galaris.system-prompt/v1:voice%"],
        _ => sources::markers(key),
    }
}

#[derive(sqlx::FromRow)]
struct Call {
    work: Option<Uuid>,
    revision: Option<i32>,
    label: Option<String>,
    journal: Value,
    binding: Option<Value>,
    plan: Option<Value>,
}

pub(super) async fn load(
    tx: &mut Tx,
    mechanism: &str,
    headers: &HeaderMap,
    source: Uuid,
    owner: Option<i32>,
) -> Result<Capture, ApiError> {
    read(tx, mechanism, headers, source, owner, None).await
}

pub(in crate::app::lab) async fn load_for_work(
    tx: &mut Tx,
    mechanism: &str,
    headers: &HeaderMap,
    source: Uuid,
    owner: Option<i32>,
    work: Uuid,
) -> Result<Capture, ApiError> {
    read(tx, mechanism, headers, source, owner, Some(work)).await
}

async fn read(
    tx: &mut Tx,
    mechanism: &str,
    headers: &HeaderMap,
    source: Uuid,
    owner: Option<i32>,
    work: Option<Uuid>,
) -> Result<Capture, ApiError> {
    // Limit materialization to the evidence used by Lab. A stored prompt
    // remains importable under another valid grant when its Work is retired.
    let mut row = sqlx::query_as::<_, Call>(
        "SELECT c.work_id AS work, w.revision, w.label,
            jsonb_build_object(
                'objective',w.objective,'system',c.system_prompt,'prompt',c.prompt,
                'response',c.response_text,'tools',c.tool_calls,
                'reference',coalesce(model.fields,'{}') || jsonb_build_object(
                    'llm_call_id',c.id,'requested_model',c.requested_model,
                    'effective_model',c.effective_model,'provider',c.provider_name)
            ) AS journal, model.binding, CASE WHEN $4::uuid IS NOT NULL THEN w.plan END AS plan
         FROM public.llm_calls c
         LEFT JOIN LATERAL (
            SELECT id,revision,label,objective,agent_id,plan FROM public.work
            WHERE id=c.work_id AND deleted_at IS NULL FOR SHARE
         ) w ON true
         LEFT JOIN LATERAL (
            SELECT jsonb_build_object('id',m.id,'code',m.code,'label',m.label,'model',m.llm_name) AS fields,
                   jsonb_build_object('model',m.llm_name,'provider',p.id,'endpoint',p.base_url,
                         'configuration',p.configuration,'capabilities',m.service_capabilities) AS binding
            FROM public.llms m JOIN public.llm_providers p ON p.id=m.llm_provider_id
            WHERE m.id=c.llm_id AND m.deleted_at IS NULL AND p.deleted_at IS NULL FOR SHARE OF m,p
         ) model ON true
         WHERE c.id=$1 AND c.deleted_at IS NULL AND c.status IN ('completed','success')
           AND (c.system_prompt ILIKE ANY($2::text[]) OR (c.system_prompt='' AND c.purpose=$5))
           AND ($4 IS NULL OR w.id=$4)
           AND ($3::integer IS NULL OR EXISTS (
             SELECT FROM public.agents a WHERE a.deleted_at IS NULL AND a.user_id=$3
               AND (a.id=c.agent_id OR a.id=w.agent_id OR EXISTS (
                 SELECT FROM public.conversation_rounds cr
                 JOIN public.messenger_rooms r ON r.id=cr.room_id AND r.deleted_at IS NULL
                 JOIN public.connections conn ON conn.id=r.connection_id AND conn.active
                 WHERE cr.id=c.conversation_round_id AND conn.agent_id=a.id FOR SHARE OF cr,r,conn
               ) OR EXISTS (
                 SELECT FROM public.process_runs pr
                 WHERE pr.id=c.process_run_id AND pr.deleted_at IS NULL AND pr.launcher_agent_id=a.id
                 FOR SHARE OF pr
               ))
             FOR SHARE OF a
           ))
         FOR SHARE OF c",
    )
    .bind(source)
    .bind(markers(mechanism))
    .bind(owner)
    .bind(work)
    .bind(trace::purpose(mechanism))
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| missing(headers))?;
    if !trace::restore_call(tx, source, markers(mechanism), &mut row.journal).await? {
        return Err(missing(headers));
    }
    if let Some(binding) = row.binding {
        row.journal["reference"]["binding"] = json!(fingerprint(&binding));
    }
    // Historical planner runs sometimes persisted only the final Work plan.
    // This fallback belongs to the Work import, never to a direct call import.
    let fallback = work.is_some()
        && mechanism == "planner"
        && row.journal["response"]
            .as_str()
            .unwrap_or("")
            .trim()
            .is_empty()
        && row.journal["tools"].as_array().is_none_or(Vec::is_empty)
        && row.journal["prompt"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty());
    if fallback {
        let plan = row
            .plan
            .filter(|v| v.as_object().is_some_and(|o| !o.is_empty()))
            .ok_or_else(invalid)?;
        row.journal["response"] = json!(plan.to_string());
    }
    let mut capture = if mechanism.ends_with("_executor")
        || matches!(mechanism, "dispatcher" | "work_analysis")
    {
        let input = row.journal["prompt"]
            .as_str()
            .and_then(trace::structured)
            .ok_or_else(invalid)?;
        let prompts = if mechanism == "work_analysis" {
            json!({"system_prompt":row.journal["system"]})
        } else {
            json!({})
        };
        json!({"fidelity":"captured","input_data":input,
            "output":trace::output(&row.journal).ok_or_else(invalid)?,
            "llm":row.journal["reference"],"prompts":prompts})
    } else {
        trace::capture_data(mechanism, &row.journal).map_err(|_| invalid())?
    };
    if fallback {
        capture
            .as_object_mut()
            .ok_or_else(invalid)?
            .remove("prompts");
    }
    capture["captured_at"] = json!(chrono::Utc::now());
    Ok(Capture {
        name: row.label.unwrap_or_else(|| format!("{mechanism} {source}")),
        work: row.work,
        revision: row.revision,
        reference: row.journal["reference"].take(),
        capture,
    })
}

#[cfg(test)]
#[path = "../tests/from_source/call/mod.rs"]
mod tests;
