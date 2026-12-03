//! Task-owned human holds and interruption of durable claims.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};
use std::time::Duration;

use chrono::{DateTime, Utc};
use galaris_database::{
    Connection, Error, PgConnection, PgRow, Postgres, Row, Transaction, query, query_scalar,
};
use galaris_user::access::AccessIdentity;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    pause_transport::{self, ControlState},
    scheduler_outcome::clock,
    timing,
};

type Tx<'a> = Transaction<'a, Postgres>;

const USER: &str = "user";
const PLAN: &str = "plan";

/// Internal scheduler wake, delivered only if the enclosing commit succeeds.
/// `resume:<task UUID>` requests a preferred scan; `wake` is an ordinary scan.
pub const CONTROL_CHANNEL: &str = "galaris_task_control";

#[derive(Clone, Copy)]
pub enum Control {
    Pause,
    Resume,
}

pub struct RootControl {
    pub task: Value,
    pub pending_stop: bool,
}

pub enum Rejection {
    NotFound,
    Busy,
    WorkerUnsupported,
    Database(Error),
}

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Scope {
    Internal,
    Management { agents: Option<Vec<i32>> },
    Observed { agent: Option<i32> },
}

impl Scope {
    pub(super) fn allows(&self, agent: Option<i32>) -> bool {
        match self {
            Self::Internal => true,
            Self::Management { agents } => {
                agent.is_some_and(|agent| agents.as_ref().is_none_or(|ids| ids.contains(&agent)))
            }
            Self::Observed { agent: observed } => observed == &agent,
        }
    }
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Intent {
    Pause,
    Resume,
    Continue,
}

#[derive(Deserialize)]
pub(super) struct TreeCommand {
    root: String,
    intent: Intent,
    scope: Scope,
    actor: Option<i32>,
    #[serde(default)]
    retry_terminal: bool,
}

#[derive(Deserialize)]
pub(super) struct Preempt {
    agent: i32,
    exclude: Option<String>,
    actor: Option<i32>,
}

const COLUMNS: &str = "
    SELECT t.id::text, t.parent_id::text AS parent, t.agent_id, t.status::text AS phase, t.paused,
      t.data->'pause_reasons' AS pauses, t.plan->'cursor' AS cursor, t.plan IS NOT NULL AND t.plan <> '{}'::jsonb AS planned,
      t.data->'plan_step' AS step, t.lease_token::text AS lease, t.cancel_requested,
      t.lifecycle_timing AS timing, to_char(t.next_attempt_at AT TIME ZONE 'UTC',
          'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS next,
      to_char(t.lease_expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS expires
    FROM public.tasks t ";
const ROOT: &str = "
    WHERE t.id = $1::text::uuid AND t.deleted_at IS NULL FOR NO KEY UPDATE OF t";
pub(super) const RECURSIVE_TREE: &str = "
    WITH RECURSIVE tree(id) AS (
        SELECT $1::text::uuid
        UNION SELECT child.id FROM public.tasks child JOIN tree ON child.parent_id = tree.id
              WHERE child.deleted_at IS NULL
    )";
const DESCENDANTS: &str = "
    JOIN tree ON tree.id = t.id
    WHERE t.id <> $1::text::uuid AND t.deleted_at IS NULL
    ORDER BY t.created_at, t.id FOR NO KEY UPDATE OF t NOWAIT";
const PREEMPT: &str = "
    WHERE t.agent_id = $1 AND ($2::text IS NULL OR t.id <> $2::text::uuid)
      AND t.deleted_at IS NULL AND t.status NOT IN ('SUCCESS', 'ERROR')
      AND t.lease_token IS NOT NULL AND NOT t.cancel_requested
      AND (t.lease_expires_at IS NULL OR t.lease_expires_at > clock_timestamp())
    ORDER BY t.id FOR NO KEY UPDATE OF t";

const WRITE: &str = "
    UPDATE public.tasks t
    SET status = changed.phase::public.taskstatus,
        paused = coalesce(cardinality(changed.pauses) > 0, t.paused),
        data = CASE WHEN changed.pauses IS NULL THEN t.data
                    WHEN cardinality(changed.pauses) > 0 THEN jsonb_set(
                        CASE WHEN jsonb_typeof(t.data) = 'object' THEN t.data ELSE '{}'::jsonb END,
                        '{pause_reasons}', to_jsonb(changed.pauses))
                    ELSE nullif((CASE WHEN jsonb_typeof(t.data) = 'object'
                        THEN t.data - 'pause_reasons' ELSE '{}'::jsonb END), '{}'::jsonb) END,
        cancel_requested = changed.cancel_requested,
        lifecycle_timing = coalesce(changed.timing, t.lifecycle_timing),
        updated_at = clock_timestamp(), updated_by = coalesce($2, t.updated_by),
        revision = t.revision + 1
    FROM jsonb_to_recordset($1::text::jsonb) AS
        changed(id uuid, phase text, pauses text[], cancel_requested boolean, timing jsonb)
    WHERE t.id = changed.id";

struct Node {
    id: String,
    parent: Option<String>,
    agent: Option<i32>,
    phase: String,
    paused: bool,
    pauses: Vec<String>,
    planned: bool,
    cursor: Option<Value>,
    step: Option<Value>,
    lease: Option<String>,
    expires: Option<DateTime<Utc>>,
    cancel_requested: bool,
    timing: Option<Value>,
    next: Option<DateTime<Utc>>,
}

impl Node {
    fn read(row: PgRow) -> Result<Self, Error> {
        Ok(Self {
            id: row.try_get("id")?,
            parent: row.try_get("parent")?,
            agent: row.try_get("agent_id")?,
            phase: row.try_get("phase")?,
            paused: row.try_get("paused")?,
            pauses: row
                .try_get::<Option<Value>, _>("pauses")?
                .and_then(|value| match value {
                    Value::Array(values) => Some(values),
                    _ => None,
                })
                .unwrap_or_default()
                .into_iter()
                .map(|value| {
                    value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_owned)
                })
                .collect(),
            planned: row.try_get("planned")?,
            cursor: row.try_get("cursor")?,
            step: row.try_get("step")?,
            lease: row.try_get("lease")?,
            expires: timestamp(&row, "expires")?,
            cancel_requested: row.try_get("cancel_requested")?,
            timing: row.try_get("timing")?,
            next: timestamp(&row, "next")?,
        })
    }

    fn terminal(&self) -> bool {
        matches!(self.phase.as_str(), "SUCCESS" | "ERROR")
    }

    fn user_held(&self) -> bool {
        self.pauses.iter().any(|pause| pause == USER)
    }

    fn change(
        &self,
        pauses: Option<Vec<String>>,
        interrupt: bool,
        at: DateTime<Utc>,
    ) -> Option<Change> {
        let phase = if interrupt && self.phase == "EXEC" {
            "DISPATCH"
        } else {
            &self.phase
        };
        let paused = pauses.as_ref().map_or(self.paused, |p| !p.is_empty());
        let user = pauses
            .as_ref()
            .map_or_else(|| self.user_held(), |p| p.iter().any(|r| r == USER));
        let cancel_requested = self.cancel_requested || interrupt;
        if self.phase == phase
            && self.paused == paused
            && self.cancel_requested == cancel_requested
            && pauses.as_ref().is_none_or(|p| p == &self.pauses)
        {
            return None;
        }
        Some(Change {
            id: self.id.clone(),
            phase: phase.into(),
            timing: timing::transition(
                self.timing.clone(),
                phase,
                self.lease.is_some(),
                paused,
                user,
                self.next,
                at,
            ),
            pauses,
            cancel_requested,
            // Return the precise, already fenced owner. Another lease must
            // survive a late cancellation signal from this acknowledgement.
            stop: (interrupt && !self.cancel_requested)
                .then(|| self.lease.clone())
                .flatten(),
        })
    }
}

fn timestamp(row: &PgRow, field: &str) -> Result<Option<DateTime<Utc>>, Error> {
    row.try_get::<Option<&str>, _>(field)?
        .map(str::parse)
        .transpose()
        .map_err(|_| Error::Protocol("Invalid Task control timestamp".into()))
}

#[derive(Serialize)]
struct Change {
    id: String,
    phase: String,
    pauses: Option<Vec<String>>,
    cancel_requested: bool,
    timing: Option<Value>,
    #[serde(skip)]
    stop: Option<String>,
}

pub(super) fn index(value: Option<&Value>, default: i64) -> Option<i64> {
    match value {
        None | Some(Value::Null) => Some(default),
        Some(Value::Number(value)) => value.as_i64().or_else(|| value.as_f64().map(|n| n as i64)),
        Some(Value::String(value)) if value.trim().is_empty() => Some(default),
        Some(Value::String(value)) => value.trim().parse().ok(),
        Some(Value::Bool(value)) => Some(i64::from(*value)),
        _ => None,
    }
}

fn tree_changes(nodes: &[Node], intent: Intent, now: DateTime<Utc>) -> Vec<Change> {
    let mut children = HashMap::<&str, Vec<usize>>::new();
    for (index, node) in nodes.iter().enumerate().skip(1) {
        if let Some(parent) = node.parent.as_deref() {
            children.entry(parent).or_default().push(index);
        }
    }
    let mut visited = HashSet::new();
    let mut pending = vec![0];
    let mut changes = Vec::new();
    while let Some(position) = pending.pop() {
        if !visited.insert(position) {
            continue;
        }
        let task = &nodes[position];
        let direct = children
            .get(task.id.as_str())
            .map_or(&[] as &[usize], Vec::as_slice);
        pending.extend(direct.iter().rev());
        if intent == Intent::Pause && task.terminal() {
            continue;
        }
        let mut pauses = task.pauses.clone();
        if intent == Intent::Pause {
            if !task.user_held() {
                pauses.push(USER.into());
            }
        } else {
            let current_child = || {
                let cursor = index(task.cursor.as_ref(), 0)?;
                direct
                    .iter()
                    .map(|index| &nodes[*index])
                    .find(|child| index(child.step.as_ref(), -1) == Some(cursor))
            };
            let release_plan = task.planned
                && pauses.iter().any(|reason| reason == PLAN)
                && current_child().is_some_and(Node::terminal);
            pauses.retain(|reason| reason != USER && !(release_plan && reason == PLAN));
        }
        let interrupt = intent == Intent::Pause && task.lease.is_some();
        changes.extend(task.change(Some(pauses), interrupt, now));
    }
    changes
}

async fn locked_nodes(tx: &mut Tx<'_>, root: Node) -> Result<Vec<Node>, Error> {
    let rows = query(&format!("{RECURSIVE_TREE}{COLUMNS}{DESCENDANTS}"))
        .bind(&root.id)
        .fetch_all(&mut **tx)
        .await?;
    let mut nodes = Vec::with_capacity(rows.len() + 1);
    nodes.push(root);
    for row in rows {
        nodes.push(Node::read(row)?);
    }
    Ok(nodes)
}

/// Apply the same user hold as the Task CLI, inside HTTP's grant transaction.
/// Accepted commands return the root snapshot. Cross-agent descendants inherit
/// the hold without becoming visible to someone who can only manage the root.
pub async fn control(
    tx: &mut Tx<'_>,
    actor: &AccessIdentity,
    global: bool,
    id: &str,
    command: Control,
) -> Result<RootControl, Rejection> {
    let result = query(&format!(
        "{COLUMNS} WHERE t.id=$1::text::uuid AND t.deleted_at IS NULL AND t.agent_id IS NOT NULL
         AND ($3 OR EXISTS (
             SELECT 1 FROM public.agents a
             WHERE a.id=t.agent_id AND a.user_id=$2 AND a.deleted_at IS NULL
         )) FOR NO KEY UPDATE OF t"
    ))
    .bind(id)
    .bind(actor.user_id)
    .bind(global)
    .fetch_optional(&mut **tx)
    .await?;
    let root = Node::read(result.ok_or(Rejection::NotFound)?)?;
    let owned = query_scalar::<_, i32>(
        "SELECT id FROM public.agents WHERE id=$1 AND user_id=$2 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(root.agent)
    .bind(actor.user_id)
    .fetch_optional(&mut **tx)
    .await?
    .is_some();
    if !owned && !global {
        return Err(Rejection::NotFound);
    }
    let nodes = locked_nodes(tx, root).await?;
    let intent = match command {
        Control::Pause => Intent::Pause,
        Control::Resume => Intent::Resume,
    };
    let now = clock(tx).await?;
    let mut changes = tree_changes(&nodes, intent, now);
    let affected: HashSet<_> = changes.iter().map(|change| change.id.as_str()).collect();
    let leased: Vec<_> = nodes
        .iter()
        .filter(|node| {
            node.lease.is_some() && (node.id == id || affected.contains(node.id.as_str()))
        })
        .map(|node| node.id.clone())
        .collect();
    let mut pending_stop = false;
    if !leased.is_empty() {
        // The archive watcher requires this exact attempt's still-held lease
        // until its transport acknowledges the stop; do not race that command.
        let archiving = query_scalar::<_, bool>(
            "SELECT EXISTS(
                SELECT 1 FROM public.tasks t JOIN public.task_attempts a
                  ON a.task_id=t.id AND a.lease_token=t.lease_token
                WHERE t.id=ANY($1::text[]::uuid[]) AND a.status='CLAIMED' AND a.finished_at IS NULL
                  AND a.data->>'archive_transport_stop'='native-task-archive-stop/v1'
                  AND a.data->>'archive_stop_request' IS NOT NULL
                  AND a.data->>'archive_stop_request' IS DISTINCT FROM a.data->>'archive_stop_refused'
            )",
        )
        .bind(leased)
        .fetch_one(&mut **tx)
        .await?;
        if archiving {
            return Err(Rejection::Busy);
        }
        // Only the standalone one-slot worker can prove physical closure. Its
        // admission never executes a subtree or an externally delegated Task.
        let root = &nodes[0];
        let Some(lease) = root.lease.as_deref().filter(|_| nodes.len() == 1) else {
            return Err(Rejection::WorkerUnsupported);
        };
        let state = pause_transport::control_state(tx, id, lease).await?;
        match (state, command) {
            (ControlState::Available, Control::Pause) => {
                pause_transport::stage(tx, id, lease, actor, !owned, !root.user_held()).await?;
                changes = vec![pending_pause(root, now)];
                pending_stop = true;
            }
            (ControlState::Pending, Control::Pause) => {
                if !root.user_held() {
                    changes = vec![pending_pause(root, now)];
                } else {
                    changes.clear();
                }
                pending_stop = true;
            }
            (ControlState::Pending, Control::Resume) => pending_stop = true,
            (ControlState::Closed, Control::Pause) => {
                if !root.user_held() {
                    // This is a new hold on settled work, not another stop.
                    let mut pauses = root.pauses.clone();
                    pauses.push(USER.into());
                    changes = root.change(Some(pauses), false, now).into_iter().collect();
                } else {
                    changes.clear();
                }
            }
            (ControlState::Closed, Control::Resume) => (),
            (ControlState::Busy, _) | (ControlState::Available, Control::Resume) => {
                return Err(Rejection::Busy);
            }
            (ControlState::Unsupported, _) => return Err(Rejection::WorkerUnsupported),
        }
        if state == ControlState::Closed {
            // The token still identifies the completed physical attempt, but
            // its expired lease is no longer time spent processing.
            for change in &mut changes {
                let pauses = change.pauses.as_deref().unwrap_or(&root.pauses);
                change.timing = timing::transition(
                    root.timing.clone(),
                    &root.phase,
                    false,
                    !pauses.is_empty(),
                    pauses.iter().any(|reason| reason == USER),
                    root.next,
                    now,
                );
            }
        }
    }

    let updates: Vec<_> = changes
        .iter()
        .map(|change| format!("update:{}", change.id))
        .collect();
    write(tx, changes, Some(actor.user_id), "applied").await?;
    if !updates.is_empty() {
        query(
            "SELECT pg_catalog.pg_notify($1, payload) FROM unnest($2::text[]) AS events(payload)",
        )
        .bind(crate::archival::CHANNEL)
        .bind(&updates)
        .execute(&mut **tx)
        .await?;
    }
    let wake = match command {
        Control::Resume => Some(format!("resume:{id}")),
        Control::Pause if !updates.is_empty() => Some("wake".into()),
        Control::Pause => None,
    };
    if let Some(payload) = wake {
        self::wake(tx, &payload).await?;
    }
    let sql = format!(
        "SELECT {} FROM public.tasks AS task WHERE task.id=$1::text::uuid",
        crate::recent_read::PUBLIC_FIELDS,
    );
    let row = query(&sql).bind(id).fetch_one(&mut **tx).await?;
    Ok(RootControl {
        task: crate::recent_read::project_row(row)?,
        pending_stop,
    })
}

fn pending_pause(root: &Node, at: DateTime<Utc>) -> Change {
    let mut pauses = root.pauses.clone();
    if !root.user_held() {
        pauses.push(USER.into());
    }
    Change {
        id: root.id.clone(),
        phase: root.phase.clone(),
        timing: timing::transition(
            root.timing.clone(),
            &root.phase,
            true,
            true,
            true,
            root.next,
            at,
        ),
        pauses: Some(pauses),
        cancel_requested: true,
        stop: None,
    }
}

pub(super) async fn wake(db: &mut PgConnection, payload: &str) -> Result<(), Error> {
    query("SELECT pg_catalog.pg_notify($1,$2)")
        .bind(CONTROL_CHANNEL)
        .bind(payload)
        .execute(db)
        .await?;
    Ok(())
}

async fn write(
    tx: &mut Tx<'_>,
    changes: Vec<Change>,
    actor: Option<i32>,
    state: &str,
) -> Result<Value, Error> {
    if !changes.is_empty() {
        let count = query(WRITE)
            .bind(json!(changes).to_string())
            .bind(actor.filter(|id| *id != 0))
            .execute(&mut **tx)
            .await?
            .rows_affected();
        if count != changes.len() as u64 {
            return Err(Error::Protocol("Task control lost a locked row".into()));
        }
    }
    let signals: Vec<_> = changes
        .iter()
        .filter_map(|change| {
            change
                .stop
                .as_ref()
                .map(|lease| json!({"task": change.id, "lease": lease}))
        })
        .collect();
    Ok(
        json!({"state": state, "changed": changes.iter().map(|change| &change.id).collect::<Vec<_>>(), "stops": signals}),
    )
}

pub(super) fn busy(error: &Error) -> bool {
    error
        .as_database_error()
        .and_then(|error| error.code())
        .is_some_and(|code| code == "55P03" || code == "40P01")
}

pub(super) async fn tree(
    pg: &mut PgConnection,
    command: TreeCommand,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Value, Error> {
    // Lock the authorized root first. Do not deadlock with a legacy operation
    // holding a descendant while it checks its parent.
    for attempt in 0..10 {
        let mut tx = pg.begin().await?;
        let root = query(&format!("{COLUMNS}{ROOT}"))
            .bind(&command.root)
            .fetch_optional(&mut *tx)
            .await?;
        let root = root
            .map(Node::read)
            .transpose()?
            .filter(|root| command.scope.allows(root.agent));
        let Some(root) = root else {
            tx.rollback().await?;
            return Ok(json!({"state": "not_found"}));
        };
        if command.intent == Intent::Continue && root.terminal() {
            if command.retry_terminal {
                match crate::retry_control::locked(
                    &mut tx,
                    &root.id,
                    &command.scope,
                    None,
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
                            return Ok(crate::retry_control::action_running());
                        }
                        tokio::time::sleep(Duration::from_millis(20 * (attempt + 1))).await;
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            }
            tx.rollback().await?;
            return Ok(json!({"state": "terminal"}));
        }
        if command.intent == Intent::Continue
            && !(root.user_held() || (root.paused && root.pauses.is_empty()))
        {
            tx.rollback().await?;
            return Ok(json!({"state": "unchanged"}));
        }
        match locked_nodes(&mut tx, root).await {
            Ok(nodes) => {
                let now = clock(&mut tx).await?;
                let changes = tree_changes(&nodes, command.intent, now);
                let state = if command.intent == Intent::Continue {
                    "resumed"
                } else {
                    "applied"
                };
                let response = write(&mut tx, changes, command.actor, state).await?;
                tx.commit().await?;
                return Ok(response);
            }
            Err(error) if busy(&error) && attempt < 9 => {
                tx.rollback().await?;
                tokio::time::sleep(Duration::from_millis(20 * (attempt + 1))).await;
            }
            Err(error) => return Err(error),
        }
    }
    unreachable!("Last tree attempt returns its outcome")
}

pub(super) async fn preempt(pg: &mut PgConnection, command: Preempt) -> Result<Value, Error> {
    let mut tx = pg.begin().await?;
    let rows = query(&format!("{COLUMNS}{PREEMPT}"))
        .bind(command.agent)
        .bind(command.exclude)
        .fetch_all(&mut *tx)
        .await?;
    let now = clock(&mut tx).await?;
    let mut changes = Vec::with_capacity(rows.len());
    for row in rows {
        let task = Node::read(row)?;
        // The deadline can pass while SELECT is waiting on the row lock.
        if task.expires.is_none_or(|expires| expires > now) {
            changes.extend(task.change(None, true, now));
        }
    }
    let response = write(&mut tx, changes, command.actor, "applied").await?;
    tx.commit().await?;
    Ok(response)
}
