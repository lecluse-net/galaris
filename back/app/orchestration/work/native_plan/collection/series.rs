//! Progressive expansion when a collection is nested, follows another
//! step or shares the plan with other collections. A manifest is frozen
//! once. Rebuild the same prefix on restart without re-running discovery.
use super::*;

const RECORDS: &str = "native_plan_inventories";
type Records = serde_json::Map<String, Value>;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::app::orchestration::work::native_plan) struct Shape {
    declarations: usize,
    items: usize,
    remaining: usize,
}

impl Shape {
    pub(in crate::app::orchestration::work::native_plan) fn valid(
        self,
        published: usize,
        limits: PlanLimits,
        reports: usize,
    ) -> bool {
        (1..=limits.max_leaves).contains(&self.declarations)
            && self.remaining <= self.declarations
            && reports < self.declarations
            && published > reports
            && self
                .declarations
                .checked_add(self.items)
                .is_some_and(|total| published <= total)
    }

    pub(in crate::app::orchestration::work::native_plan) fn complete(self, count: usize) -> bool {
        self.remaining == 0 && self.declarations.checked_add(self.items) == Some(count)
    }
}

pub(in crate::app::orchestration::work::native_plan) fn shape(
    plan: &Value,
) -> Result<Option<Shape>, PlanPublishError> {
    let Some(series) = plan.get("collection_series") else {
        return Ok(None);
    };
    let templates = series["templates"]
        .as_array()
        .ok_or(PlanPublishError::Conflict)?;
    let records = plan["inventories"]
        .as_object()
        .ok_or(PlanPublishError::Conflict)?;
    let collections = templates
        .iter()
        .filter(|s| !s["collection"].is_null())
        .count();
    let items = records
        .values()
        .try_fold(0usize, |total, record| {
            total.checked_add(record["inventory"]["items"].as_array()?.len())
        })
        .ok_or(PlanPublishError::Conflict)?;
    Ok(Some(Shape {
        declarations: templates.len(),
        items,
        remaining: collections
            .checked_sub(records.len())
            .ok_or(PlanPublishError::Conflict)?,
    }))
}

pub(in crate::app::orchestration::work::native_plan) fn initialize(
    prepared: &mut PreparedPlan,
    root: Uuid,
) -> Result<(), PlanPublishError> {
    // The paths into the original tree are stable even as physical indices move.
    let templates = prepared.plan["steps"].take();
    let paths = prepared.plan["leaf_paths"].take();
    prepared.plan.as_object_mut().unwrap().remove("leaf_paths");
    let count = prepared.leaves.len();
    prepared.plan["collection_series"] = json!({"templates": templates, "paths": paths});
    project(prepared, root, &[], Records::new(), count, false)
}

struct Projection {
    raw: Vec<Value>,
    leaves: Vec<PlanStep>,
    paths: Vec<Value>,
}

impl Projection {
    fn push(
        &mut self,
        step: PlanStep,
        origin: usize,
        path: &Value,
    ) -> Result<&mut Value, PlanPublishError> {
        let mut raw = json!(step);
        raw["source_step"] = json!(origin);
        self.raw.push(raw);
        let mut leaf = step;
        leaf.label = leaf.label.chars().take(400).collect();
        leaf.objective = validate::canonical_objective(&leaf.objective)?;
        self.leaves.push(leaf);
        self.paths.push(if path.is_null() {
            json!([origin])
        } else {
            path.clone()
        });
        Ok(self.raw.last_mut().expect("just pushed a step"))
    }
}

/// Expand up to the requested position, stopping at an unobserved discovery.
/// Only explicit closing actions may be materialized after an actual failure.
fn project(
    prepared: &mut PreparedPlan,
    root: Uuid,
    children: &[Uuid],
    records: Records,
    requested: usize,
    closing: bool,
) -> Result<(), PlanPublishError> {
    let series = &prepared.plan["collection_series"];
    let templates = series["templates"]
        .as_array()
        .ok_or(PlanPublishError::Conflict)?;
    let mut out = Projection {
        raw: vec![],
        leaves: vec![],
        paths: vec![],
    };
    let mut pending = false;
    let mut observed = 0;
    for (index, template) in templates.iter().enumerate() {
        let path = &series["paths"][index];
        let mut step = PlanStep::deserialize(template).map_err(|_| PlanPublishError::Conflict)?;
        if pending || out.leaves.len() >= requested {
            if closing && step.run_after_failure {
                out.push(step, index, path)?;
            }
            continue;
        }
        let Some(item) = super::prepare(std::slice::from_mut(&mut step))? else {
            out.push(step, index, path)?;
            continue;
        };
        let discovery = out.leaves.len();
        out.push(step, index, path)?["discovery"] = json!(true);
        let Some(record) = records.get(&index.to_string()) else {
            pending = true;
            continue;
        };
        if children
            .get(discovery)
            .is_none_or(|id| record["discovery"] != json!(id))
            || record["inventory_revision"].as_i64().is_none_or(|v| v < 1)
        {
            return Err(PlanPublishError::Conflict);
        }
        observed += 1;
        let inventory = Inventory::parse(&record["inventory"].to_string(), root)
            .ok_or(PlanPublishError::Conflict)?;
        let wave = inventory
            .wave(0, requested - out.leaves.len())
            .ok_or(PlanPublishError::Conflict)?;
        for (offset, entry) in wave.iter().enumerate() {
            let mut work = item.clone();
            work.label = if entry.label.trim().is_empty() {
                entry.key.clone()
            } else {
                entry.label.clone()
            };
            let raw = out.push(work, index, path)?;
            raw["collection_key"] = json!(entry.key);
            raw["item_index"] = json!(offset);
        }
    }
    if observed != records.len() {
        return Err(PlanPublishError::Conflict);
    }
    prepared.plan["steps"] = Value::Array(out.raw);
    prepared.plan["leaf_paths"] = Value::Array(out.paths);
    prepared.plan["inventories"] = Value::Object(records);
    if closing {
        prepared.plan["early_reports_start"] = json!(requested);
    }
    prepared.leaves = out.leaves;
    Ok(())
}

fn records(source: &Source) -> Result<Records, PlanPublishError> {
    source.attempt_data.get(RECORDS).map_or_else(
        || Ok(Records::new()),
        |v| v.as_object().cloned().ok_or(PlanPublishError::Conflict),
    )
}

pub(super) fn restore(
    plan: &mut PreparedPlan,
    source: &Source,
    root: Uuid,
) -> Result<(), PlanPublishError> {
    let Some(saved) = source.attempt_data.get("native_plan_publication") else {
        return Ok(());
    };
    let publication = Receipt::deserialize(saved).map_err(|_| PlanPublishError::Conflict)?;
    let count = publication.children.len();
    let prefix = count
        .checked_sub(publication.early_reports.unwrap_or_default())
        .ok_or(PlanPublishError::Conflict)?;
    project(
        plan,
        root,
        &publication.children,
        records(source)?,
        prefix,
        publication.early_reports.is_some(),
    )?;
    if plan.leaves.len() != count || publication.series != shape(&plan.plan)? {
        return Err(PlanPublishError::Conflict);
    }
    Ok(())
}

pub(super) async fn publish(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    parked: &VerifiedParked,
) -> Result<Discovery, PlanPublishError> {
    let publication = &parked.publication;
    if publication.early_reports.is_some() || publication.complete() || !parked.closing.is_empty() {
        return Ok(Discovery::Pending);
    }
    let count = publication.children.len();
    let mut manifests = records(&parked.source)?;
    if parked.cursor < count {
        let step = &parked.plan.plan["steps"][parked.cursor];
        if step["discovery"] != true {
            return Ok(Discovery::Pending);
        }
        let key = step["source_step"].to_string();
        if manifests.contains_key(&key) {
            return Ok(Discovery::Pending);
        }
        let Some(leaf) = advance::terminal_leaf_in(
            store,
            tx,
            &parked.source,
            publication,
            &parked.plan.leaves[parked.cursor],
            parked.cursor,
            LeafOutcome::Succeeded,
        )
        .await?
        else {
            return Ok(Discovery::Pending);
        };
        let manifest = match freeze(tx, &parked.source, publication.evidence.work_id, &leaf).await {
            Ok(record) => record,
            Err(InferenceError::Storage) => return Err(InferenceError::Storage.into()),
            Err(_) => return Ok(Discovery::Rejected),
        };
        manifests.insert(key, manifest);
    }
    expand(tx, parked, manifests, false).await?;
    Ok(Discovery::Published)
}

pub(super) async fn close_early(
    tx: &mut Transaction<'_, Postgres>,
    parked: &VerifiedParked,
) -> Result<bool, PlanPublishError> {
    if parked.publication.early_reports.is_some() || parked.publication.complete() {
        return Ok(false);
    }
    expand(tx, parked, records(&parked.source)?, true).await
}

async fn expand(
    tx: &mut Transaction<'_, Postgres>,
    parked: &VerifiedParked,
    manifests: Records,
    closing: bool,
) -> Result<bool, PlanPublishError> {
    let source = &parked.source;
    let limits = frozen_plan_limits(&source.attempt_data["agent_run"])?;
    let mut publication = parked.publication.clone();
    let evidence = publication.evidence;
    let previous = publication.children.len();
    let through = if closing {
        previous
    } else {
        previous.saturating_add(limits.max_leaves)
    };
    let mut next = PreparedPlan {
        plan: parked.plan.plan.clone(),
        leaves: Vec::new(),
    };
    project(
        &mut next,
        evidence.work_id,
        &publication.children,
        manifests,
        through,
        closing,
    )?;
    if next.leaves.get(..previous) != Some(parked.plan.leaves.as_slice()) {
        return Err(PlanPublishError::Conflict);
    }
    let added = &next.leaves[previous..];
    if closing {
        if added.is_empty() {
            return Ok(false);
        }
        publication.early_reports = Some(added.len());
    } else if added.is_empty() && parked.plan.plan["inventories"] == next.plan["inventories"] {
        // Never spin on a damaged publication without making progress.
        return Err(PlanPublishError::Conflict);
    }
    publication.series = shape(&next.plan)?;
    publication
        .children
        .extend(materialize_leaves(tx, source, evidence.work_id, previous, added).await?);
    if !publication.bounded(limits) {
        return Err(PlanPublishError::Conflict);
    }
    sqlx::query("UPDATE public.work SET plan=$2 WHERE id=$1")
        .bind(evidence.work_id)
        .bind(&next.plan)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "UPDATE public.work_attempts SET data=data||jsonb_build_object(
        'native_plan_inventories',$2::jsonb,'native_plan_publication',$3::jsonb) WHERE id=$1",
    )
    .bind(evidence.attempt_id)
    .bind(&next.plan["inventories"])
    .bind(json!(publication))
    .execute(&mut **tx)
    .await?;
    crate::app::work::control::publish(tx, evidence.work_id).await?;
    Ok(true)
}

pub(super) fn append_context(
    context: &mut String,
    plan: &Value,
    root: Uuid,
    cursor: usize,
) -> Result<(), PlanPublishError> {
    let step = &plan["steps"][cursor];
    if step["discovery"] == true {
        context.push_str(&format!(
            "\n\nCollection inventory. collection_work: galaris://work/{root}"
        ));
    } else if let Some(key) = step["collection_key"].as_str() {
        let source = step["source_step"].to_string();
        let index =
            usize::deserialize(&step["item_index"]).map_err(|_| PlanPublishError::Conflict)?;
        let item = &plan["inventories"][source]["inventory"]["items"][index];
        if item["key"] != key {
            return Err(PlanPublishError::Conflict);
        }
        let data = item
            .to_string()
            .replace('<', "\\u003c")
            .replace('>', "\\u003e");
        context.push_str(&format!("\n\n<collection_item>{data}</collection_item>"));
    }
    Ok(())
}
