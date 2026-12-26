//! Execution sources are available only under global delegation and all four
//! inspection grants. Authorization lives in LabRead::account, including replay.
use super::super::{datasets::mcp::Page, work::Summary};
use super::*;
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use sqlx::FromRow;
use uuid::Uuid;

const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid Lab source arguments");

#[derive(FromRow)]
struct Source {
    source_id: Uuid,
    source_kind: String,
    created_at: DateTime<Utc>,
    label: Option<String>,
}

pub(super) fn projection(key: &str) -> Result<&'static str, InferenceError> {
    match key{
        "dispatcher"|"work_analysis"|"work_executor"=>Ok("SELECT id,'work' AS kind,created_at,label FROM public.work WHERE deleted_at IS NULL"),
        "conversation_executor"=>Ok("SELECT id,'conversation_round' AS kind,created_at,effective_objective AS label FROM public.conversation_rounds WHERE voice_session_id IS NULL"),
        "voice_executor"=>Ok("SELECT id,'voice_turn' AS kind,created_at,effective_objective AS label FROM public.conversation_rounds WHERE voice_session_id IS NOT NULL"),
        "memory_extraction"=>Ok("SELECT id,'work' AS kind,created_at,label FROM public.work WHERE deleted_at IS NULL AND topic_id IS NOT NULL
             UNION ALL SELECT id,'conversation_round',created_at,effective_objective FROM public.conversation_rounds
             WHERE topic_id IS NOT NULL AND contact_memory_item_id IS NOT NULL"),
        "topic_classification"=>Ok("SELECT id,'messenger_message' AS kind,created_at,text AS label FROM public.messenger_messages WHERE deleted_at IS NULL AND length(trim(text))>0"),
        _=>Err(INVALID)
    }
}
pub(in crate::app::lab) fn markers(key: &str) -> &'static [&'static str] {
    match key {
        "planner" => &["%You are the Planner. You receive an objective%"],
        "outcome_reflection" => &[
            "%You produce cautious, reusable lessons from a bounded Work outcome evidence object%",
        ],
        "goal_tracking" => &[
            "%Judge the original Goal against the recorded evidence. Select STOP only when every original criterion is verified by observations%",
            "%You decide whether a long-running Goal needs another work cycle%",
            "%You are the post-work evaluator for a long-running Goal%",
            "%You maintain the durable Markdown tracking for a long-running Goal%",
            "%You maintain the durable HTML tracking for a long-running Goal%",
        ],
        _ => &[],
    }
}

pub(super) async fn read(
    tx: &mut Transaction<'_, Postgres>,
    op: LabRead,
    args: &Map<String, Value>,
) -> Result<Value, InferenceError> {
    use LabRead::*;
    let page = Page::parse(args.get("pagination").ok_or(INVALID)?)?;
    let search = match args.get("search") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) if !s.contains('\0') => {
            Some(format!("%{}%", s.chars().take(300).collect::<String>()))
        }
        _ => return Err(INVALID),
    };
    let mut items = Vec::new();
    let mut next = None;
    let mut bytes = 0;
    let mut push = |item: Value| -> Result<bool, InferenceError> {
        if items.len() == page.limit as usize {
            next = Some(page.offset + page.limit);
            return Ok(false);
        }
        bytes += item.to_string().len();
        if bytes > 1_000_000 {
            return Err(InferenceError::InvalidRequest("Use a smaller Lab page"));
        }
        items.push(item);
        Ok(true)
    };
    match op {
        WorkCandidates | WorkList => {
            if args.len() != 1 + usize::from(args.contains_key("search")) {
                return Err(INVALID);
            }
            let mut rows = sqlx::query_as::<_, Summary>(concat!(
                include_str!("../work.sql"),
                " AND EXISTS(SELECT FROM public.lab_work_items l WHERE l.work_id=w.id)=$2
                  AND ($3::text IS NULL OR w.label ILIKE $3 OR w.objective ILIKE $3)
                  ORDER BY w.created_at,w.id LIMIT $4 OFFSET $5"
            ))
            .bind(None::<i32>)
            .bind(op == WorkList)
            .bind(search)
            .bind(page.limit + 1)
            .bind(page.offset)
            .fetch(&mut **tx);
            while let Some(row) = rows.try_next().await.map_err(|_| InferenceError::Storage)? {
                let mut value = json!(row);
                value["work_uri"] = json!(format!(
                    "galaris://work/{}",
                    value["work_id"].as_str().ok_or(InferenceError::Storage)?
                ));
                if !push(value)? {
                    break;
                }
            }
        }
        TopicAgentList | TopicPersonList => {
            let query = if op == TopicPersonList {
                if args.len() != 2 {
                    return Err(INVALID);
                }
                let agent = args
                    .get("agent_id")
                    .and_then(Value::as_i64)
                    .and_then(|n| i32::try_from(n).ok())
                    .ok_or(INVALID)?;
                sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('connection_id',m.connection_id,'user_id',m.user_id,'platform',m.platform,'message_count',count(*))
                    FROM public.messenger_messages m JOIN public.connections c ON c.id=m.connection_id
                    WHERE m.deleted_at IS NULL AND c.agent_id=$3 AND m.direction='inbound' AND m.user_id IS NOT NULL AND length(trim(m.text))>0
                    GROUP BY m.connection_id,m.user_id,m.platform ORDER BY m.connection_id,m.user_id,m.platform LIMIT $1 OFFSET $2")
                    .bind(page.limit+1).bind(page.offset).bind(agent)
            } else {
                if args.len() != 1 {
                    return Err(INVALID);
                }
                sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('agent_id',a.id,'label',a.first_name||' '||a.last_name,'message_count',count(*))
                    FROM public.agents a JOIN public.connections c ON c.agent_id=a.id JOIN public.messenger_messages m ON m.connection_id=c.id
                    WHERE a.deleted_at IS NULL AND m.deleted_at IS NULL AND length(trim(m.text))>0 GROUP BY a.id ORDER BY a.id LIMIT $1 OFFSET $2")
                    .bind(page.limit+1).bind(page.offset)
            };
            for value in query
                .fetch_all(&mut **tx)
                .await
                .map_err(|_| InferenceError::Storage)?
            {
                if !push(value)? {
                    break;
                }
            }
        }
        SourceList => {
            if args.len() != 2 + usize::from(args.contains_key("search")) {
                return Err(INVALID);
            }
            let key = args
                .get("mechanism")
                .and_then(Value::as_str)
                .ok_or(INVALID)?;
            let rows = if markers(key).is_empty() {
                let sql=format!("SELECT id AS source_id,kind AS source_kind,created_at,left(label,300) AS label FROM ({}) s
                    WHERE ($1::text IS NULL OR label ILIKE $1) ORDER BY created_at,id LIMIT $2 OFFSET $3",projection(key)?);
                sqlx::query_as::<_, Source>(&sql)
                    .bind(search)
                    .bind(page.limit + 1)
                    .bind(page.offset)
                    .fetch_all(&mut **tx)
                    .await
                    .map_err(|_| InferenceError::Storage)?
            } else {
                crate::app::lab::sources::calls::sources(
                    tx, key, search.as_deref(), page.limit + 1, page.offset,
                )
                .await?
                .into_iter()
                .map(|(source_id, created_at, label)| Source {
                    source_id, created_at, source_kind: "llm_call".into(), label: Some(label),
                })
                .collect()
            };
            for row in rows {
                let time = if row.created_at.timestamp_subsec_micros() == 0 {
                    "%F %T%:z"
                } else {
                    "%F %T%.6f%:z"
                };
                if !push(
                    json!({"source_id":row.source_id,"source_kind":row.source_kind,"created_at":row.created_at.format(time).to_string(),"label":row.label}),
                )? {
                    break;
                }
            }
        }
        _ => return Err(INVALID),
    }
    Ok(json!({"items":items,"next_offset":next}))
}
