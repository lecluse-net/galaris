//! An inventory is a single private Data receipt from a discovery Work.
//! Only the verified manifest controls ordered materialization. None of the
//! identifiers, labels or inputs in a manifest can grant a tool or target.
use super::{advance::LeafOutcome, progress::VerifiedParked, *};
use crate::app::{
    dispatch::plan::{
        StepOrganization,
        collection::{Inventory, inventory_uri},
    },
    document::work_files,
};
pub(super) mod series;
const KEY: &str = "native_plan_inventory";

/// Convert a single independent collection into its discovery leaf. Keep
/// the template in the root so it can be rebuilt from the planner receipt.
pub(super) fn prepare(steps: &mut [PlanStep]) -> Result<Option<PlanStep>, PlanPublishError> {
    let Some((step, followups)) = steps.split_first_mut() else {
        return Ok(None);
    };
    let Some(spec) = step.collection.take() else {
        return Ok(None);
    };
    // Keep the static suffix on the admitted plan. Its independent closing
    // steps can be materialized even if the discovery itself fails.
    for next in followups {
        if !next.steps.is_empty() || next.collection.is_some() {
            return Err(PlanPublishError::Unsupported);
        }
        next.objective = validate::canonical_objective(&next.objective)?;
    }
    if step.run_after_failure {
        return Err(PlanPublishError::Unsupported);
    }
    let item = PlanStep {
        objective: validate::canonical_objective(&spec.item_objective)?,
        item_count: Some(1),
        ..step.clone()
    };
    step.objective = validate::canonical_objective(&spec.inventory_objective)?;
    step.tools = spec.inventory_tools;
    step.item_count = Some(1);
    step.organization = StepOrganization::Direct;
    step.effort = crate::app::dispatch::Effort::Standard;
    Ok(Some(item))
}

/// A report can become a Work during either normal expansion or early
/// closure. Match the varchar(400) column in both paths and on recovery,
/// without truncating the source step in the plan.
fn followup(raw: &Value) -> Result<PlanStep, PlanPublishError> {
    let mut step = PlanStep::deserialize(raw).map_err(|_| PlanPublishError::Conflict)?;
    step.label = step.label.chars().take(400).collect();
    Ok(step)
}

fn expand(
    plan: &mut PreparedPlan,
    root: Uuid,
    record: &Value,
    limits: PlanLimits,
) -> Result<(), PlanPublishError> {
    let inventory = Inventory::parse(&record["inventory"].to_string(), root)
        .ok_or(PlanPublishError::Unsupported)?;
    let allocated = record["allocated"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or(PlanPublishError::Conflict)?;
    let followups = plan.plan["collection_followups"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let total = inventory.len() + followups.len();
    if allocated > total
        || followups.len() >= limits.max_leaves
        || (allocated != total && (allocated == 0 || allocated % limits.max_leaves != 0))
    {
        return Err(PlanPublishError::Unsupported);
    }
    let template =
        PlanStep::deserialize(&plan.plan["collection"]).map_err(|_| PlanPublishError::Conflict)?;
    let steps = plan.plan["steps"]
        .as_array_mut()
        .ok_or(PlanPublishError::Conflict)?;
    let previous = plan
        .leaves
        .len()
        .checked_sub(1)
        .ok_or(PlanPublishError::Conflict)?;
    for item in inventory
        .wave(
            previous.min(inventory.len()),
            allocated
                .checked_sub(previous)
                .ok_or(PlanPublishError::Conflict)?,
        )
        .ok_or(PlanPublishError::Conflict)?
    {
        let step = PlanStep {
            label: item
                .label
                .trim()
                .is_empty()
                .then_some(&item.key)
                .unwrap_or(&item.label)
                .chars()
                .take(400)
                .collect(),
            ..template.clone()
        };
        let mut raw = json!(step);
        raw["collection_key"] = json!(item.key);
        steps.push(raw);
        plan.leaves.push(step);
    }
    for raw in followups
        .iter()
        .take(allocated.saturating_sub(inventory.len()))
        .skip(previous.saturating_sub(inventory.len()))
    {
        steps.push(raw.clone());
        plan.leaves.push(followup(raw)?);
    }
    for key in ["inventory", "inventory_uri", "inventory_revision"] {
        plan.plan[key] = record[key].clone();
    }
    Ok(())
}

pub(super) fn restore(
    plan: &mut PreparedPlan,
    source: &Source,
    root: Uuid,
) -> Result<(), PlanPublishError> {
    if plan.plan.get("collection_series").is_some() {
        return series::restore(plan, source, root);
    }
    if let Some(record) = source.attempt_data.get(KEY) {
        let publication = Receipt::deserialize(&source.attempt_data["native_plan_publication"])
            .map_err(|_| PlanPublishError::Conflict)?;
        if record["discovery"] != json!(publication.children.first())
            || publication.inventory_followups
                != plan.plan["collection_followups"].as_array().map(Vec::len)
            || record["inventory"]["item_count"] != json!(publication.inventory_items)
            || record["allocated"]
                != json!(
                    publication
                        .children
                        .len()
                        .checked_sub(1)
                        .and_then(|n| n.checked_sub(publication.early_reports.unwrap_or_default()))
                )
        {
            return Err(PlanPublishError::Conflict);
        }
        expand(
            plan,
            root,
            record,
            frozen_plan_limits(&source.attempt_data["agent_run"])?,
        )?;
    }
    if let Some(count) = source.attempt_data["native_plan_publication"].get("early_reports")
        && json!(append_reports(plan)?) != *count
    {
        return Err(PlanPublishError::Conflict);
    }
    Ok(())
}

/// Reconstruct only reports not already materialized in a previous wave.
/// The manifest may be missing altogether if discovery failed.
fn append_reports(plan: &mut PreparedPlan) -> Result<usize, PlanPublishError> {
    let Some(suffix) = plan.plan["collection_followups"].as_array() else {
        return Ok(0);
    };
    let items = plan.plan["inventory"]["items"]
        .as_array()
        .map_or(0, Vec::len);
    let first = plan.leaves.len();
    let allocated = first.saturating_sub(1 + items);
    let reports: Vec<_> = suffix
        .iter()
        .skip(allocated)
        .filter(|s| s["run_after_failure"] == true)
        .cloned()
        .collect();
    if reports.is_empty() {
        return Ok(0);
    }
    for raw in &reports {
        plan.leaves.push(followup(raw)?);
    }
    plan.plan["early_reports_start"] = json!(first);
    plan.plan["steps"]
        .as_array_mut()
        .ok_or(PlanPublishError::Conflict)?
        .extend(reports);
    Ok(plan.leaves.len() - first)
}

/// Called only after Work proves a terminal failure. Do not start a later
/// wave or invent entries for the part of the collection that was never read.
pub(super) async fn close_early(
    tx: &mut Transaction<'_, Postgres>,
    parked: &VerifiedParked,
) -> Result<bool, PlanPublishError> {
    let mut publication = parked.publication.clone();
    if publication.series.is_some() {
        return series::close_early(tx, parked).await;
    }
    if publication.early_reports.is_some() || parked.plan.plan.get("collection_followups").is_none()
    {
        return Ok(false);
    }
    let mut amended = PreparedPlan {
        leaves: parked.plan.leaves.clone(),
        plan: parked.plan.plan.clone(),
    };
    let count = append_reports(&mut amended)?;
    if count == 0 {
        return Ok(false);
    }
    publication.early_reports = Some(count);
    let evidence = publication.evidence;
    let previous = publication.children.len();
    let new = amended.leaves.get(previous..).ok_or(PlanPublishError::Conflict)?;
    publication.children.extend(
        materialize_leaves(tx, &parked.source, evidence.work_id, previous, new).await?,
    );
    if !publication.bounded(frozen_plan_limits(
        &parked.source.attempt_data["agent_run"],
    )?) {
        return Err(PlanPublishError::Conflict);
    }
    sqlx::query("UPDATE public.work SET plan=$2 WHERE id=$1")
        .bind(evidence.work_id)
        .bind(amended.plan)
        .execute(&mut **tx)
        .await?;
    sqlx::query("UPDATE public.work_attempts SET data=jsonb_set(data,'{native_plan_publication}',$2::jsonb) WHERE id=$1")
        .bind(evidence.attempt_id).bind(json!(publication)).execute(&mut **tx).await?;
    crate::app::work::control::publish(tx, evidence.work_id).await?;
    Ok(true)
}

async fn freeze(
    tx: &mut Transaction<'_, Postgres>,
    source: &Source,
    root: Uuid,
    leaf: &advance::TerminalLeaf,
) -> Result<Value, InferenceError> {
    let uri = inventory_uri(&leaf.result).ok_or(InferenceError::Forbidden)?;
    let resources = source.data["working_set"]["resources"]
        .as_array()
        .ok_or(InferenceError::Forbidden)?;
    let entry = resources.iter().find(|r| {
        r["reference"] == uri
            && r["producer_work_id"] == json!(leaf.work_id)
            && r["metadata"]["last_operation"] == "file_create"
            && r["metadata"]["produced"] == true
    }).ok_or(InferenceError::Forbidden)?;
    if !crate::app::work::file_links::active(entry) {
        return Err(InferenceError::Forbidden);
    }
    let operation = Uuid::deserialize(&entry["metadata"]["operation_id"])
        .map_err(|_| InferenceError::Forbidden)?;
    let fresh = crate::app::mcp::native::plan_catalogue(tx, source.agent_id).await?;
    for name in ["file_read", "file_create"] {
        if fresh
            .get(name)
            .is_none_or(|account| account != &source.attempt_data["native_plan_catalogue"][name])
        {
            return Err(InferenceError::Forbidden);
        }
    }
    work_files::data::verify(tx, source.agent_id, leaf.work_id, operation, &uri).await?;
    let data = work_files::read(
        tx,
        source.requester,
        source.agent_id,
        leaf.work_id,
        "file_read",
        json!({"uri":uri}),
        false,
    )
    .await?;
    if data["uri"] != uri
        || data["revision"].as_i64().is_none_or(|v| v < 1)
        || !data["next_offset"].is_null()
    {
        return Err(InferenceError::Forbidden);
    }
    let parsed = data["content"]
        .as_str()
        .and_then(|text| Inventory::parse(text, root))
        .ok_or(InferenceError::Forbidden)?;
    Ok(
        json!({"inventory":parsed,"inventory_uri":uri,"inventory_revision":data["revision"],
        "discovery":leaf.work_id,"inference":leaf.inference_id}),
    )
}

pub(super) enum Discovery {
    Pending,
    Published,
    Rejected,
}

pub(super) async fn publish(
    store: &InferenceStore,
    tx: &mut Transaction<'_, Postgres>,
    parked: &VerifiedParked,
) -> Result<Discovery, PlanPublishError> {
    let source = &parked.source;
    if parked.publication.series.is_some() {
        return series::publish(store, tx, parked).await;
    }
    if parked.plan.plan.get("collection").is_none() || parked.publication.early_reports.is_some() {
        return Ok(Discovery::Pending);
    }
    let mut publication = parked.publication.clone();
    let evidence = publication.evidence;
    let mut record = if let Some(record) = source.attempt_data.get(KEY) {
        if publication.complete() || parked.cursor != publication.children.len() {
            return Ok(Discovery::Pending);
        }
        record.clone()
    } else {
        let Some(leaf) = advance::terminal_leaf_in(
            store,
            tx,
            source,
            &publication,
            &parked.plan.leaves[0],
            0,
            LeafOutcome::Succeeded,
        )
        .await?
        else {
            return Ok(Discovery::Pending);
        };
        match freeze(tx, source, evidence.work_id, &leaf).await {
            Ok(record) => record,
            Err(InferenceError::Storage) => return Err(InferenceError::Storage.into()),
            Err(_) => return Ok(Discovery::Rejected),
        }
    };
    let mut amended = PreparedPlan {
        leaves: parked.plan.leaves.clone(),
        plan: parked.plan.plan.clone(),
    };
    let limits = frozen_plan_limits(&source.attempt_data["agent_run"])?;
    let previous = publication.children.len();
    let items = record["inventory"]["item_count"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or(PlanPublishError::Conflict)?;
    publication.inventory_items = Some(items);
    publication.inventory_followups = amended.plan["collection_followups"]
        .as_array()
        .map(Vec::len);
    let total = items + publication.inventory_followups.unwrap_or(0);
    record["allocated"] = json!((previous - 1 + limits.max_leaves).min(total));
    match expand(&mut amended, evidence.work_id, &record, limits) {
        Ok(()) => (),
        Err(PlanPublishError::Unsupported) => return Ok(Discovery::Rejected),
        Err(e) => return Err(e),
    }
    let new = amended.leaves.get(previous..).ok_or(PlanPublishError::Conflict)?;
    publication.children.extend(
        materialize_leaves(tx, source, evidence.work_id, previous, new).await?,
    );
    sqlx::query("UPDATE public.work SET plan=$2 WHERE id=$1")
        .bind(evidence.work_id)
        .bind(amended.plan)
        .execute(&mut **tx)
        .await?;
    sqlx::query("UPDATE public.work_attempts SET data=data||jsonb_build_object('native_plan_inventory',$2::jsonb,'native_plan_publication',$3::jsonb) WHERE id=$1")
        .bind(evidence.attempt_id).bind(record).bind(json!(publication)).execute(&mut **tx).await?;
    crate::app::work::control::publish(tx, evidence.work_id).await?;
    Ok(Discovery::Published)
}

#[test]
fn long_collection_report_keeps_its_label_in_the_plan_on_both_paths() {
    let root = Uuid::new_v4();
    let label = "あ".repeat(401);
    let discovery = json!({"objective":"<p>Discover</p>","label":"Inventory"});
    let report = json!({"objective":"<p>Summarize</p>","label":label,"run_after_failure":true});
    let prepared = || PreparedPlan {
        plan: json!({"collection":{"objective":"<p>Apply</p>"},
            "steps":[discovery],"collection_followups":[report]}),
        leaves: vec![PlanStep::deserialize(&discovery).unwrap()],
    };
    let mut normal = prepared();
    let mut early = prepared();
    let record = json!({"inventory":{"schema_version":"galaris.collection/v1",
        "collection_work":format!("galaris://work/{root}"),"complete":true,
        "item_count":0,"items":[]},"allocated":1});
    let limits = PlanLimits {
        max_depth: 2,
        max_leaves: 2,
        parent_depth: 0,
    };
    expand(&mut normal, root, &record, limits).unwrap();
    assert_eq!(append_reports(&mut early).unwrap(), 1);
    for prepared in [normal, early] {
        assert_eq!(prepared.plan["steps"][1]["label"], label);
        assert_eq!(prepared.leaves[1].label, "あ".repeat(400));
    }
}

/// Supply the server's receipt contract separately from the model-written
/// objective. Inventory identifiers are data, never target grants.
pub(super) fn append_context(
    context: &mut String,
    plan: &Value,
    root: Uuid,
    cursor: usize,
) -> Result<(), PlanPublishError> {
    if plan.get("collection_series").is_some() {
        return series::append_context(context, plan, root, cursor);
    }
    if plan.get("collection").is_none() {
        return Ok(());
    }
    if cursor == 0 {
        context.push_str(&format!(
            "\n\nCollection inventory. collection_work: galaris://work/{root}"
        ));
    } else if plan["steps"][cursor]["collection_key"].is_string() {
        let item = &plan["inventory"]["items"][cursor - 1];
        if item["key"] != plan["steps"][cursor]["collection_key"] || !item["key"].is_string() {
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
