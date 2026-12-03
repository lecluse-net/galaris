//! Administrator preservation policy for changes to users and role assignments.

use std::collections::BTreeSet;
use std::io::{BufRead, Write};

use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

pub mod assignment_reads;
pub mod assignment_default;
pub mod administration_read;
pub mod assignment_storage;
pub mod bootstrap_assignment;
pub mod dbadmin;
mod privilege_catalogue;
mod privilege_lists;
mod privilege_projection;
pub mod privilege_write;
pub mod role_privileges;
pub mod role_write;

#[derive(Deserialize)]
struct AdministratorChange {
    assignments: Vec<(i64, i64)>,
    user_id: Option<i64>,
    assignment_id: Option<i64>,
}

impl AdministratorChange {
    fn preserves_access(&self) -> bool {
        let is_affected = |(assignment_id, user_id): &(i64, i64)| {
            self.assignment_id == Some(*assignment_id) || self.user_id == Some(*user_id)
        };
        !self.assignments.iter().any(is_affected)
            || self.assignments.iter().any(|row| !is_affected(row))
    }
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let change: AdministratorChange =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid administrator change")?;
    send(output, Value::Bool(change.preserves_access()))
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
enum AssignmentRequest {
    Initial {
        requested: Vec<i64>,
        available: BTreeSet<i64>,
        default_role: Option<i64>,
    },
    Default {
        assignments: Vec<i64>,
        target: i64,
    },
}

pub fn assignments(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let request: AssignmentRequest =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid role assignment request")?;
    let plan = match request {
        AssignmentRequest::Initial {
            requested,
            available,
            default_role,
        } => {
            let mut seen = BTreeSet::new();
            if !requested.iter().all(|role| available.contains(role)) {
                Value::Null
            } else {
                let plan: Vec<_> = requested
                    .into_iter()
                    .filter(|role| seen.insert(*role))
                    .map(|role| (role, default_role == Some(role)))
                    .collect();
                json!(plan)
            }
        }
        AssignmentRequest::Default {
            assignments,
            target,
        } => {
            if !assignments.contains(&target) {
                Value::Null
            } else {
                let plan: Vec<_> = assignments.into_iter().map(|id| id == target).collect();
                json!(plan)
            }
        }
    };
    send(output, plan)
}
