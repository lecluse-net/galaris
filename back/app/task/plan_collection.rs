//! Commit bounded waves of an already authorized collection inventory.

use std::collections::BTreeSet;

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::plan_storage::LOCK_ATTEMPT;

pub(super) const MAX_WAVE_ITEMS: usize = 250;
pub(super) const MAX_INVENTORY_ITEMS: usize = 1_000;

#[derive(Deserialize)]
pub(super) struct InitializeCollectionWave {
    task: String,
    revision: i32,
    root: String,
    root_step: i32,
    lease: String,
    discovery: String,
    discovery_revision: i32,
    original_plan: Value,
    inventory: Value,
    inventory_uri: String,
    inventory_revision: Option<i32>,
    wave_size: usize,
    items: Vec<Value>,
    actor: Option<i32>,
}

#[derive(Deserialize)]
pub(super) struct AdvanceCollectionWave {
    task: String,
    revision: i32,
    root: String,
    root_step: i32,
    lease: String,
    cursor: i32,
    completed: String,
    completed_revision: i32,
    completion: Value,
    original_plan: Value,
    wave_size: usize,
    items: Vec<Value>,
    actor: Option<i32>,
}

impl AdvanceCollectionWave {
    pub(super) fn validate(&self) -> bool {
        self.validate_from(false)
    }

    fn validate_from(&self, parked: bool) -> bool {
        let Some(plan) = self.original_plan.as_object() else { return false };
        let Some(steps) = plan.get("steps").and_then(Value::as_array) else { return false };
        let Some(manifest) = plan.get("inventory") else { return false };
        let Some(entries) = manifest.get("items").and_then(Value::as_array) else { return false };
        let Ok(cursor) = usize::try_from(self.cursor) else { return false };
        let collection_task = format!("galaris://task/{}", self.task);
        let mut keys = BTreeSet::new();
        self.root != self.task && self.root != self.completed && self.task != self.completed
            && self.revision > 0 && self.completed_revision > 0 && self.root_step >= 0
            && cursor > 0 && cursor < entries.len() && cursor + 1 == steps.len()
            && (1..=MAX_WAVE_ITEMS).contains(&self.wave_size)
            && plan.get("collection").is_some_and(Value::is_object)
            && !plan.contains_key("failure_task_id")
            && plan.get("cursor").and_then(Value::as_u64) == Some((cursor + usize::from(parked)) as u64)
            && plan.get("inventory_revision").and_then(Value::as_u64).is_some_and(|revision| revision > 0)
            && steps[0].is_object() && steps[0].get("collection_key").is_none()
            && plan.get("inventory_uri").and_then(Value::as_str).and_then(|uri| uri.strip_prefix("data://"))
                .is_some_and(|identifier| identifier.len() == 36)
            && manifest.get("schema_version").and_then(Value::as_str) == Some("galaris.collection/v1")
            && manifest.get("collection_task").and_then(Value::as_str) == Some(collection_task.as_str())
            && manifest.get("complete").and_then(Value::as_bool) == Some(true)
            && entries.len() <= MAX_INVENTORY_ITEMS && manifest.get("item_count").and_then(Value::as_u64) == Some(entries.len() as u64)
            && entries.iter().all(|entry| entry.get("key").and_then(Value::as_str).is_some_and(|key| {
                !key.is_empty() && keys.insert(key)
            }))
            && self.items.len() == (entries.len() - cursor).min(self.wave_size)
            && steps[1..].iter().chain(&self.items).zip(entries).all(|(item, entry)| {
                item.get("collection_key") == entry.get("key")
                    && item.get("collection").is_none_or(Value::is_null)
                    && item.get("steps").is_none_or(|steps| steps.as_array().is_some_and(Vec::is_empty))
            })
            && completed_without_blocker(&self.completion)
    }

    fn projected_plan(&self) -> Value {
        let mut plan = self.original_plan.clone();
        let steps = plan["steps"].as_array_mut().expect("validated collection steps");
        steps.extend_from_slice(&self.items);
        plan["cursor"] = json!(self.cursor + 1);
        plan
    }
}

pub(super) fn completed_without_blocker(completion: &Value) -> bool {
    let feedback = completion.get("feedback").and_then(Value::as_str).map(str::trim).unwrap_or_default();
    let result = if feedback.is_empty() {
        completion.get("result").and_then(Value::as_str).map(str::trim).unwrap_or_default()
    } else {
        feedback
    };
    completion.get("success").and_then(Value::as_bool) == Some(true)
        && completion.get("objective_blocker").and_then(Value::as_str).is_none_or(|text| text.trim().is_empty())
        && !result.get(..8).is_some_and(|prefix| prefix.eq_ignore_ascii_case("BLOCKED:"))
}

impl InitializeCollectionWave {
    pub(super) fn validate(&self) -> bool {
        let Some(plan) = self.original_plan.as_object() else { return false };
        let Some(entries) = self.inventory.get("items").and_then(Value::as_array) else { return false };
        let collection_task = format!("galaris://task/{}", self.task);
        let mut keys = BTreeSet::new();
        self.root != self.task && self.root != self.discovery && self.task != self.discovery
            && self.revision > 0 && self.discovery_revision > 0 && self.root_step >= 0
            && (1..=MAX_WAVE_ITEMS).contains(&self.wave_size) && self.inventory_revision.is_none_or(|revision| revision > 0)
            && plan.get("collection").is_some_and(Value::is_object)
            && plan.get("cursor").is_none_or(|cursor| cursor.as_u64() == Some(0))
            && plan.get("steps").and_then(Value::as_array).is_some_and(|steps| {
                steps.len() == 1 && steps[0].is_object() && steps[0].get("collection_key").is_none()
            })
            && ["inventory", "inventory_uri", "inventory_revision", "failure_task_id"].iter()
                .all(|key| !plan.contains_key(*key))
            && self.inventory.get("schema_version").and_then(Value::as_str) == Some("galaris.collection/v1")
            && self.inventory.get("collection_task").and_then(Value::as_str) == Some(collection_task.as_str())
            && self.inventory.get("complete").and_then(Value::as_bool) == Some(true)
            && entries.len() <= MAX_INVENTORY_ITEMS && self.inventory.get("item_count").and_then(Value::as_u64) == Some(entries.len() as u64)
            && entries.iter().all(|entry| entry.get("key").and_then(Value::as_str).is_some_and(|key| {
                !key.is_empty() && keys.insert(key)
            }))
            && self.items.len() == entries.len().min(self.wave_size)
            && self.items.iter().zip(entries).all(|(item, entry)| {
                item.get("collection_key") == entry.get("key")
                    && item.get("collection").is_none_or(Value::is_null)
                    && item.get("steps").is_none_or(|steps| steps.as_array().is_some_and(Vec::is_empty))
            })
            && self.inventory_uri.strip_prefix("data://").or_else(|| self.inventory_uri.strip_prefix("document://"))
                .is_some_and(|identifier| identifier.len() == 36)
    }

    fn projected_plan(&self) -> Value {
        let mut plan = self.original_plan.clone();
        let mut steps = vec![plan["steps"][0].clone()];
        steps.extend_from_slice(&self.items);
        plan["steps"] = json!(steps);
        plan["cursor"] = json!(1);
        plan["inventory"] = self.inventory.clone();
        plan["inventory_uri"] = json!(self.inventory_uri);
        plan["inventory_revision"] = json!(self.inventory_revision);
        plan
    }
}

const LOCK_ROOT: &str = "
    SELECT t.agent_id, t.plan->'steps'->($2::integer)->'collection' AS collection,
           t.data->'working_set'->'resources' AS working_resources
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND t.parent_id IS NULL AND t.deleted_at IS NULL
      AND t.status = 'PLAN' AND t.paused AND NOT t.cancel_requested
      AND (t.data->'pause_reasons') ? 'plan' AND NOT ((t.data->'pause_reasons') ? 'user')
      AND coalesce(t.plan->>'cursor', '0') = $2::integer::text
    FOR NO KEY UPDATE";

const LOCK_GROUP: &str = "
    SELECT t.revision, t.plan
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND t.parent_id = $2::text::uuid AND t.data->>'plan_step' = $3::integer::text
      AND t.agent_id = $4::integer AND t.lease_token = $5::text::uuid AND t.lease_expires_at > clock_timestamp()
      AND t.status = 'PLAN' AND NOT t.paused AND NOT t.cancel_requested AND t.deleted_at IS NULL
    FOR NO KEY UPDATE";

const LOCK_DISCOVERY: &str = "
    SELECT t.execution_result
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND t.parent_id = $2::text::uuid AND t.data->>'plan_step' = '0'
      AND t.agent_id = $3::integer AND t.revision = $4 AND t.lease_token IS NULL
      AND t.status = 'SUCCESS' AND NOT t.cancel_requested AND t.deleted_at IS NULL
    FOR NO KEY UPDATE";

const LOCK_COMPLETED_ITEM: &str = "
    SELECT 1
    FROM public.tasks t
    WHERE t.id = $1::text::uuid AND t.parent_id = $2::text::uuid AND t.data->>'plan_step' = $3::integer::text
      AND t.agent_id = $4::integer AND t.revision = $5 AND t.lease_token IS NULL
      AND t.status = 'SUCCESS' AND NOT t.cancel_requested AND t.deleted_at IS NULL
      AND jsonb_build_object('feedback', t.feedback, 'objective_blocker', t.data->'objective_blocker',
            'success', t.execution_result->'success', 'result', t.execution_result->'result') = $6::text::jsonb
    FOR NO KEY UPDATE";

const INITIALIZE: &str = "
    UPDATE public.tasks t SET plan = $4::text::jsonb, revision = t.revision + 1,
        updated_at = clock_timestamp(), updated_by = coalesce($5, t.updated_by)
    WHERE t.id = $1::text::uuid AND t.lease_token = $2::text::uuid AND t.revision = $3
      AND t.lease_expires_at > clock_timestamp()
    RETURNING t.revision";

fn discovery_reports_inventory(result: &Value, inventory_uri: &str) -> bool {
    if result.get("success").and_then(Value::as_bool) != Some(true) {
        return false;
    }
    result.get("result").and_then(Value::as_str)
        .and_then(|result| serde_json::from_str::<Value>(result).ok())
        .is_some_and(|receipt| receipt.get("inventory_uri").and_then(Value::as_str) == Some(inventory_uri))
}

fn has_produced_receipt(working_resources: &Value, discovery: &str, inventory_uri: &str) -> bool {
    working_resources.as_array().is_some_and(|resources| resources.iter().any(|resource| {
        resource.get("state").and_then(Value::as_str).unwrap_or("active") == "active"
            && resource.get("reference").and_then(Value::as_str) == Some(inventory_uri)
            && resource.get("producer_task_id").and_then(Value::as_str) == Some(discovery)
            && resource.get("metadata").and_then(|metadata| metadata.get("produced")).and_then(Value::as_bool) == Some(true)
    }))
}

pub(super) async fn apply(tx: &mut Transaction<'_, Postgres>, request: InitializeCollectionWave) -> Result<Value, Error> {
    let stale = || json!({"state": "stale"});
    // The WorkSet owner is locked before its group, discovery and the group's
    // attempt. Dataset ACL checks and content reads stay in the resource owner.
    let Some(root) = query(LOCK_ROOT).bind(&request.root).bind(request.root_step).fetch_optional(&mut **tx).await?
    else { return Ok(stale()) };
    if root.try_get::<Option<Value>, _>("collection")?.as_ref() != request.original_plan.get("collection") {
        return Ok(stale());
    }
    let Some(agent) = root.try_get::<Option<i32>, _>("agent_id")? else { return Ok(stale()) };
    let Some(group) = query(LOCK_GROUP)
        .bind(&request.task).bind(&request.root).bind(request.root_step).bind(agent).bind(&request.lease)
        .fetch_optional(&mut **tx).await?
    else { return Ok(stale()) };
    let Some(discovery) = query(LOCK_DISCOVERY)
        .bind(&request.discovery).bind(&request.task).bind(agent).bind(request.discovery_revision)
        .fetch_optional(&mut **tx).await?
    else { return Ok(stale()) };
    if !discovery_reports_inventory(&discovery.try_get::<Option<Value>, _>("execution_result")?.unwrap_or(Value::Null),
                                    &request.inventory_uri) {
        return Ok(stale());
    }
    if query_scalar::<_, i32>(LOCK_ATTEMPT).bind(&request.task).bind(&request.lease)
        .fetch_optional(&mut **tx).await?.is_none() {
        return Ok(stale());
    }
    let revision: i32 = group.try_get("revision")?;
    let Some(current) = group.try_get::<Option<Value>, _>("plan")? else { return Ok(stale()) };
    let projected = request.projected_plan();
    if request.revision.checked_add(1) == Some(revision) && current == projected {
        let live = query_scalar::<_, bool>(
            "SELECT lease_expires_at > clock_timestamp() FROM public.tasks WHERE id = $1::text::uuid",
        ).bind(&request.task).fetch_one(&mut **tx).await?;
        return Ok(if live { json!({"state": "replayed"}) } else { stale() });
    }
    if revision != request.revision || current != request.original_plan
        || !has_produced_receipt(&root.try_get::<Option<Value>, _>("working_resources")?.unwrap_or(Value::Null),
                                 &request.discovery, &request.inventory_uri)
    {
        return Ok(stale());
    }
    // Do not sanitize identifiers here. The verified manifest is exact. A
    // value PostgreSQL cannot represent must not be rewritten into new work.
    let written = query_scalar::<_, i32>(INITIALIZE)
        .bind(&request.task).bind(&request.lease).bind(revision)
        .bind(projected.to_string()).bind(request.actor.filter(|actor| *actor != 0))
        .fetch_optional(&mut **tx).await?;
    Ok(if written.is_some() { json!({"state": "installed"}) } else { stale() })
}

pub(super) async fn advance(tx: &mut Transaction<'_, Postgres>, request: AdvanceCollectionWave) -> Result<Value, Error> {
    let stale = || json!({"state": "stale"});
    let Some(root) = query(LOCK_ROOT).bind(&request.root).bind(request.root_step).fetch_optional(&mut **tx).await?
    else { return Ok(stale()) };
    if root.try_get::<Option<Value>, _>("collection")?.as_ref() != request.original_plan.get("collection") {
        return Ok(stale());
    }
    let Some(agent) = root.try_get::<Option<i32>, _>("agent_id")? else { return Ok(stale()) };
    let Some(group) = query(LOCK_GROUP)
        .bind(&request.task).bind(&request.root).bind(request.root_step).bind(agent).bind(&request.lease)
        .fetch_optional(&mut **tx).await?
    else { return Ok(stale()) };
    if query_scalar::<_, i32>(LOCK_COMPLETED_ITEM)
        .bind(&request.completed).bind(&request.task).bind(request.cursor).bind(agent)
        .bind(request.completed_revision).bind(request.completion.to_string())
        .fetch_optional(&mut **tx).await?.is_none()
        || query_scalar::<_, i32>(LOCK_ATTEMPT).bind(&request.task).bind(&request.lease)
            .fetch_optional(&mut **tx).await?.is_none()
    {
        return Ok(stale());
    }
    let revision: i32 = group.try_get("revision")?;
    let Some(current) = group.try_get::<Option<Value>, _>("plan")? else { return Ok(stale()) };
    let projected = request.projected_plan();
    if request.revision.checked_add(1) == Some(revision) && current == projected {
        let live = query_scalar::<_, bool>(
            "SELECT lease_expires_at > clock_timestamp() FROM public.tasks WHERE id = $1::text::uuid",
        ).bind(&request.task).fetch_one(&mut **tx).await?;
        return Ok(if live { json!({"state": "replayed"}) } else { stale() });
    }
    if revision != request.revision || current != request.original_plan {
        return Ok(stale());
    }
    let written = query_scalar::<_, i32>(INITIALIZE)
        .bind(&request.task).bind(&request.lease).bind(revision)
        .bind(projected.to_string()).bind(request.actor.filter(|actor| *actor != 0))
        .fetch_optional(&mut **tx).await?;
    Ok(if written.is_some() { json!({"state": "installed"}) } else { stale() })
}

/// A parked standalone wave checkpoint has advanced its cursor past its last
/// completed item. Preserve that cursor when extending the plan. Only the
/// private coordinator can supply the separately locked parked-wave proof.
pub(super) async fn resume_standalone_wave(tx: &mut Transaction<'_, Postgres>, request: Value) -> Result<Value, Error> {
    let request: AdvanceCollectionWave = serde_json::from_value(request)
        .map_err(|_| Error::Protocol("invalid parked standalone PLAN collection wave".into()))?;
    if !request.validate_from(true) {
        return Err(Error::Protocol("invalid parked standalone PLAN collection checkpoint".into()));
    }
    advance(tx, request).await
}
