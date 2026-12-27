//! Immediate dispatch events. Only enabled contributions enter the SQL statement.
//! No scheduler, secondary inference, transcript search or cross-request cache.
use super::*;
use crate::app::harness::decision::ChoiceQuestion;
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

pub(in crate::app::work) async fn append_live(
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

pub(in crate::app::work) fn valid(questions: &DecisionQuestions) -> bool {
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
    if enabled("process_pending") {
        parts.push(process::mcp::DISPATCH_RUNS);
    }
    if enabled("process_prepare") {
        parts.push(process::mcp::DISPATCH_DEFINITIONS);
    }
    if enabled("project_list")
        && authorize::lock_any(tx, user, None, &["PROJECT_ACCESS", "PROJECT_EDIT"]).await?
    {
        parts.push(project::mcp::DISPATCH_TASKS);
    }
    if parts.is_empty() {
        return Ok(Hints::default());
    }
    let sql = format!("WITH src AS ({source}) ({})", parts.join(") UNION ALL ("));
    let rows = sqlx::query_as(&sql)
        .bind(agent)
        .bind(user)
        .bind(id)
        .fetch_all(&mut **tx)
        .await?;
    Ok(if rows.is_empty() {
        Hints::default()
    } else {
        rank(rows, input)
    })
}

pub(in crate::app::work) async fn for_work(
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
mod tests {
    use super::*;
    use crate::app::harness::decision::DecisionResult;

    #[test]
    fn dispatch_context_keeps_all_candidates_and_route_independent() {
        let choices = [DispatchChoice {
            route: Route::Exec,
            effort: Effort::Standard,
        }];
        let mut questions = decision::questions(&choices, false).unwrap();
        let base = serde_json::to_vec(&questions).unwrap().len();
        Hints::default().questions(&mut questions);
        assert_eq!(base, serde_json::to_vec(&questions).unwrap().len());
        let rows = KINDS
            .into_iter()
            .flat_map(|k| {
                (0..12).map(move |i| {
                    (
                        k.to_string(),
                        format!("item-{i}"),
                        format!("Synthetic proposal {i}"),
                        "active".into(),
                        false,
                    )
                })
            })
            .collect();
        let hints = rank(rows, "Continue synthetic proposal");
        hints.questions(&mut questions);
        assert!(valid(&questions));
        assert_eq!(questions["work"].criteria.len(), 13);
        assert!(questions["task"].criteria["11"].contains("Synthetic proposal 11"));
        assert_eq!(questions.len(), 8);
        let answers = questions
            .keys()
            .map(|k| {
                (
                    k.clone(),
                    match k.as_str() {
                        "dispatch" => "EXEC:standard",
                        "language" => "fr",
                        "organization" => "direct",
                        "work" => "11",
                        _ => "none",
                    }
                    .to_owned(),
                )
            })
            .collect();
        let output = json!(DecisionResult::from_text(
            "synthetic".into(),
            answers,
            "test".into()
        ));
        let route = decision::decode(output.clone(), &questions, &choices).unwrap();
        assert_eq!(route.choice, choices[0]);
        let links = hints.selected(Some(&questions), &output);
        assert_eq!(links.as_object().unwrap().len(), 1);
        assert_eq!(links["work"], json!(["item-11"]));
        assert!(!json!(questions).to_string().contains("item-0"));
        questions.insert("unexpected".into(), questions["work"].clone());
        assert!(!valid(&questions));
    }

    #[test]
    fn exact_links_after_long_input_preserve_all_references() {
        let rows = (0..5)
            .map(|i| {
                (
                    "task".into(),
                    format!("task-{i}"),
                    "Go".into(),
                    "active".into(),
                    false,
                )
            })
            .collect();
        let hints = rank(
            rows,
            &format!("{} Go task-2 task-3 task-4", "padding ".repeat(600)),
        );
        assert_eq!(
            hints.selected(None, &json!({})),
            json!({"task":["task-2", "task-3", "task-4"]})
        );
    }

    #[tokio::test]
    #[ignore = "requires disposable PostgreSQL"]
    async fn postgres_dispatch_context_filters_disabled_and_revoked_sources()
    -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
        let mut tx = pool.begin().await?;
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT current_database()")
                .fetch_one(&mut *tx)
                .await?,
            "rust_test"
        );
        let id = Uuid::new_v4();
        let user: i32 = sqlx::query_scalar(
            "INSERT INTO users(email,hashed_password,is_active)
            VALUES($1,'synthetic',true) RETURNING id",
        )
        .bind(format!("{id}@example.invalid"))
        .fetch_one(&mut *tx)
        .await?;
        let agent:i32 = sqlx::query_scalar("WITH t AS (INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id)
            INSERT INTO agents(code,user_id,title_id,first_name,last_name) SELECT $1,$2,id,'Synthetic','Agent' FROM t RETURNING id")
            .bind(format!("context-{id}")).bind(user).fetch_one(&mut *tx).await?;
        sqlx::query(
            "INSERT INTO work(id,label,ai,cost,agent_id,requester_user_id)
            VALUES ($1,'Current',false,0,$2,$3),(gen_random_uuid(),'Proposal',false,0,$2,$3)",
        )
        .bind(id)
        .bind(agent)
        .bind(user)
        .execute(&mut *tx)
        .await?;
        let input = "Continue proposal";
        assert!(for_work(&mut tx, agent, user, id, input).await?.is_empty());
        sqlx::query("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='work'")
            .bind(agent).execute(&mut *tx).await?;
        let hints = for_work(&mut tx, agent, user, id, input).await?;
        assert_eq!(hints.0.len(), 1);
        assert!(hints.0[0].summary.contains("Proposal"));
        let mut questions = DecisionQuestions::new();
        hints.questions(&mut questions);
        let links = hints.selected(
            Some(&questions),
            &json!({"answers":{"work":{"choice":"0"}}}),
        );
        let mut prompt = String::new();
        append_live(&mut tx, agent, user, id, input, Some(&links), &mut prompt).await?;
        assert!(prompt.contains("Proposal"));
        sqlx::query("UPDATE connections SET active=false WHERE agent_id=$1")
            .bind(agent)
            .execute(&mut *tx)
            .await?;
        prompt.clear();
        append_live(&mut tx, agent, user, id, input, Some(&links), &mut prompt).await?;
        assert!(prompt.is_empty());
        sqlx::query("WITH role AS (INSERT INTO roles(code) VALUES($1) RETURNING id),
            rights AS (INSERT INTO role_privileges(role_id,privilege_id) SELECT role.id,p.id FROM role,privileges p WHERE p.code='PROJECT_ACCESS')
            INSERT INTO assignments(user_id,role_id,is_default) SELECT $2,id,true FROM role")
            .bind(format!("context-{id}")).bind(user).execute(&mut *tx).await?;
        immediate(&mut tx, Prepare::Work(id), agent, user, input, |_| true).await?;
        let room = Uuid::new_v4();
        let connection: i32 = sqlx::query_scalar(
            "INSERT INTO connections(agent_id,service_id,active)
            SELECT $1,id,true FROM services WHERE code='chat' RETURNING id",
        )
        .bind(agent)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
            VALUES($1,$2,$1::uuid::text,'Synthetic','direct','text')",
        )
        .bind(room)
        .bind(connection)
        .execute(&mut *tx)
        .await?;
        sqlx::query("WITH m AS (INSERT INTO messenger_messages(id,messenger_room_id,connection_id,remote_message_id,
            direction,platform,requester_user_id,text,status) VALUES(gen_random_uuid(),$1,$2,$1::uuid::text,
            'inbound','internal',$3,'Continue proposal','admitted') RETURNING id),
            r AS (INSERT INTO conversation_rounds(id,room_id,requester_user_id,status)
            VALUES($4,$1,$3,'RUNNING') RETURNING id)
            INSERT INTO conversation_round_messages(round_id,message_id,role,sequence) SELECT r.id,m.id,'input',1 FROM r,m")
            .bind(room).bind(connection).bind(user).bind(id).execute(&mut *tx).await?;
        assert!(
            immediate(&mut tx, Prepare::Message(id), agent, user, input, |_| true)
                .await?
                .is_empty()
        );
        sqlx::query("UPDATE work SET messenger_connection_id=$1,message_group_id=$2,message_platform='internal'
            WHERE agent_id=$3 AND id<>$4").bind(connection).bind(room.to_string()).bind(agent).bind(id).execute(&mut *tx).await?;
        let chat = immediate(&mut tx, Prepare::Message(id), agent, user, input, |_| true).await?;
        assert_eq!(chat.0.len(), 1);
        assert!(chat.0[0].summary.contains("Proposal"));
        tx.rollback().await?;
        Ok(())
    }
}
