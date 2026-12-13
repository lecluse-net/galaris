//! Durable galaris.work-plan/v1. A partial update may salvage valid siblings,
//! while a full replacement must be accepted or rejected as a unit.
use super::*;
use serde::{Deserialize, Serialize};

pub(super) const VERSION: &str = "galaris.work-plan/v1";

#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Milestone {
    key: String,
    label: String,
    #[serde(default)]
    acceptance: String,
    #[serde(default = "required")]
    required: bool,
    #[serde(default = "pending")]
    state: String,
    #[serde(default)]
    observation: String,
    #[serde(default)]
    resource_refs: Vec<String>,
}
fn required() -> bool {
    true
}
fn pending() -> String {
    "pending".into()
}

impl Milestone {
    fn normalize(&mut self) -> Result<(), String> {
        for field in [
            &mut self.key,
            &mut self.label,
            &mut self.acceptance,
            &mut self.observation,
        ] {
            *field = field.trim().to_owned();
        }
        if self.key.is_empty()
            || self.key.len() > 80
            || !self
                .key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return Err("Use a key with 1 to 80 letters, digits, underscores or hyphens.".into());
        }
        if self.label.is_empty()
            || self.label.chars().count() > 300
            || self.acceptance.chars().count() > 1000
            || self.observation.chars().count() > 1500
        {
            return Err("Check label, acceptance and observation lengths.".into());
        }
        if !matches!(
            self.state.as_str(),
            "pending" | "doing" | "done" | "blocked" | "skipped"
        ) || self.state == "skipped" && self.required
        {
            return Err("Use a valid state. Only optional milestones can be skipped.".into());
        }
        for uri in &mut self.resource_refs {
            *uri = uri.trim().to_owned();
        }
        if self.resource_refs.len() > 8
            || self
                .resource_refs
                .iter()
                .any(|r| !r.contains("://") || r.chars().count() > 2000)
        {
            return Err("Milestone resources must use bounded canonical URIs.".into());
        }
        Ok(())
    }
    fn completed(&self) -> bool {
        matches!(self.state.as_str(), "done" | "skipped")
    }
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    #[serde(default = "version")]
    schema_version: String,
    milestones: Vec<Milestone>,
    #[serde(default)]
    next_action: String,
}
fn version() -> String {
    VERSION.into()
}

impl Plan {
    pub(super) fn progress(&self) -> Value {
        let omitted =
            |m: &Milestone| !m.required && matches!(m.state.as_str(), "blocked" | "skipped");
        let skipped = self.milestones.iter().filter(|m| omitted(m)).count();
        let total = self.milestones.len() - skipped;
        let done = self.milestones.iter().filter(|m| m.state == "done").count();
        let current = self
            .milestones
            .iter()
            .find(|m| !omitted(m) && matches!(m.state.as_str(), "doing" | "blocked"));
        let mut result = json!({"kind":"milestones","done":done,"total":total,
           "percent":if total==0 {100} else {(100.0*done as f64/total as f64).round_ties_even() as usize},
           "current":current.map(|m|&m.label),"next_action":self.next_action});
        if skipped > 0 {
            result["skipped"] = json!(skipped);
        }
        result
    }

    pub(super) fn read(value: Value) -> Result<Self, String> {
        let mut plan: Plan = serde_json::from_value(value)
            .map_err(|_| "Use a milestones array with keys and labels.")?;
        if plan.schema_version != VERSION || !(1..=20).contains(&plan.milestones.len()) {
            return Err("Use one to twenty milestones and the current work plan format.".into());
        }
        plan.next_action = plan.next_action.trim().to_owned();
        if plan.next_action.chars().count() > 1000 {
            return Err("Next action exceeds 1000 characters.".into());
        }
        let mut keys = std::collections::HashSet::new();
        let mut active = false;
        for m in &mut plan.milestones {
            m.normalize()?;
            if !keys.insert(&m.key) {
                return Err("Milestone keys must be unique.".into());
            }
            if m.state == "doing" && std::mem::replace(&mut active, true) {
                return Err("At most one milestone can be active in a full plan.".into());
            }
        }
        // Python json.dumps(ensure_ascii=False) adds spaces after separators.
        // The plan has three fields and each milestone has seven.
        let spaces = 5 + plan.milestones.len() - 1
            + plan
                .milestones
                .iter()
                .map(|m| 13 + m.resource_refs.len().saturating_sub(1))
                .sum::<usize>();
        if json!(plan).to_string().chars().count() + spaces > 20_000 {
            return Err("Work tracking exceeds its bounded context budget.".into());
        }
        Ok(plan)
    }
    pub(super) fn protect(&self, previous: &Self) -> Result<(), String> {
        for prior in &previous.milestones {
            let change = self.milestones.iter().find(|m| m.key == prior.key);
            if prior.completed() && change != Some(prior) {
                return Err(format!(
                    "Changing completed milestone {} requires a revision reason.",
                    prior.key
                ));
            }
            if change.is_some_and(|m| m.required != prior.required) {
                return Err(format!(
                    "Changing the required flag for {} requires a revision reason.",
                    prior.key
                ));
            }
        }
        Ok(())
    }
    pub(super) fn merge(
        previous: Option<Self>,
        draft: &Value,
        revising: bool,
        notes: &mut Vec<String>,
    ) -> Result<Self, String> {
        let mut plan = previous.unwrap_or_else(|| Self {
            schema_version: version(),
            milestones: vec![],
            next_action: String::new(),
        });
        let changes: &[Value] = match draft.get("milestones") {
            Some(Value::Array(changes)) => changes,
            Some(_) => {
                notes.push("Use milestones as a list of changes.".into());
                &[]
            }
            None if draft.get("key").is_some() => std::slice::from_ref(draft),
            None => &[],
        };
        if changes.len() > 20 {
            notes.push("Only the first 20 changes were considered.".into())
        }
        for (i, change) in changes.iter().take(20).enumerate() {
            if let Err(note) = plan.change(change, revising, notes) {
                notes.push(format!("Milestone {}: {note}", i + 1))
            }
        }
        if let Some(next) = draft.get("next_action") {
            if let Some(next) = next
                .as_str()
                .map(str::trim)
                .filter(|s| s.chars().count() <= 1000)
            {
                plan.next_action = next.into()
            } else {
                notes.push("Kept the next action because the supplied value was invalid.".into())
            }
        }
        if plan.milestones.is_empty() {
            return Err("Add a milestone key to start tracking.".into());
        }
        Self::read(json!(plan))
    }
    fn change(
        &mut self,
        change: &Value,
        revising: bool,
        notes: &mut Vec<String>,
    ) -> Result<(), String> {
        let key = change["key"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("Supply a key.")?;
        let index = self.milestones.iter().position(|m| m.key == key);
        if index.is_none() && self.milestones.len() >= 20 {
            return Err("Limit of 20 milestones reached.".into());
        }
        let prior = index.map(|i| &self.milestones[i]);
        let label = key.replace(['_', '-'], " ");
        let mut base = prior.map(|p| json!(p)).unwrap_or_else(
            || json!({"key":key,"label":if label.trim().is_empty(){key}else{&label}}),
        );
        for field in [
            "label",
            "state",
            "observation",
            "acceptance",
            "required",
            "resource_refs",
        ] {
            if !change[field].is_null() {
                base[field] = change[field].clone()
            }
        }
        if let Some(state) = change["state"].as_str() {
            let state = state.trim().to_ascii_lowercase();
            if prior.is_some_and(|m| m.state != state) && change["observation"].is_null() {
                base["observation"] = json!("")
            }
            base["state"] = json!(state);
        }
        let mut updated: Milestone =
            serde_json::from_value(base).map_err(|_| "Use valid milestone fields.")?;
        updated.normalize()?;
        if let Some(old) = prior
            && !revising
        {
            if old.required != updated.required {
                notes.push(format!("Left the required flag unchanged for {key}."));
                updated.required = old.required;
                if updated.state == "skipped" && updated.required {
                    return Ok(());
                }
            }
            if old.completed() && *old != updated {
                let mut enriched = old.clone();
                if old.observation.is_empty() {
                    enriched.observation = updated.observation.clone()
                }
                if enriched != updated {
                    notes.push(format!("Preserved completed milestone {key}."));
                    return Ok(());
                }
            }
        }
        if updated.state == "doing" {
            for m in &mut self.milestones {
                if m.state == "doing" {
                    m.state = pending()
                }
            }
        }
        match index {
            Some(i) => self.milestones[i] = updated,
            None => self.milestones.push(updated),
        }
        Ok(())
    }
}

pub(in crate::app::work) fn blockers(saved: Option<&Value>) -> Option<(String, Vec<String>)> {
    let plan = Plan::read(saved?.clone()).ok()?;
    let mut keys = Vec::new();
    let mut reasons = Vec::new();
    for milestone in plan
        .milestones
        .into_iter()
        .filter(|m| m.required && m.state == "blocked")
    {
        keys.push(milestone.key);
        reasons.push(if milestone.observation.is_empty() {
            milestone.label
        } else {
            format!("{}: {}", milestone.label, milestone.observation)
        });
    }
    (!keys.is_empty()).then(|| (reasons.join("\n").chars().take(4000).collect(), keys))
}
