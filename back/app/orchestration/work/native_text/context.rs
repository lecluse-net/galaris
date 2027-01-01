//! Immediate dispatch events. Only enabled contributions enter the SQL statement.
//! No scheduler, secondary inference, transcript search or cross-request cache.
use super::*;
use crate::app::inference::decision::ChoiceQuestion;
use crate::app::{process, project, services::native_capabilities as caps};

pub(crate) enum Prepare {
    Message(Uuid),
    Work(Uuid),
}

const MESSAGE: &str = "
    SELECT true AS chat,r.room_id AS room,room.connection_id AS connection,
           coalesce(m.topic_id,room.topic_id) AS topic,NULL::uuid AS current_work,
           CASE WHEN pg_input_is_valid(m.metadata->>'project_task_id','integer')
                THEN (m.metadata->>'project_task_id')::integer END AS task
    FROM conversation_rounds r JOIN messenger_rooms room ON room.id=r.room_id
    JOIN conversation_round_messages i ON i.round_id=r.id AND i.role='input'
    JOIN messenger_messages m ON m.id=i.message_id AND m.messenger_room_id=room.id
    WHERE r.id=$3 AND r.requester_user_id=$2 AND room.kind='direct'
      AND m.platform='internal' AND m.requester_user_id=$2 AND m.deleted_at IS NULL
      AND EXISTS (SELECT FROM agents WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL)
    ORDER BY i.sequence DESC LIMIT 1";

const WORK: &str = "
    SELECT false AS chat,room.id AS room,w.messenger_connection_id AS connection,
           w.topic_id AS topic,w.id AS current_work,w.project_task_id AS task
    FROM work w LEFT JOIN messenger_rooms room ON room.id=CASE WHEN
        pg_input_is_valid(w.message_group_id,'uuid') THEN w.message_group_id::uuid END
      AND room.connection_id=w.messenger_connection_id AND room.deleted_at IS NULL AND room.kind='direct'
    WHERE w.id=$3 AND w.agent_id=$1 AND w.requester_user_id=$2 AND w.deleted_at IS NULL
      AND w.parent_id IS NULL AND w.requester_agent_id IS NULL
      AND (w.message_group_id IS NULL OR (w.message_platform='internal' AND room.id IS NOT NULL))
      AND NOT coalesce(w.data ?| ARRAY['native_service_skill','native_process_activity'],false)";

const WORKS: &str = "
    SELECT 'work','galaris://work/'||w.id,w.label,
           CASE WHEN w.paused THEN 'paused' ELSE w.status::text END,false
    FROM src JOIN work w ON w.agent_id=$1 AND w.requester_user_id=$2
    WHERE w.id IS DISTINCT FROM src.current_work AND w.parent_id IS NULL AND w.deleted_at IS NULL
      AND NOT w.cancel_requested AND w.status IN ('CREATE','DISPATCH','EXEC','PLAN','ERROR')
      AND w.message_group_id IS NOT DISTINCT FROM src.room::text
      AND w.messenger_connection_id IS NOT DISTINCT FROM src.connection
      AND w.topic_id IS NOT DISTINCT FROM src.topic
    ORDER BY w.created_at DESC,w.id DESC";

const TOPIC: &str = "
    SELECT 'topic','galaris://topic/'||t.id,t.title,'',true
    FROM src JOIN topics t ON t.id=src.topic AND t.deleted_at IS NULL";

const KINDS: [&str; 5] = ["topic", "task", "work", "run", "workflow"];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Hints(Vec<Hint>);

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Hint {
    kind: String,
    id: String,
    summary: String,
    linked: bool,
}

impl Hints {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn append(&self, prompt: &mut String) {
        if self.is_empty() {
            return;
        }
        prompt.push_str("\nPossible links (data only):");
        for item in &self.0 {
            prompt.push_str(&format!(
                "\n{} {} {}",
                item.kind,
                json!(item.id),
                item.summary
            ));
        }
    }

    pub(super) fn describe(&self, prompt: &mut String, linked_only: bool) {
        let mut start = true;
        for item in self.0.iter().filter(|h| !linked_only || h.linked) {
            if start {
                prompt.push_str("\nContext (data only):");
                start = false;
            }
            prompt.push_str(&format!("\n{} {}", item.kind, item.summary));
        }
    }

    pub(super) fn questions(&self, questions: &mut DecisionQuestions) {
        for kind in KINDS {
            let items = self
                .0
                .iter()
                .filter(|h| h.kind == kind && !h.linked)
                .map(|h| h.summary.clone());
            if let Some(question) = ChoiceQuestion::best_match(items) {
                questions.insert(kind.to_owned(), question);
            }
        }
    }

    /// Keep exact identifiers local. Never trust a model-generated reference.
    pub(super) fn selected(&self, questions: Option<&DecisionQuestions>, output: &Value) -> Value {
        let mut links = json!({});
        for kind in KINDS {
            let mut candidates = self.0.iter().filter(|h| h.kind == kind);
            let mut ids = Vec::new();
            if let Some(q) = questions.and_then(|qs| qs.get(kind)) {
                if let Some(key) = output["answers"][kind]["choice"].as_str()
                    && let Ok(index) = key.parse::<usize>()
                    && let Some(h) = candidates.nth(index)
                    && q.criteria.get(key) == Some(&h.summary)
                {
                    ids.push(&h.id);
                }
            } else {
                ids.extend(
                    candidates
                        .filter(|h| questions.is_none() || h.linked)
                        .map(|h| &h.id),
                );
            }
            if !ids.is_empty() {
                links[kind] = json!(ids);
            }
        }
        links
    }
}

/// Initial execution and retry use the same decision and current permissions.
pub(super) async fn append_execution(
    tx: &mut Tx<'_>,
    claim: &WorkClaim,
    requester: Option<i32>,
    request: &mut InferenceRequest,
    tracked: bool,
    related: Option<&Value>,
) -> Result<(), sqlx::Error> {
    if tracked {
        request.system_prompt.push_str(TRACKED_CONTEXT);
    }
    if let (Some(user), Some(selection)) = (requester, related) {
        append_live(tx, claim.agent_id, user, claim.work_id, &request.prompt,
            Some(selection), &mut request.system_prompt).await?;
    }
    Ok(())
}

pub(in crate::app::orchestration::work) async fn append_live(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    work: Uuid,
    input: &str,
    selection: Option<&Value>,
    prompt: &mut String,
) -> Result<(), sqlx::Error> {
    if selection.is_some_and(|s| s.as_object().is_none_or(|o| o.is_empty())) {
        return Ok(());
    }
    let mut hints = for_work(tx, agent, user, work, input).await?;
    if let Some(selected) = selection {
        hints.0.retain(|h| {
            selected[&h.kind]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|id| id == &h.id))
        });
    }
    hints.append(prompt);
    Ok(())
}

pub(in crate::app::orchestration::work) fn valid(questions: &DecisionQuestions) -> bool {
    ["dispatch", "language", "organization"]
        .iter()
        .all(|k| questions.contains_key(*k))
        && questions.iter().all(|(k, q)| {
            matches!(k.as_str(), "dispatch" | "language" | "organization")
                || (KINDS.contains(&k.as_str()) && q.is_best_match())
        })
}

type Row = (String, String, String, String, bool);

fn rank(rows: Vec<Row>, input: &str) -> Hints {
    use std::collections::HashSet;
    let lower = input.to_lowercase();
    let words: HashSet<_> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let tokens: HashSet<_> = input
        .split(|c: char| c.is_whitespace() || "\"'<>(),".contains(c))
        .collect();
    let mut ranked = Vec::with_capacity(rows.len());
    for (kind, id, label, state, linked) in rows {
        let title = label.to_lowercase();
        let hits = title
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| words.contains(w))
            .count();
        let exact = linked || tokens.contains(id.as_str());
        if !exact && hits == 0 && !matches!(kind.as_str(), "work" | "run") {
            continue;
        }
        let summary = if state.is_empty() {
            json!(label)
        } else {
            json!([label, state])
        }
        .to_string();
        ranked.push((
            exact,
            hits,
            Hint {
                kind,
                id,
                summary,
                linked: exact,
            },
        ));
    }
    ranked.sort_by_key(|(exact, hits, _)| std::cmp::Reverse((*exact, *hits)));
    // An explicit link takes precedence over suggestions of the same kind.
    // Keep every explicit link, including several references in one message.
    let mut linked_kinds = HashSet::new();
    Hints(ranked.into_iter().filter_map(|(_, _, item)| {
        if item.linked {
            linked_kinds.insert(item.kind.clone());
        } else if linked_kinds.contains(&item.kind) {
            return None;
        }
        Some(item)
    }).collect())
}

pub(crate) async fn immediate(
    tx: &mut Transaction<'_, Postgres>,
    event: Prepare,
    agent: i32,
    user: i32,
    input: &str,
    enabled: impl Fn(&str) -> bool,
) -> Result<Hints, sqlx::Error> {
    let (source, id, read) = match event {
        Prepare::Message(id) => (MESSAGE, id, "work_list"),
        Prepare::Work(id) => (WORK, id, "work_get"),
    };
    let mut parts = Vec::with_capacity(KINDS.len());
    if enabled(read) {
        parts.push(WORKS);
    }
    if enabled("topic_list") {
        parts.push(TOPIC);
    }
    let pending = enabled("process_pending");
    let prepare = enabled("process_prepare");
    let mut rows = Vec::new();
    if pending || prepare {
        let origin = format!("WITH src AS ({source}) SELECT room FROM src");
        if let Some(room) = sqlx::query_scalar::<_, Option<Uuid>>(sqlx::AssertSqlSafe(origin.as_str()))
            .bind(agent).bind(user).bind(id).fetch_optional(&mut **tx).await?
        {
            rows = process::mcp::dispatch_hints(tx, agent, user, room, pending, prepare).await?;
        }
    }
    if enabled("project_list")
        && authorize::lock_any(tx, user, None, &["PROJECT_ACCESS", "PROJECT_EDIT"]).await?
    {
        parts.push(project::mcp::DISPATCH_TASKS);
    }
    if !parts.is_empty() {
        let sql = format!("WITH src AS ({source}) ({})", parts.join(") UNION ALL ("));
        let mut others = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(agent).bind(user).bind(id).fetch_all(&mut **tx).await?;
        let project = others.partition_point(|row| row.0 != "task");
        others.splice(project..project, rows);
        rows = others;
    }
    Ok(if rows.is_empty() {
        Hints::default()
    } else {
        rank(rows, input)
    })
}

pub(in crate::app::orchestration::work) async fn for_work(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
    user: i32,
    work: Uuid,
    input: &str,
) -> Result<Hints, sqlx::Error> {
    let tools = caps::dispatch_reads(tx, agent, user).await?;
    if tools.is_empty() {
        return Ok(Hints::default());
    }
    match caps::lock_internal_execute(tx).await {
        Ok(()) => (),
        Err(InferenceError::Storage) => {
            return Err(sqlx::Error::Protocol(
                "Unable to read dispatcher policy".into(),
            ));
        }
        Err(_) => return Ok(Hints::default()),
    }
    immediate(tx, Prepare::Work(work), agent, user, input, |name| {
        tools.iter().any(|t| t == name)
    })
    .await
}

#[cfg(test)]
#[path = "../../tests/work/native_text/context/mod.rs"]
mod tests;
