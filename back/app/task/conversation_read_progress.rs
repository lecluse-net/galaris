//! Conversation progress calculated from the owning Task graph, not mutable HTTP counters.

use std::collections::{BTreeMap, BTreeSet};

use galaris_database::{Error, PgConnection, Row, query};
use galaris_i18n::{Language, default_language, t};
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_TREE_ROWS: i64 = 4096;
const ROOT: &str = "WITH RECURSIVE ancestors(id,parent_id) AS (
     SELECT id,parent_id FROM public.tasks WHERE id=$1::text::uuid AND deleted_at IS NULL
     UNION SELECT p.id,p.parent_id FROM public.tasks p JOIN ancestors a ON a.parent_id=p.id
           WHERE p.deleted_at IS NULL
   ) SELECT t.id::text, t.status::text AS phase, t.plan,
            t.data->'objective_blocker' AS blocker,t.data->'blocked_recovery' AS recovery,
            t.data->>'language' AS language
       FROM ancestors a JOIN public.tasks t ON t.id=a.id
      WHERE NOT EXISTS (SELECT FROM ancestors p WHERE p.id=a.parent_id)";

pub(super) async fn read(db: &mut PgConnection, task: &str, work_plan: &Value) -> Result<Value, Error> {
    let Some(root) = query(ROOT).bind(task).fetch_optional(&mut *db).await? else {
        return Ok(Value::Null);
    };
    let plan = root.try_get::<Option<Value>, _>("plan")?.unwrap_or_default();
    let mut total = count_steps(&plan["steps"]);
    if total == 0 { return Ok(milestones(work_plan).unwrap_or_default()); }
    let root_id: String = root.try_get("id")?;
    let sql = format!("{} SELECT t.id::text,t.parent_id::text AS parent,t.status::text AS phase,t.label,t.plan,
        t.data->'objective_blocker' AS blocker,t.data->'plan_skipped' AS skipped,t.data->'plan_step' AS step
        FROM public.tasks t JOIN tree ON tree.id=t.id WHERE t.id<>$1::text::uuid AND t.deleted_at IS NULL
        ORDER BY t.created_at,t.id LIMIT $2", crate::tree_control::RECURSIVE_TREE);
    let rows = query(&sql).bind(&root_id).bind(MAX_TREE_ROWS + 1).fetch_all(&mut *db).await?;
    if rows.len() > MAX_TREE_ROWS as usize {
        return Err(Error::Protocol("conversation Task progress exceeds the bounded plan tree".into()));
    }
    let mut children = BTreeMap::<String, Vec<Node>>::new();
    for row in rows {
        let parent: String = row.try_get("parent")?;
        children.entry(parent).or_default().push(Node {
            id: row.try_get("id")?, phase: row.try_get("phase")?, label: row.try_get("label")?,
            plan: row.try_get::<Option<Value>, _>("plan")?.unwrap_or_default(),
            blocker: row.try_get::<Option<Value>, _>("blocker")?.unwrap_or_default(),
            skipped: row.try_get::<Option<Value>, _>("skipped")?.is_some_and(|skipped| skipped == true),
            step: integer(&row.try_get::<Option<Value>, _>("step")?.unwrap_or_default()),
        });
    }
    let (mut done, mut current, mut last_failure) = (0, None, None::<(i64, String)>);
    let mut frontier = vec![root_id.clone()];
    while let Some(parent) = frontier.pop() {
        for node in children.remove(&parent).unwrap_or_default() {
            if node.plan.as_object().is_some_and(|plan| !plan.is_empty()) {
                if node.plan["collection"].as_object().is_some_and(|collection| !collection.is_empty())
                    || node.plan["collection"] == true
                {
                    total = total.saturating_add(integer(&node.plan["inventory"]["item_count"]).max(0) as usize);
                }
                frontier.push(node.id);
            } else if node.phase == "SUCCESS" && !blocked(&node.blocker) {
                done += 1;
            } else if matches!(node.phase.as_str(), "DISPATCH" | "EXEC" | "CREATE") {
                current = Some(node.label);
            } else if node.phase == "ERROR" && !node.skipped
                && last_failure.as_ref().is_none_or(|(step, _)| node.step >= *step)
            {
                last_failure = Some((node.step, node.label));
            }
        }
    }
    let status: &str = root.try_get("phase")?;
    let root_blocker: Option<Value> = root.try_get("blocker")?;
    if current.is_none() {
        let configured = root.try_get::<Option<&str>, _>("language")?.map(str::trim).map(str::to_ascii_lowercase);
        let instance = galaris_params::instance_default_language(db).await?;
        let fallback = default_language(instance.as_deref());
        let language = configured.as_deref().and_then(Language::from_code).unwrap_or(fallback);
        let translation = |key: &'static str| t(key, language, fallback);
        if status == "SUCCESS" && root_blocker.as_ref().is_none_or(|blocker| !blocked(blocker)) {
            current = Some(translation("planner.completed").to_owned());
        } else if status == "ERROR" {
            let recovery: Option<Value> = root.try_get("recovery")?;
            let label = last_failure.map(|(_, label)| label).or_else(|| {
                let recovery = recovery.as_ref()?;
                ["terminal_blocked_label", "blocked_label"].into_iter()
                    .find_map(|key| recovery[key].as_str().filter(|label| !label.is_empty()))
                    .map(str::trim).filter(|label| !label.is_empty()).map(str::to_owned)
            });
            current = Some(label.as_deref().map_or_else(|| translation("planner.failed").to_owned(), |label|
                translation("planner.failed_step").replace("{label}", label)));
        }
    }
    Ok(json!({"root_id":root_id,"status":status,
        "objective":plan["brief"]["objective"].as_str().map(str::trim).filter(|text| !text.is_empty()),
        "percent":percent(done,total),"done":done,"total":total,"current":current}))
}

struct Node { id: String, phase: String, label: String, plan: Value, blocker: Value, skipped: bool, step: i64 }

fn integer(value: &Value) -> i64 {
    value.as_i64().or_else(|| value.as_str().and_then(|value| value.trim().parse().ok())).unwrap_or_default()
}

fn blocked(value: &Value) -> bool {
    value.as_str().is_some_and(|reason| !reason.trim().is_empty())
}

fn count_steps(steps: &Value) -> usize {
    steps.as_array().into_iter().flatten().map(|step| count_steps(&step["steps"]).max(1)).sum()
}

fn percent(done: usize, total: usize) -> u64 {
    if total == 0 { return 100; }
    (done as f64 / total as f64 * 100.0).round_ties_even() as u64
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkPlan {
    schema_version: Option<String>,
    milestones: Vec<Milestone>,
    #[serde(default)]
    next_action: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Milestone {
    key: String,
    label: String,
    #[serde(default)]
    acceptance: String,
    #[serde(default = "required")]
    required: bool,
    #[serde(default)]
    observation: String,
    #[serde(default)]
    state: MilestoneState,
    #[serde(default)]
    resource_refs: Vec<String>,
}

const fn required() -> bool { true }

#[derive(Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all="snake_case")]
enum MilestoneState { #[default] Pending, Doing, Done, Blocked, Skipped }

fn milestones(raw: &Value) -> Option<Value> {
    if raw.to_string().len()>20_000 { return None; }
    let work: WorkPlan = serde_json::from_value(raw.clone()).ok()?;
    if work.schema_version.as_deref().is_some_and(|version| version != "galaris.work-plan/v1")
        || !(1..=20).contains(&work.milestones.len()) || work.next_action.trim().chars().count()>1000
    { return None; }
    let (mut keys, mut doing, mut skipped, mut done, mut current) = (BTreeSet::new(), 0, 0, 0, None);
    for step in &work.milestones {
        let key = step.key.trim();
        let label = step.label.trim();
        if key.is_empty() || key.len()>80 || !key.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c,b'-'|b'_'))
            || !keys.insert(key) || label.is_empty() || label.chars().count()>300
            || step.acceptance.trim().chars().count()>1000 || step.observation.trim().chars().count()>1500
            || step.resource_refs.len()>8 || step.resource_refs.iter().any(|uri| !uri.contains("://") || uri.chars().count()>2000)
            || step.required && step.state == MilestoneState::Skipped
        { return None; }
        match step.state {
            MilestoneState::Doing => doing += 1,
            MilestoneState::Done => done += 1,
            _ => (),
        }
        if !step.required && matches!(step.state, MilestoneState::Blocked | MilestoneState::Skipped) {
            skipped += 1;
        } else if current.is_none() && matches!(step.state, MilestoneState::Doing | MilestoneState::Blocked) {
            current = Some(label);
        }
    }
    if doing > 1 { return None; }
    let total = work.milestones.len() - skipped;
    let mut output = json!({"done":done,"total":total,"percent":percent(done,total),
        "current":current,"next_action":work.next_action.trim(),"kind":"milestones"});
    if skipped > 0 { output["skipped"] = json!(skipped); }
    Some(output)
}
