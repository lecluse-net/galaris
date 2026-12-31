//! Mirror the Lab dispatcher gates while sharing native Work choice resolution.
use super::*;
use crate::app::harnesses::DriverPolicy;
use crate::app::dispatch::{self, DispatchSelection, Effort, Route, WorkConstraints};

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("").trim()
}

mod history;

pub(in crate::app::lab) fn selection(
    native: &Value,
) -> Result<Option<DispatchSelection>, InferenceError> {
    let policy = &native["pipeline_policy"];
    let efforts = policy["execution_efforts"].as_array().ok_or(INVALID)?;
    if !efforts.iter().any(|e| e == "standard") {
        return Err(INVALID);
    }
    let driver = DriverPolicy {
        use_planner: policy["use_planner"].as_bool().ok_or(INVALID)?,
        supports_high_effort: efforts.iter().any(|e| e == "high"),
        uses_llm_calls: policy["uses_llm_calls"].as_bool().ok_or(INVALID)?,
    };
    let objective = text(&native["objective"]);
    if objective.is_empty() {
        return Err(INVALID);
    }
    let data = &native["data"];
    let constraints = WorkConstraints {
        forced_route: native["forced_route"].as_str(),
        forced_effort: native["forced_effort"].as_str(),
        child_effort: Uuid::parse_str(text(&native["parent_id"]))
            .is_ok()
            .then_some(if native["effort"] == "high" {
                Effort::High
            } else {
                Effort::Standard
            }),
        sender_is_ai: data["sender_is_ai"] == true,
        current_message: objective,
        language: text(&data["language"]),
    };
    match dispatch::work_dispatch(driver, constraints) {
        Ok(selection) => Ok(Some(selection)),
        Err(dispatch::DispatchError::IncompatibleConstraints) => Ok(None),
        Err(_) => Err(INVALID),
    }
}

pub(super) fn render(native: &Value, base: &str) -> Result<(String, String), InferenceError> {
    let data = &native["data"];
    let Some(DispatchSelection::Infer(choices)) = selection(native)? else {
        return Ok((String::new(), String::new()));
    };
    let background = text(&native["message_group_id"]).is_empty()
        && text(&native["message_platform"]).is_empty()
        && native["messages"].as_array().is_none_or(Vec::is_empty);
    let mut system = vec![base.to_owned()];
    let mut routing=r#"## AVAILABLE ROUTES
Select the best route from this list only:
- **EXEC**: the default route. Use standard for a small self-contained request, or high for one coherent but demanding work unit with one immediate outcome."#.to_owned();
    let choices = choices.choices();
    if choices.iter().any(|item| item.route == Route::Plan) {
        routing.push_str(r#"
- **PLAN**: reserve for at least two independently executable, meaningful work units whose durable results need coordination. Do not use PLAN merely because one cohesive artifact requires several phases, tools, checks, or a long run. Separate deliverables may share a goal, method, progress log, and sequential order; use PLAN when individual completion and recovery benefit from coordination. Keep tightly coupled parts of one artifact in EXEC."#)
    }
    system.push(routing);
    system.push(if background{r#"Context: background objective outside a conversation. Do not acknowledge receipt."#}else{r#"Context: this work item contains work to perform. Select an available Work route; a work item cannot close a conversation without execution."#}.to_owned());
    let mut list = vec![
        r#"## AVAILABLE EXECUTION CHOICES
Choose exactly one of these route/effort pairs:"#
            .to_owned(),
    ];
    for item in choices {
        let route = if item.route == Route::Exec {
            "EXEC"
        } else {
            "PLAN"
        };
        let effort = if item.effort == Effort::High {
            "high"
        } else {
            "standard"
        };
        list.push(format!("- route={route}, effort={effort}"));
    }
    system.push(list.join("\n"));
    if choices.iter().all(|c| c.effort == Effort::High) {
        system.push(r#"## FORCED CHOICES
- The effort level is already fixed to "high" by the work item constraints: set effort to "high" and focus only on the remaining choices (route, language)."#.to_owned())
    }
    if choices.iter().all(|c| c.route == Route::Exec) {
        system.push(r#"## FORCED CHOICES
- The route is already fixed to "EXEC" by the current constraints: select it and focus only on the remaining choices (effort, language)."#.to_owned())
    }
    system.push(
        r#"## WORK ORGANIZATION
Select organization independently of route and effort. Use direct for bounded work with simple
checks. Use tracked when a mission needs preparatory investigation, milestones, durable progress
and recovery, including ONE coherent report, website or repair. Keep its end-to-end ownership.
Tracked describes bookkeeping inside an executor, never a substitute for PLAN coordination.
Full migration or restoration of independent records still requires PLAN, even before inventory.
Use clarify if missing user intent leaves materially different scopes or depths and prevents
choosing direct versus tracked. Ask a concise question resolving that ambiguity, not a generic
permission request. An explicitly complete migration or a demanding report is already clear:
organize it without asking whether the user really wants the requested work. Technical unknowns
that authorized inspection can resolve belong in preparation, not in a question to the user.
"#
        .to_owned(),
    );
    let mut candidate = if background || data["objective_is_standalone"] == true {
        let label = native["label"].as_str().unwrap_or_default();
        let objective = native["objective"].as_str().ok_or(INVALID)?;
        if label.is_empty() {
            format!("Objective: {objective}")
        } else {
            format!("Work: {label}\nObjective: {objective}")
        }
    } else {
        history::render(native)?
    };
    if data["organization_clarification"] == true
        && data["clarifications"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    {
        candidate.push_str("\nOrganization clarification from the requester:\n");
        candidate.push_str(&super::executor::spaced(&data["clarifications"]));
    }
    Ok((system.join("\n\n"), candidate))
}
