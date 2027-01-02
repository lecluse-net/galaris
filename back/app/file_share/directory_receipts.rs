//! Authorization of sealed File Sharing observations. A character window may
//! cut through any field, so keep the identities of protected references next
//! to the receipt, outside the page sent to the model.
use super::{
    agent_directory, goal_directory, process_directory, resource_directory, skill_directory,
};
use crate::app::{inference::contracts::InferenceError, file_share::providers::project};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;
type Result<T> = std::result::Result<T, InferenceError>;
const DENIED: InferenceError = InferenceError::Forbidden;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum References {
    Task(project::resources::Observation),
    Round(super::round_requests::RoundReferences),
    ParentGoal(Uuid),
    ProcessSources(Uuid, Vec<String>),
}

impl References {
    pub(crate) async fn authorize(&self, tx: &mut Tx<'_>, agent: i32) -> Result<()> {
        match self {
            Self::Task(scope) => scope.authorize(tx, agent, "get", None).await,
            Self::Round(scope) => Box::pin(super::round_requests::authorize_file(scope, tx, agent)).await,
            Self::ParentGoal(id) => {
                crate::app::file_share::providers::goal::resources::authorize_parent(tx, agent, *id).await
            }
            Self::ProcessSources(run, references) => {
                Box::pin(
                    crate::app::process::resources::provenance::authorize_sources(
                        tx, agent, *run, references,
                    ),
                )
                .await.map_err(Into::into)
            }
        }
    }
}

pub(crate) async fn authorize(
    tx: &mut Tx<'_>,
    agent: i32,
    name: &str,
    uri: &str,
    page: &Value,
) -> Result<()> {
    if page["uri"] != uri
        && !(name == "file_info" && page["uri"].as_str()
            .is_some_and(|returned| resource_directory::same_target(uri, returned)))
    {
        return Err(DENIED);
    }
    let listing = matches!(name, "file_list" | "file_search");
    let entries: Vec<&str> = match name {
        "file_read" | "file_info" => vec![uri],
        "file_list" | "file_search" => {
            let search = name == "file_search";
            let field = if search { "hits" } else { "entries" };
            page[field]
                .as_array()
                .ok_or(DENIED)?
                .iter()
                .map(|item| {
                    let resource = if search { &item["resource"] } else { item };
                    resource["uri"].as_str().ok_or(DENIED)
                })
                .collect::<Result<_>>()?
        }
        _ => return Err(DENIED),
    };
    // A root search covers several domains. Never infer the account from a
    // file name, an excerpt, the current page position or a cursor.
    let mut resources = Vec::new();
    let mut agents = Vec::new();
    let mut goals = Vec::new();
    let mut processes = Vec::new();
    let mut skills = Vec::new();
    for entry in entries {
        if resource_directory::handles(entry) {
            resources.push(entry);
        } else if goal_directory::handles(entry) {
            goals.push(entry);
        } else if process_directory::handles(entry) {
            processes.push(entry);
        } else if entry.starts_with("galaris://agent/") {
            agents.push(entry);
        } else if entry.starts_with("galaris://skill/") {
            skills.push(entry);
        } else {
            return Err(DENIED);
        }
    }
    if !resources.is_empty() {
        Box::pin(resource_directory::authorize_observation(
            tx, agent, &resources, listing,
        ))
        .await?;
    }
    if !agents.is_empty() {
        agent_directory::authorize_observation(tx, agent, &agents).await?;
    }
    if !goals.is_empty() || goal_directory::handles(uri) {
        goal_directory::authorize_observation(tx, agent, uri, &goals, listing).await?;
    }
    if !processes.is_empty() || process_directory::handles(uri) {
        Box::pin(process_directory::authorize_observation(
            tx, agent, uri, &processes, listing,
        ))
        .await?;
    }
    if !skills.is_empty() || uri.starts_with("galaris://skill/") {
        skill_directory::authorize_observation(tx, agent, uri, &skills).await?;
    }
    Ok(())
}
