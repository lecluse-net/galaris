//! Reconstruct provenance from direct and inherited classifications, including
//! explicit human choices. A topic privilege never bypasses subject visibility.
use crate::{
    app::document::{self, TopicResourceKind},
    core::{
        authorize,
        http::{ApiError, AppState, optional_timestamp},
        user::Actor,
    },
};
use axum::{
    Json,
    extract::{Query, State, rejection::QueryRejection},
    http::StatusCode,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, PgConnection};
use std::collections::VecDeque;
use uuid::Uuid;

const LIMIT: usize = 200;
type Subjects = Vec<(String, String)>;

#[derive(Deserialize, Serialize)]
pub(super) struct Subject {
    topic_id: Uuid,
    subject_kind: String,
    subject_id: Uuid,
}

#[derive(Default, Serialize)]
struct Decision {
    action: Option<String>,
    reason: Option<String>,
    confidence: Option<f64>,
}

#[derive(Serialize)]
pub(super) struct Audit {
    #[serde(flatten)]
    subject: Subject,
    origin: &'static str,
    #[serde(flatten)]
    decision: Decision,
    human_confirmed: bool,
    dream_receipt_id: Option<Uuid>,
    dream_mechanism_key: Option<String>,
    dream_subject_kind: Option<String>,
    dream_subject_id: Option<String>,
    #[serde(serialize_with = "optional_timestamp")]
    decided_at: Option<DateTime<Utc>>,
}

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Topic assignment not found")
}

pub(super) async fn audit(
    State(state): State<AppState>,
    actor: Actor,
    query: Result<Query<Subject>, QueryRejection>,
) -> Result<Json<Audit>, ApiError> {
    let Query(subject) = query
        .map_err(|_| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid topic assignment"))?;
    let denied = || ApiError::new(StatusCode::FORBIDDEN, "Missing subject privilege");
    let privileges: &[&str] = match subject.subject_kind.as_str() {
        "work" => &["WORK_ACCESS", "WORK_EDIT"],
        "message" => &["CHAT_ACCESS", "CONVERSATION_ACCESS", "CONVERSATION_CONTROL"],
        "conversation_round" => &["CONVERSATION_ACCESS", "CONVERSATION_CONTROL"],
        "voice_session" => &["VOICE_HISTORY_ACCESS", "VOICE_HISTORY_CONTROL"],
        "document" => &["DOCUMENT_ACCESS", "DOCUMENT_EDIT", "DOCUMENT_ADMIN"],
        "dataset" => &["DATASET_READ", "DATASET_EDIT", "DATASET_ADMIN"],
        _ => return Err(denied()),
    };
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    if !authorize::check_any_in(&mut *tx, &actor, privileges).await?
        && !authorize::check_any_in(&mut *tx, &actor, &["TOPIC_ACCESS", "TOPIC_EDIT"]).await?
    {
        return Err(denied());
    }
    let global = authorize::check_any_in(&mut *tx, &actor, &["AGENT_MANAGE_ALL"]).await?;
    let refs = subjects(&mut tx, &subject, actor.user.id, global).await?;
    let result = explain(&mut tx, subject, refs).await?;
    tx.commit().await?;
    Ok(Json(result))
}

async fn subjects(
    db: &mut PgConnection,
    subject: &Subject,
    user: i32,
    global: bool,
) -> Result<Subjects, ApiError> {
    let kind = subject.subject_kind.as_str();
    let id = subject.subject_id;
    if matches!(kind, "dataset" | "document") {
        let resource = if kind == "document" {
            TopicResourceKind::Document
        } else {
            TopicResourceKind::Dataset
        };
        if document::topic_assignment_manual(db, id, subject.topic_id, user, global, resource)
            .await?
            .ok_or_else(missing)?
        {
            return Ok(vec![]);
        }
        let refs=sqlx::query_as("SELECT subject_kind,subject_id FROM public.dream_receipts
            WHERE subject_kind=$1 AND mechanism_key='topic.classify_'||$1 AND starts_with(subject_id,$2)
                AND status='success' ORDER BY updated_at DESC,id LIMIT 100")
            .bind(kind).bind(format!("{id}:")).fetch_all(db).await?;
        return Ok(refs);
    }
    let allowed: bool = sqlx::query_scalar(include_str!("topic/owner.sql"))
        .bind(kind)
        .bind(id)
        .bind(user)
        .bind(global)
        .fetch_one(&mut *db)
        .await?;
    if !allowed {
        return Err(missing());
    }
    let mut refs = Subjects::new();
    let mut rounds = VecDeque::new();
    match kind {
        "work" => {
            let mut work = VecDeque::from([id]);
            while let Some(next) = work.pop_front() {
                if refs.len() >= LIMIT {
                    break;
                }
                if !append(&mut refs, "work", next) {
                    continue;
                }
                let parents:Option<(Option<Uuid>,Option<Uuid>)>=sqlx::query_as("SELECT parent_id,source_work_id FROM public.work WHERE id=$1 AND deleted_at IS NULL").bind(next).fetch_optional(&mut *db).await?;
                if let Some((parent, source)) = parents {
                    work.extend([parent, source].into_iter().flatten());
                }
                let links:Vec<Uuid>=sqlx::query_scalar("SELECT round_id FROM public.conversation_work_links WHERE work_id=$1 LIMIT 200").bind(next).fetch_all(&mut *db).await?;
                rounds.extend(links);
            }
        }
        "conversation_round" => rounds.push_back(id),
        _ => {
            append(&mut refs, kind, id);
            let sql = if kind == "message" {
                "SELECT round_id FROM public.conversation_round_messages WHERE message_id=$1 LIMIT 200"
            } else {
                "SELECT id FROM public.conversation_rounds WHERE voice_session_id=$1 LIMIT 200"
            };
            let ids: Vec<Uuid> = sqlx::query_scalar(sql).bind(id).fetch_all(&mut *db).await?;
            rounds.extend(ids);
        }
    }
    while let Some(round) = rounds.pop_front() {
        if refs.len() >= LIMIT {
            break;
        }
        if !append(&mut refs, "conversation_round", round) {
            continue;
        }
        let (source,messages):(Option<Uuid>,Vec<Uuid>)=sqlx::query_as("SELECT
            (SELECT source_round_id FROM public.conversation_rounds WHERE id=$1),
            ARRAY(SELECT message_id FROM public.conversation_round_messages WHERE round_id=$1 ORDER BY sequence LIMIT 200)")
            .bind(round).fetch_one(&mut *db).await?;
        rounds.extend(source);
        for message in messages {
            if refs.len() >= LIMIT {
                break;
            }
            append(&mut refs, "message", message);
        }
    }
    Ok(refs)
}

fn append(refs: &mut Subjects, kind: &str, id: Uuid) -> bool {
    let key = (kind.to_owned(), id.to_string());
    if refs.contains(&key) {
        return false;
    }
    refs.push(key);
    true
}

#[derive(FromRow)]
struct Evidence {
    receipt_id: Option<Uuid>,
    mechanism_key: Option<String>,
    subject_kind: Option<String>,
    subject_id: Option<String>,
    decided_at: Option<DateTime<Utc>>,
    action: Option<String>,
    payload: Option<Value>,
}

async fn explain(
    db: &mut PgConnection,
    subject: Subject,
    refs: Subjects,
) -> Result<Audit, sqlx::Error> {
    let mut result = Audit {
        subject,
        origin: "manual",
        decision: Decision::default(),
        human_confirmed: false,
        dream_receipt_id: None,
        dream_mechanism_key: None,
        dream_subject_kind: None,
        dream_subject_id: None,
        decided_at: None,
    };
    if refs.is_empty() {
        return Ok(result);
    }
    let (kinds, ids): (Vec<_>, Vec<_>) = refs.into_iter().unzip();
    let evidence: Option<Evidence> = sqlx::query_as(include_str!("topic/evidence.sql"))
        .bind(kinds)
        .bind(ids)
        .bind(result.subject.topic_id)
        .fetch_optional(db)
        .await?;
    if let Some(row) = evidence {
        result.origin = "dream";
        result.decision = decision(&row.payload.unwrap_or_default(), row.action.as_deref());
        result.human_confirmed = row.action.is_some();
        result.dream_receipt_id = row.receipt_id;
        result.dream_mechanism_key = row.mechanism_key;
        result.dream_subject_kind = row.subject_kind;
        result.dream_subject_id = row.subject_id;
        result.decided_at = row.decided_at;
    }
    Ok(result)
}

fn decision(payload: &Value, forced: Option<&str>) -> Decision {
    let diagnostics = &payload["diagnostics"];
    let classified = &diagnostics["classification"];
    let choice = &payload["decision"];
    let action = forced
        .or_else(|| diagnostics["resolution"].as_str().filter(|s| !s.is_empty()))
        .or_else(|| choice["action"].as_str())
        .filter(|s| matches!(*s, "reuse" | "create" | "continuity"));
    let (reason, score) = if action == Some("continuity") {
        let semantic = &diagnostics["semantic_continuity"];
        (
            semantic["reason"].as_str(),
            &semantic["same_topic_probability"],
        )
    } else {
        (
            choice["reason"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| classified["reason"].as_str()),
            if choice["confidence"].is_null() {
                &classified["confidence"]
            } else {
                &choice["confidence"]
            },
        )
    };
    Decision {
        action: action.map(str::to_owned),
        reason: reason
            .filter(|s| !s.is_empty())
            .map(|s| s.trim().chars().take(500).collect()),
        confidence: score
            .as_f64()
            .or_else(|| score.as_str()?.parse().ok())
            .filter(|v| (0.0..=1.0).contains(v)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn human_choice_takes_precedence_over_continuity_diagnostics() {
        let payload = json!({"diagnostics":{"resolution":"continuity",
            "semantic_continuity":{"reason":"same subject","same_topic_probability":"0.8"}},
            "decision":{"reason":" manual selection ","confidence":2.5}});
        let automatic = decision(&payload, None);
        assert_eq!(automatic.confidence, Some(0.8));
        assert_eq!(automatic.reason.as_deref(), Some("same subject"));
        let confirmed = decision(&payload, Some("reuse"));
        assert_eq!(confirmed.action.as_deref(), Some("reuse"));
        assert_eq!(confirmed.reason.as_deref(), Some("manual selection"));
        assert_eq!(confirmed.confidence, None);
    }
}
