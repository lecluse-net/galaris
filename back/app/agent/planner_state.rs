//! Decide the next transition from a durable Planner cursor and child snapshot.

use std::io::{BufRead, Write};

use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Deserialize)]
struct PlanState {
    cursor: i64,
    step_count: i64,
    collection: bool,
    inventory_frozen: bool,
    prior_failure: bool,
    child: Option<Child>,
}

#[derive(Deserialize)]
struct Child {
    phase: Phase,
    retry_pending: bool,
    blocked: bool,
    objective_blocked: bool,
    paused_for_plan: bool,
    held_by_user: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Phase {
    Success,
    Error,
    #[serde(other)]
    InProgress,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Finalize,
    ExpandCollection,
    Materialize,
    Wait,
    Reactivate,
    FailError,
    FailBlocked,
    RecoverBlocked,
    FreezeInventory,
    Advance,
}

impl PlanState {
    fn next(&self) -> Action {
        if self.cursor >= self.step_count {
            return if self.collection {
                Action::ExpandCollection
            } else {
                Action::Finalize
            };
        }
        let Some(child) = &self.child else {
            return Action::Materialize;
        };
        match child.phase {
            Phase::Error if child.retry_pending => Action::Wait,
            Phase::Error => Action::FailError,
            Phase::Success if child.blocked => {
                if child.objective_blocked
                    || self.prior_failure
                    || self.collection && self.cursor == 0
                {
                    Action::FailBlocked
                } else {
                    Action::RecoverBlocked
                }
            }
            Phase::Success if self.collection && self.cursor == 0 && !self.inventory_frozen => {
                Action::FreezeInventory
            }
            Phase::Success => Action::Advance,
            Phase::InProgress if child.paused_for_plan && !child.held_by_user => Action::Reactivate,
            Phase::InProgress => Action::Wait,
        }
    }
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let state: PlanState =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid Rust plan state")?;
    send(output, json!({"kind":"complete","action":state.next()}))
}
