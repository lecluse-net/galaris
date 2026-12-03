//! Commit an explicit Task retry without reviving an active lease or losing a receipt.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};
use std::time::Duration;

use galaris_checkpoint::policy::{self, Retry as Checkpoint};

use galaris_database::{
    Connection, Error, PgConnection, PgRow, Postgres, Row, Transaction, query, query_scalar,
    sanitize_jsonb,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{
    scheduler_outcome::clock,
    scheduler_storage::ask,
    timing,
    tree_control::{RECURSIVE_TREE, Scope, busy, index},
};

type Tx<'a> = Transaction<'a, Postgres>;
type Data = Map<String, Value>;

const CHECKPOINT: &str = "_agent_run_checkpoint";
const RETRY_ARCHIVE: &str = "_agent_run_retry_checkpoint";
const DELIVERY: &str = "delivery_recovery";
const PLAN_HOLD: &[&str] = &["plan"];

#[derive(Deserialize)]
pub(super) struct Retry {
    root: String,
    expected_revision: i32,
    scope: Scope,
    actor: Option<i32>,
}

const READ: &str = "
    SELECT t.id::text, t.parent_id::text AS parent, t.agent_id, t.status::text AS phase, t.revision,
        t.lease_token IS NOT NULL AS leased, t.data, t.plan, t.lifecycle_timing AS timing, t.last_error,
        coalesce((t.execution_result->'metadata'->'reasoning_recovery_exhausted') = 'true'::jsonb, false)
            AS reasoning_exhausted
    FROM public.tasks t ";
const ROOT: &str = "WHERE t.id = $1::text::uuid AND t.deleted_at IS NULL FOR UPDATE OF t";
const DESCENDANTS: &str = "
    JOIN tree ON t.id = tree.id
    WHERE t.id <> $1::text::uuid AND t.deleted_at IS NULL
    ORDER BY t.id FOR UPDATE OF t NOWAIT";
const LOCKED_MEMBERS: &str = " SELECT id::text FROM tree";

const WRITE: &str = "
    UPDATE public.tasks t
    SET status = changed.phase::public.taskstatus,
        paused = changed.paused, data = changed.data, plan = changed.plan,
        execution_result = NULL, feedback = NULL, last_error = NULL, next_attempt_at = NULL,
        consecutive_failures = 0, cancel_requested = false,
        effort = coalesce(changed.effort, t.effort),
        lifecycle_timing = coalesce(changed.timing, t.lifecycle_timing),
        revision = t.revision + 1, updated_at = clock_timestamp(), updated_by = coalesce($2, t.updated_by)
    FROM jsonb_to_recordset($1::text::jsonb) AS
        changed(id uuid, phase text, paused boolean, data jsonb, plan jsonb, effort text, timing jsonb)
    WHERE t.id = changed.id AND t.lease_token IS NULL";

struct Node {
    id: String,
    parent: Option<String>,
    agent: Option<i32>,
    phase: String,
    revision: i32,
    leased: bool,
    data: Data,
    plan: Option<Value>,
    timing: Option<Value>,
    reasoning_exhausted: bool,
}

impl Node {
    fn read(row: PgRow) -> Result<Self, Error> {
        let data = row
            .try_get::<Option<Value>, _>("data")?
            .and_then(|value| match value {
                Value::Object(data) => Some(data),
                _ => None,
            })
            .unwrap_or_default();
        let reasoning_exhausted = row.try_get::<bool, _>("reasoning_exhausted")?
            || row
                .try_get::<Option<&str>, _>("last_error")?
                .is_some_and(|error| error.contains("ReasoningDegenerationError"));
        Ok(Self {
            id: row.try_get("id")?,
            parent: row.try_get("parent")?,
            agent: row.try_get("agent_id")?,
            phase: row.try_get("phase")?,
            revision: row.try_get("revision")?,
            leased: row.try_get("leased")?,
            data,
            plan: row
                .try_get::<Option<Value>, _>("plan")?
                .filter(|value| !value.is_null()),
            timing: row.try_get("timing")?,
            reasoning_exhausted,
        })
    }

    fn terminal(&self) -> bool {
        matches!(self.phase.as_str(), "SUCCESS" | "ERROR")
    }

    fn blocked(&self) -> bool {
        self.phase == "SUCCESS"
            && self.data.get("plan_skipped") != Some(&Value::Bool(true))
            && self
                .data
                .get("objective_blocker")
                .and_then(Value::as_str)
                .is_some_and(|cause| !cause.trim().is_empty())
            && !self
                .data
                .get("awaiting_reply")
                .is_some_and(Value::is_object)
    }

    fn change(
        self,
        phase: &'static str,
        holds: &[&str],
        now: chrono::DateTime<chrono::Utc>,
    ) -> Change {
        let mut data = self.data;
        if holds.is_empty() {
            data.remove("pause_reasons");
        } else {
            data.insert("pause_reasons".into(), json!(holds));
        }
        Change {
            id: self.id,
            phase,
            paused: !holds.is_empty(),
            data: (!data.is_empty()).then_some(data),
            plan: self.plan,
            effort: None,
            timing: timing::transition(
                self.timing,
                phase,
                false,
                !holds.is_empty(),
                false,
                None,
                now,
            ),
        }
    }
}

#[derive(Serialize)]
struct Change {
    id: String,
    phase: &'static str,
    paused: bool,
    data: Option<Data>,
    plan: Option<Value>,
    effort: Option<&'static str>,
    timing: Option<Value>,
}

fn archive(data: &mut Data) {
    if let Some(checkpoint) = data.remove(CHECKPOINT) {
        data.insert(RETRY_ARCHIVE.into(), checkpoint);
    }
    data.remove("_agent_run_identity");
    data.remove("authorization_requests");
}

fn prepare(
    task: &mut Node,
    fresh_closing: bool,
    fallback: &mut impl FnMut(&str) -> Result<Checkpoint, Error>,
) -> Result<bool, Error> {
    if task.reasoning_exhausted {
        task.data
            .insert("reasoning_recovery_requested".into(), json!(true));
    }
    if fresh_closing {
        // The previous closing report described another attempt's failure.
        // Keep its receipt, but only a new run may produce the refreshed report.
        archive(&mut task.data);
    } else if let Some(raw) = task.data.get(CHECKPOINT).filter(|value| !value.is_null()) {
        let decision = match policy::prepare_retry(raw) {
            Some(decision) => decision,
            None => fallback(&task.id)?,
        };
        match decision {
            Checkpoint::Keep => {}
            Checkpoint::Archive => archive(&mut task.data),
            Checkpoint::Replace { fields } => {
                let checkpoint = task
                    .data
                    .get_mut(CHECKPOINT)
                    .and_then(Value::as_object_mut)
                    .ok_or_else(|| {
                        Error::Protocol("Driver replaced an invalid checkpoint".into())
                    })?;
                checkpoint.extend(fields);
            }
            Checkpoint::Invalid => return Ok(false),
        }
    }
    task.data.remove("objective_blocker");
    Ok(true)
}

fn problem(reason: &str) -> Value {
    json!({"state": "retry_conflict", "problem": reason})
}

pub(super) fn action_running() -> Value {
    problem("action_running")
}

fn cannot_restart(phase: &str) -> Value {
    json!({"state": "retry_conflict", "problem": "terminal_required", "phase": phase})
}

async fn persist(
    tx: &mut Tx<'_>,
    changes: Vec<Change>,
    actor: Option<i32>,
) -> Result<Value, Error> {
    let mut payload = json!(changes);
    sanitize_jsonb(&mut payload);
    let written = query(WRITE)
        .bind(payload.to_string())
        .bind(actor.filter(|value| *value != 0))
        .execute(&mut **tx)
        .await?
        .rows_affected();
    if written != changes.len() as u64 {
        return Err(Error::Protocol("Task retry lost a locked row".into()));
    }
    Ok(
        json!({"state": "retried", "changed": changes.iter().map(|change| &change.id).collect::<Vec<_>>()}),
    )
}

async fn delivery(
    tx: &mut Tx<'_>,
    mut root: Node,
    mut recovery: Value,
    actor: Option<i32>,
) -> Result<Value, Error> {
    if root.phase != "ERROR" {
        return Ok(cannot_restart(&root.phase));
    }
    let child_id = recovery["child_task_id"].as_str().unwrap_or_default();
    let valid: bool = query_scalar("SELECT pg_input_is_valid($1, 'uuid')")
        .bind(child_id)
        .fetch_one(&mut **tx)
        .await?;
    if !valid {
        return Ok(problem("delivery_identity"));
    }
    let row = query(&format!("{READ}{ROOT} NOWAIT"))
        .bind(child_id)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(mut child) = row
        .map(Node::read)
        .transpose()?
        .filter(|child| child.parent.as_deref() == Some(root.id.as_str()) && child.terminal())
    else {
        return Ok(problem("delivery_unavailable"));
    };
    if child.leased {
        return Ok(problem("action_running"));
    }
    let filename = recovery["filename"].as_str().unwrap_or_default().trim();
    let destination = recovery["destination"].as_str().unwrap_or_default().trim();
    let tool = recovery["tool"].as_str().unwrap_or_default();
    if filename.is_empty() || destination.is_empty() || tool != "messenger_room_send_file" {
        return Ok(problem("delivery_contract"));
    }
    let directive = format!(
        concat!(
            "<delivery_recovery>\nThe server verified that the final file already exists. Do not recreate, ",
            "edit, inspect, or rediscover it. Perform exactly one delivery call and then ",
            "report its recorded result.\nTool: {}\nRoom: {}\nFilename: {}\n</delivery_recovery>"
        ),
        tool, destination, filename
    );
    let prior = child
        .data
        .get("plan_context")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let context = if prior.is_empty() {
        directive
    } else {
        format!("{prior}\n\n{directive}")
    };
    child.data.insert("plan_context".into(), json!(context));
    child.data.insert("artifact_policy".into(), json!("final"));
    child
        .data
        .insert("delivery_policy".into(), json!("required"));
    child.data.insert("plan_tools".into(), json!([tool]));
    recovery["status"] = json!("running");
    child.data.insert(DELIVERY.into(), recovery.clone());
    root.data.insert(DELIVERY.into(), recovery);
    let now = clock(tx).await?;
    let mut child = child.change("DISPATCH", &[], now);
    child.effort = Some("standard");
    persist(tx, vec![root.change("PLAN", PLAN_HOLD, now), child], actor).await
}

/// Roots are already locked, so the reachable graph can only include rows
/// whose current parent leads back to that root.
fn reachable(nodes: &[Node], children: &HashMap<String, Vec<usize>>) -> Vec<usize> {
    let mut seen = HashSet::new();
    let mut pending = vec![0];
    let mut ordered = Vec::new();
    while let Some(current) = pending.pop() {
        if seen.insert(current) {
            ordered.push(current);
            if let Some(children) = children.get(&nodes[current].id) {
                pending.extend(children.iter().rev());
            }
        }
    }
    ordered
}

async fn plan(
    tx: &mut Tx<'_>,
    root: Node,
    actor: Option<i32>,
    fallback: &mut impl FnMut(&str) -> Result<Checkpoint, Error>,
) -> Result<Value, Error> {
    let rows = query(&format!("{RECURSIVE_TREE}{READ}{DESCENDANTS}"))
        .bind(&root.id)
        .fetch_all(&mut **tx)
        .await?;
    let mut nodes = Vec::with_capacity(rows.len() + 1);
    let mut children = HashMap::<String, Vec<usize>>::new();
    nodes.push(root);
    for row in rows {
        let node = Node::read(row)?;
        if let Some(parent) = &node.parent {
            children
                .entry(parent.clone())
                .or_default()
                .push(nodes.len());
        }
        nodes.push(node);
    }
    let positions = reachable(&nodes, &children);
    // A lower node may have acquired a child after the recursive SELECT's
    // snapshot but before we locked that parent. Now every reachable parent
    // is locked against new foreign-key references, so check the membership.
    let current: Vec<String> = query_scalar(&format!("{RECURSIVE_TREE}{LOCKED_MEMBERS}"))
        .bind(&nodes[0].id)
        .fetch_all(&mut **tx)
        .await?;
    let locked: HashSet<_> = positions
        .iter()
        .map(|position| nodes[*position].id.as_str())
        .collect();
    if current.len() != locked.len() || current.iter().any(|id| !locked.contains(id.as_str())) {
        return Ok(problem("action_running"));
    }
    if positions
        .iter()
        .any(|position| !nodes[*position].terminal() || nodes[*position].leased)
    {
        return Ok(problem("action_running"));
    }
    // Collect the closing reports before any cursor is computed. A parent's
    // UUID ordering cannot change whether its child needs to be reopened.
    let mut closing = HashSet::new();
    for position in &positions {
        let parent = &nodes[*position];
        let Some(plan) = parent.plan.as_ref().and_then(Value::as_object) else {
            if parent.plan.is_some() {
                return Ok(problem("invalid_plan"));
            }
            continue;
        };
        let steps = match plan.get("steps") {
            Some(Value::Array(steps)) => steps.as_slice(),
            None => &[],
            _ => return Ok(problem("invalid_plan")),
        };
        if plan
            .get("failure_task_id")
            .and_then(Value::as_str)
            .is_some_and(|failure| !failure.is_empty())
            && let Some(siblings) = children.get(&parent.id)
        {
            for position in siblings {
                let step = index(nodes[*position].data.get("plan_step"), -1)
                    .and_then(|value| usize::try_from(value).ok());
                if step
                    .and_then(|step| steps.get(step))
                    .is_some_and(|step| step["run_after_failure"] == true)
                {
                    closing.insert(*position);
                }
            }
        }
    }

    let unfinished = |position: usize| {
        nodes[position].phase != "SUCCESS"
            || nodes[position].blocked()
            || closing.contains(&position)
    };
    let mut cursors = HashMap::new();
    for position in positions
        .iter()
        .copied()
        .filter(|position| unfinished(*position))
    {
        let parent = &nodes[position];
        let Some(plan) = &parent.plan else { continue };
        let size = plan["steps"].as_array().map_or(0, Vec::len) as i64;
        let failed_id = plan["failure_task_id"].as_str();
        let mut materialized = HashSet::new();
        let mut cursor = size;
        for sibling in children.get(&parent.id).into_iter().flatten().copied() {
            let child = &nodes[sibling];
            let Some(step) = index(child.data.get("plan_step"), -1) else {
                return Ok(problem("invalid_plan"));
            };
            materialized.insert(step);
            if unfinished(sibling) || failed_id == Some(child.id.as_str()) {
                cursor = cursor.min(if step == -1 { 0 } else { step });
            }
        }
        if let Some(missing) = (0..size).find(|step| !materialized.contains(step)) {
            cursor = cursor.min(missing);
        }
        cursors.insert(position, cursor);
    }
    let to_retry: Vec<_> = positions
        .into_iter()
        .filter(|position| unfinished(*position))
        .collect();
    let mut nodes: Vec<_> = nodes.into_iter().map(Some).collect();
    let now = clock(tx).await?;
    let mut changes = Vec::with_capacity(to_retry.len());
    for position in to_retry {
        let mut node = nodes[position].take().expect("reachable nodes are unique");
        let fresh_closing =
            node.phase == "SUCCESS" && !node.blocked() && closing.contains(&position);
        if let Some(cursor) = cursors.get(&position)
            && let Some(plan) = node.plan.as_mut().and_then(Value::as_object_mut)
        {
            plan.remove("failure_task_id");
            plan.insert("cursor".into(), json!(cursor));
        }
        if !prepare(&mut node, fresh_closing, fallback)? {
            return Ok(problem("invalid_checkpoint"));
        }
        node.data.remove("plan_skipped");
        node.data.remove("plan_skipped_after_task_id");
        let next = if node.plan.is_some() && !fresh_closing {
            "PLAN"
        } else {
            "DISPATCH"
        };
        changes.push(node.change(next, if position == 0 { &[] } else { PLAN_HOLD }, now));
    }
    persist(tx, changes, actor).await
}

pub(super) async fn locked(
    tx: &mut Tx<'_>,
    id: &str,
    scope: &Scope,
    expected: Option<i32>,
    actor: Option<i32>,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Value, Error> {
    locked_with(tx, id, scope, expected, actor, &mut |id| {
        serde_json::from_value(ask(
            input,
            output,
            json!({"kind":"retry_checkpoint","task_id":id}),
        )?)
        .map_err(|_| Error::Protocol("Invalid driver retry verdict".into()))
    })
    .await
}

pub(super) async fn locked_with(
    tx: &mut Tx<'_>,
    id: &str,
    scope: &Scope,
    expected: Option<i32>,
    actor: Option<i32>,
    fallback: &mut impl FnMut(&str) -> Result<Checkpoint, Error>,
) -> Result<Value, Error> {
    let mut root = match checked(tx, id, scope, expected).await? {
        Ok(root) => root,
        Err(outcome) => return Ok(outcome),
    };
    if let Some(recovery) = root
        .data
        .get(DELIVERY)
        .filter(|value| value["status"] == "ready")
        .cloned()
    {
        return delivery(tx, root, recovery, actor).await;
    }
    let next = if root.phase == "ERROR" && root.data.get("organization") == Some(&json!("clarify"))
    {
        "CREATE"
    } else if root.plan.is_some() {
        return plan(tx, root, actor, fallback).await;
    } else {
        if !prepare(&mut root, false, fallback)? {
            return Ok(problem("invalid_checkpoint"));
        }
        let latest: Option<String> = query_scalar(
            "
            SELECT phase FROM public.task_attempts WHERE task_id = $1::text::uuid
            ORDER BY attempt_number DESC LIMIT 1
        ",
        )
        .bind(&root.id)
        .fetch_optional(&mut **tx)
        .await?;
        if root.phase == "ERROR" && latest.as_deref() == Some("PLAN") {
            "PLAN"
        } else {
            "DISPATCH"
        }
    };
    let now = clock(tx).await?;
    persist(tx, vec![root.change(next, &[], now)], actor).await
}

/// Validate the same HTTP precondition before considering whether a Rust
/// worker can take the reopened work. The root lock remains held.
pub(super) async fn standalone_rejection(
    tx: &mut Tx<'_>,
    id: &str,
    scope: &Scope,
    revision: i32,
) -> Result<Option<Value>, Error> {
    Ok(checked(tx, id, scope, Some(revision)).await?.err())
}

async fn checked(
    tx: &mut Tx<'_>,
    id: &str,
    scope: &Scope,
    expected: Option<i32>,
) -> Result<Result<Node, Value>, Error> {
    let row = query(&format!("{READ}{ROOT}"))
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(root) = row
        .map(Node::read)
        .transpose()?
        .filter(|root| scope.allows(root.agent))
    else {
        return Ok(Err(json!({"state":"not_found"})));
    };
    if let Some(revision) = expected
        && revision != root.revision
    {
        return Ok(Err(
            json!({"state":"retry_conflict", "problem":"revision", "current":root.revision}),
        ));
    }
    let eligible = root.phase == "ERROR" || root.blocked();
    if expected.is_none() && (!eligible || root.leased) {
        return Ok(Err(json!({"state":"unchanged"})));
    }
    if root.leased {
        return Ok(Err(problem("action_running")));
    }
    if !eligible {
        return Ok(Err(cannot_restart(&root.phase)));
    }
    Ok(Ok(root))
}

pub(super) async fn retry(
    pg: &mut PgConnection,
    command: Retry,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Value, Error> {
    for attempt in 0..10 {
        let mut tx = pg.begin().await?;
        match locked(
            &mut tx,
            &command.root,
            &command.scope,
            Some(command.expected_revision),
            command.actor,
            input,
            output,
        )
        .await
        {
            Ok(response) => {
                tx.commit().await?;
                return Ok(response);
            }
            Err(error) if busy(&error) => {
                tx.rollback().await?;
                if attempt == 9 {
                    return Ok(action_running());
                }
                tokio::time::sleep(Duration::from_millis(20 * (attempt + 1))).await;
            }
            Err(error) => return Err(error),
        }
    }
    unreachable!("Last retry attempt returns its outcome")
}
