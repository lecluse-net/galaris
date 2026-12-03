//! Task-owned, atomic completion of collaboration children for a retiring Process.

use chrono::{DateTime, Utc};
use galaris_database::{Error, PgRow, Postgres, Row, Transaction, query, query_scalar};
use galaris_i18n::{Language, default_language, render_prompt, t};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::{archive_stop::Target, recent_read::uuid, scheduler_outcome::clock, timing};

#[path = "amendment_retirement.rs"]
mod amendments;

const COLUMNS: &str = "SELECT id::text, parent_id::text, revision, label, status::text,
    paused, feedback, last_error, data, lifecycle_timing, lease_token IS NOT NULL AS leased,
    to_char(next_attempt_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS next
    FROM public.tasks";
const AWAIT: &str = "awaiting_reply";
const FANNED_IN: &str = "fanned_in";

#[derive(Default, Serialize)]
pub struct CommittedTasks {
    updated: Vec<String>,
    wake: Vec<String>,
}

impl CommittedTasks {
    fn update(&mut self, id: &str, wake: bool) {
        if !self.updated.iter().any(|entry| entry == id) {
            self.updated.push(id.into());
        }
        if wake && !self.wake.iter().any(|entry| entry == id) {
            self.wake.push(id.into());
        }
    }
}

pub struct RetiredProcessAwait<'a> {
    pub task_id: &'a str,
    pub run_id: &'a str,
    pub label: &'a str,
    pub status: &'a str,
    pub output_json: &'a str,
    pub error: Option<&'a str>,
    pub amendments: PendingAmendments,
}

/// Existing migration consumers retain their historical compatibility decision
/// until they qualify the additional, native Task mutation.
#[derive(Clone, Copy)]
pub enum PendingAmendments {
    Compatibility,
    Apply,
}

struct Task {
    id: String,
    parent: Option<String>,
    revision: i32,
    label: String,
    status: String,
    paused: bool,
    feedback: Option<String>,
    last_error: Option<String>,
    data: Map<String, Value>,
    timing: Option<Value>,
    leased: bool,
    next: Option<DateTime<Utc>>,
}

type Tx<'a> = Transaction<'a, Postgres>;

impl Task {
    fn read(row: PgRow) -> Result<Self, Error> {
        Ok(Self {
            id: row.try_get(0)?,
            parent: row.try_get(1)?,
            revision: row.try_get("revision")?,
            label: row.try_get("label")?,
            status: row.try_get("status")?,
            paused: row.try_get("paused")?,
            feedback: row.try_get("feedback")?,
            last_error: row.try_get("last_error")?,
            data: row
                .try_get::<Option<Value>, _>("data")?
                .and_then(|value| value.as_object().cloned())
                .unwrap_or_default(),
            timing: row.try_get("lifecycle_timing")?,
            leased: row.try_get("leased")?,
            next: row
                .try_get::<Option<String>, _>("next")?
                .map(|value| value.parse())
                .transpose()
                .map_err(|_| Error::Protocol("invalid Task retry instant".into()))?,
        })
    }

    fn lang(&self, fallback: Language) -> Language {
        self.data
            .get("language")
            .and_then(Value::as_str)
            .and_then(|value| Language::from_code(&value.trim().to_ascii_lowercase()))
            .unwrap_or(fallback)
    }

    fn pauses(&self) -> Vec<Value> {
        self.data
            .get("pause_reasons")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    }

    fn marker(&self) -> Option<&Map<String, Value>> {
        self.data.get(AWAIT).and_then(Value::as_object)
    }

    fn terminal(&self) -> bool {
        matches!(self.status.as_str(), "SUCCESS" | "ERROR")
    }

    fn terminal_outcome(&self) -> bool {
        self.status == "SUCCESS" || (self.status == "ERROR" && !self.leased)
    }

    fn coordinated(&self) -> bool {
        self.marker().is_some() || truthy(self.data.get("delegated"))
    }

    fn result(&self, fallback: Language) -> String {
        let label = self
            .marker()
            .and_then(|marker| marker.get("peer_display"))
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or(&self.label);
        let blocker = self
            .data
            .get("objective_blocker")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let outcome = if self.data.get("plan_skipped").and_then(Value::as_bool) == Some(true) {
            "SKIPPED"
        } else if self.status == "SUCCESS" && blocker.is_some() {
            "BLOCKED"
        } else {
            &self.status
        };
        let heading = format!("### {label} (galaris://task/{}, {outcome})", self.id);
        let feedback = self.feedback.as_deref().filter(|value| !value.is_empty());
        if self.status == "ERROR" {
            let body = feedback
                .unwrap_or_else(|| t("task_collab.no_response", self.lang(fallback), fallback));
            format!("{heading}\n⚠️ {}", body.trim())
        } else if let Some(blocker) = blocker.filter(|_| outcome == "BLOCKED") {
            format!(
                "{heading}\n{blocker}\n\n{}",
                feedback.unwrap_or_default().trim()
            )
        } else {
            let body = feedback
                .unwrap_or_else(|| t("task_collab.empty_response", self.lang(fallback), fallback));
            format!("{heading}\n{}", body.trim())
        }
    }

    async fn save(
        &self,
        tx: &mut Tx<'_>,
        changed_state: bool,
        now: DateTime<Utc>,
    ) -> Result<(), Error> {
        self.save_with_objective(tx, changed_state, now, None, None)
            .await
    }

    async fn save_with_objective(
        &self,
        tx: &mut Tx<'_>,
        changed_state: bool,
        now: DateTime<Utc>,
        objective: Option<&str>,
        actor: Option<i32>,
    ) -> Result<(), Error> {
        let observe = if changed_state {
            timing::transition
        } else {
            timing::observe
        };
        let observation = observe(
            self.timing.clone(),
            &self.status,
            self.leased,
            self.paused,
            self.pauses().iter().any(|reason| reason == "user"),
            self.next,
            now,
        );
        let changed = query(
            "UPDATE public.tasks SET status=$2::text::public.taskstatus,
                paused=$3, feedback=$4, data=$5, lifecycle_timing=coalesce($6, lifecycle_timing),
                updated_at=now(), revision=revision+1, last_error=$8,
                objective=coalesce($9::text,objective),
                objective_media_type=CASE WHEN $9::text IS NULL THEN objective_media_type ELSE 'text/html' END,
                dispatch_result=CASE WHEN $9::text IS NULL THEN dispatch_result ELSE 'null'::jsonb END,
                execution_result=CASE WHEN $9::text IS NULL THEN execution_result ELSE 'null'::jsonb END,
                updated_by=coalesce($10,updated_by)
            WHERE id=$1::text::uuid AND revision=$7 AND deleted_at IS NULL",
        )
        .bind(&self.id)
        .bind(&self.status)
        .bind(self.paused)
        .bind(&self.feedback)
        .bind(Value::Object(self.data.clone()))
        .bind(observation)
        .bind(self.revision)
        .bind(&self.last_error)
        .bind(objective)
        .bind(actor)
        .execute(&mut **tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(Error::Protocol(
                "retired Process Task no longer has the locked revision".into(),
            ));
        }
        Ok(())
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(value)) => value.as_f64() != Some(0.0),
        Some(Value::String(value)) => !value.is_empty(),
        Some(Value::Array(value)) => !value.is_empty(),
        Some(Value::Object(value)) => !value.is_empty(),
    }
}

fn rounds(value: Option<&Value>) -> Option<i64> {
    Some(match value {
        None | Some(Value::Null | Value::Bool(false)) => 0,
        Some(Value::Bool(true)) => 1,
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0),
        Some(Value::Number(number)) => number.to_string().parse().ok()?,
        _ => 0,
    })
}

async fn task(tx: &mut Tx<'_>, id: &str) -> Result<Option<Task>, Error> {
    query(&format!(
        "{COLUMNS} WHERE id=$1::text::uuid AND deleted_at IS NULL FOR UPDATE"
    ))
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .map(Task::read)
    .transpose()
}

async fn fan_in(
    tx: &mut Tx<'_>,
    mut parent: Task,
    fallback: Language,
    amendments: PendingAmendments,
    notices: &mut CommittedTasks,
    actor: Option<i32>,
) -> Result<bool, Error> {
    let pauses = parent.pauses();
    if parent.terminal()
        || pauses.iter().any(|reason| reason == "user")
        || !pauses
            .iter()
            .any(|reason| reason == "await" || reason == "child")
    {
        return Ok(true);
    }
    let children = query(&format!(
        "{COLUMNS} WHERE parent_id=$1::text::uuid AND deleted_at IS NULL
        ORDER BY created_at, id FOR UPDATE{}",
        if actor.is_some() { " NOWAIT" } else { "" }
    ))
    .bind(&parent.id)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(Task::read)
    .collect::<Result<Vec<_>, _>>()?;
    let coordination: Vec<_> = children.into_iter().filter(Task::coordinated).collect();
    if coordination.iter().any(|child| !child.terminal_outcome()) {
        return Ok(true);
    }
    let fresh: Vec<_> = coordination
        .into_iter()
        .filter(|child| !truthy(child.data.get(FANNED_IN)))
        .collect();
    if fresh.is_empty() {
        return Ok(true);
    }
    let amendment = match amendments {
        PendingAmendments::Apply => amendments::apply(tx, &parent.id, &mut parent.data).await?,
        PendingAmendments::Compatibility => {
            let pending: bool = query_scalar(
                "SELECT EXISTS(SELECT 1 FROM public.task_amendments
                 WHERE task_id=$1::text::uuid AND applied_at IS NULL)",
            )
            .bind(&parent.id)
            .fetch_one(&mut **tx)
            .await?;
            if pending {
                return Ok(false);
            }
            amendments::Amendments::None
        }
    };
    let objective = match amendment {
        amendments::Amendments::None => None,
        amendments::Amendments::Blocked(reason) => {
            // Same durable hold as ordinary collaboration fan-in: the child's
            // receipt is complete, but neither contributions nor amendments
            // are consumed while the original effects are uncertain.
            let diagnostic = format!("Pending instruction cannot yet be applied: {reason}");
            if parent.last_error.as_deref() != Some(diagnostic.as_str()) {
                parent.last_error = Some(diagnostic);
                let now = clock(tx).await?;
                parent
                    .save_with_objective(tx, false, now, None, actor)
                    .await?;
                notices.update(&parent.id, false);
            }
            return Ok(true);
        }
        amendments::Amendments::Applied { objective } => {
            parent.feedback = None;
            parent.last_error = None;
            Some(objective)
        }
    };
    if parent.status != "DISPATCH" || pauses.iter().any(|reason| !reason.is_string()) {
        // The persisted parent must still describe the admitted collaboration
        // resume phase. Any staged amendment rolls back with this retirement.
        return Ok(false);
    }
    let Some(cycle) =
        rounds(parent.data.get("collab_rounds")).and_then(|count| count.checked_add(1))
    else {
        return Ok(false);
    };
    let prior = parent
        .data
        .get("collab_context")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if prior.is_empty()
        && truthy(parent.data.get("collab_context"))
        && !parent
            .data
            .get("collab_context")
            .is_some_and(Value::is_string)
    {
        return Ok(false);
    }
    let mut block = t("task_collab.resume_prompt", parent.lang(fallback), fallback).to_string();
    for child in &fresh {
        if child
            .marker()
            .and_then(|marker| marker.get("peer_display"))
            .is_some_and(|value| truthy(Some(value)) && !value.is_string())
        {
            return Ok(false);
        }
        block.push_str("\n\n");
        block.push_str(&child.result(fallback));
    }
    let context = if prior.is_empty() {
        block
    } else {
        format!("{prior}\n\n{block}").trim().to_owned()
    };
    parent.data.insert("collab_context".into(), context.into());
    parent.data.insert("collab_rounds".into(), cycle.into());
    let rests: Vec<_> = pauses
        .into_iter()
        .filter(|reason| reason != "await" && reason != "child")
        .collect();
    let was_paused = parent.paused;
    parent.paused = !rests.is_empty();
    if parent.paused {
        parent.data.insert("pause_reasons".into(), rests.into());
    } else {
        parent.data.remove("pause_reasons");
    }
    let now = clock(tx).await?;
    for mut child in fresh {
        child.data.insert(FANNED_IN.into(), true.into());
        child
            .save_with_objective(tx, false, now, None, actor)
            .await?;
    }
    parent
        .save_with_objective(
            tx,
            was_paused != parent.paused,
            now,
            objective.as_deref(),
            actor,
        )
        .await?;
    notices.update(&parent.id, true);
    Ok(true)
}

/// Return false if the caller must roll back everything and give the original
/// transaction authority. Only the exact Process correlation can finish a Task.
pub async fn resolve(
    tx: &mut Tx<'_>,
    result: RetiredProcessAwait<'_>,
    notices: &mut CommittedTasks,
) -> Result<bool, Error> {
    let binding: Option<Option<String>> = query_scalar(
        "SELECT parent_id::text FROM public.tasks
        WHERE id=$1::text::uuid AND deleted_at IS NULL",
    )
    .bind(result.task_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(parent_id) = binding else {
        return Ok(true);
    };
    if parent_id.as_deref() == Some(result.task_id) {
        return Ok(false);
    }
    // Lock parent before child, then recheck the binding. The parent lock also
    // fences insertions of children/Task amendments through their foreign keys.
    let parent = match parent_id.as_deref() {
        Some(id) => task(tx, id).await?,
        None => None,
    };
    let Some(mut child) = task(tx, result.task_id).await? else {
        return Ok(true);
    };
    if child.parent != parent_id {
        return Ok(false);
    }
    let Some(marker) = child.marker() else {
        return Ok(true);
    };
    if marker.get("kind").and_then(Value::as_str) != Some("process") {
        return Ok(true);
    }
    if marker.get("run_id").and_then(Value::as_str) != Some(result.run_id) {
        return Ok(false);
    }
    let fallback = default_language(
        galaris_params::instance_default_language(tx)
            .await?
            .as_deref(),
    );
    if !child.terminal() {
        if !matches!(child.status.as_str(), "CREATE" | "PAUSE" | "DISPATCH") {
            return Ok(false);
        }
        let key = if result.status == "success" {
            "process.await_success"
        } else {
            "process.await_error"
        };
        let feedback = render_prompt(
            t(key, child.lang(fallback), fallback),
            &[],
            &[
                ("label", Some(result.label)),
                ("run_id", Some(result.run_id)),
                ("status", Some(result.status)),
                ("output", Some(result.output_json)),
                (
                    "error",
                    result
                        .error
                        .filter(|error| !error.is_empty())
                        .or(Some(result.status)),
                ),
            ],
        );
        child.status = if result.status == "success" {
            "SUCCESS"
        } else {
            "ERROR"
        }
        .into();
        child.feedback = Some(feedback);
        child.data.insert(
            "resolved_by_task_id".into(),
            format!("process:{}", result.run_id).into(),
        );
        child.data.remove("pause_reasons");
        child.paused = false;
        let now = clock(tx).await?;
        child.save(tx, true, now).await?;
        notices.update(&child.id, false);
    }
    match parent {
        Some(parent) => fan_in(tx, parent, fallback, result.amendments, notices, None).await,
        None => Ok(true),
    }
}

async fn live_after_archive(tx: &mut Tx<'_>, id: &str) -> Result<Option<Task>, Error> {
    query(&format!(
        "{COLUMNS} WHERE id=$1::text::uuid AND deleted_at IS NULL FOR UPDATE NOWAIT"
    ))
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .map(Task::read)
    .transpose()
}

/// A stopped peer can resolve the wait it was admitted to, even though its Task
/// is no longer visible. Plan resumption and fan-in never reopen a deleted or
/// human-held parent. SQL only, so committed notices never name a partial fold.
pub(super) async fn after_archived_peer(
    tx: &mut Tx<'_>,
    source: &Target,
    actor: i32,
) -> Result<Vec<String>, Error> {
    let peer = source
        .data
        .as_ref()
        .and_then(|data| data["resolves_await"].as_str())
        .and_then(uuid);
    if source.parent.is_none() && peer.is_none() {
        return Ok(Vec::new());
    }
    let fallback = default_language(
        galaris_params::instance_default_language(tx)
            .await?
            .as_deref(),
    );
    let mut notices = CommittedTasks::default();
    let mut fan_target = None;
    if let Some(peer) = peer
        && let Some(mut wait) = live_after_archive(tx, &peer).await?
        && wait.marker().is_some()
        && matches!(wait.status.as_str(), "CREATE" | "PAUSE" | "DISPATCH")
    {
        wait.status = "ERROR".into();
        wait.feedback = Some(t("task_collab.peer_failed", wait.lang(fallback), fallback).into());
        wait.data
            .insert("resolved_by_task_id".into(), source.id.clone().into());
        wait.data.remove("pause_reasons");
        wait.paused = false;
        let now = clock(tx).await?;
        wait.save_with_objective(tx, true, now, None, Some(actor))
            .await?;
        notices.update(&wait.id, false);
        fan_target = wait.parent;
    }
    if let Some(parent) = fan_target.as_deref() {
        archive_fan_in(tx, parent, fallback, actor, &mut notices).await?;
    }
    if let Some(parent) = source.parent.as_deref()
        && let Some(mut parent) = live_after_archive(tx, parent).await?
    {
        let mut pauses = parent.pauses();
        if matches!(parent.status.as_str(), "CREATE" | "DISPATCH" | "PLAN")
            && pauses.iter().any(|reason| reason == "plan")
            && !pauses.iter().any(|reason| reason == "user")
        {
            parent.status = "PLAN".into();
            pauses.retain(|reason| reason != "plan");
            if pauses.is_empty() {
                parent.data.remove("pause_reasons");
            } else {
                parent
                    .data
                    .insert("pause_reasons".into(), pauses.clone().into());
            }
            parent.paused = !pauses.is_empty();
            let now = clock(tx).await?;
            parent
                .save_with_objective(tx, true, now, None, Some(actor))
                .await?;
            notices.update(&parent.id, true);
        }
        // `resume_parent` precedes `maybe_fan_in`. The latter reads the current
        // revision, including any PLAN projection just applied by the former.
        archive_fan_in(tx, &parent.id, fallback, actor, &mut notices).await?;
    }
    Ok(notices.updated)
}

async fn archive_fan_in(
    tx: &mut Tx<'_>,
    parent: &str,
    fallback: Language,
    actor: i32,
    notices: &mut CommittedTasks,
) -> Result<(), Error> {
    if let Some(parent) = live_after_archive(tx, parent).await?
        // Legacy's collaboration transition can resume DISPATCH only. Do
        // not stage amendments for an invalid phase and leave them consumed.
        && parent.status == "DISPATCH"
        && !fan_in(tx, parent, fallback, PendingAmendments::Apply, notices, Some(actor)).await?
    {
        return Err(Error::Protocol(
            "Unsupported Task coordination record during archive".into(),
        ));
    }
    Ok(())
}
