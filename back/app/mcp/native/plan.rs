//! Publish account snapshots for the planner. The planner receives only
//! names. Every leaf rebinds every operation against these private records.
use super::*;
use std::collections::BTreeMap;

pub(crate) async fn plan_catalogue(
    tx: &mut Tx<'_>,
    agent: i32,
) -> Result<BTreeMap<String, Value>, InferenceError> {
    let mut tools = BTreeMap::new();
    for tool in Tool::ALL
        .into_iter()
        .chain([Tool::SearchWeb])
        .chain(sources::Read::ALL.map(Tool::Source))
    {
        let permit = match tool {
            Tool::Directory(read) => team_directory::authorize_read(tx, agent, read)
                .await
                .map(|p| serde_json::json!(p)),
            Tool::Source(read)
                if sources::packaged(agent).is_some()
                    && matches!(read.name(), "file_list" | "file_info" | "file_read") =>
            {
                read.admit(tx, agent).await.map(|p| serde_json::json!(p))
            }
            Tool::SearchWeb => caps::search::enabled(tx, agent)
                .await
                .map(|p| serde_json::json!(p)),
            Tool::CreateFile => caps::file_creation(tx, agent)
                .await
                .map(|p| serde_json::json!(p)),
            _ => continue,
        };
        match permit {
            Ok(binding) => {
                tools.insert(tool.name().to_owned(), binding);
            }
            Err(InferenceError::Forbidden | InferenceError::Unavailable(_)) => (),
            Err(err) => return Err(err),
        }
    }
    Ok(tools)
}

impl Access {
    pub(super) fn allows(&self, tool: Tool) -> bool {
        if self.service_skill.is_some() {
            return !self.activity && !self.review && self.leaf.is_none()
                && matches!(tool, Tool::SearchWeb | Tool::CreateFile);
        }
        if self.review {return !self.activity && self.leaf.is_none() && matches!(tool, Tool::Review(_)|Tool::Services|Tool::Package(packages::Read::List))}
        if matches!(tool,Tool::Review(_)){return false}
        if self.activity {return matches!(tool, Tool::ProcessComplete|Tool::ProcessQuestion)}
        let Some(leaf) = &self.leaf else { return true };
        match tool {
            Tool::WorkGet | Tool::WorkUpdate => leaf.tracked,
            Tool::Directory(_) | Tool::Source(_) | Tool::CreateFile | Tool::SearchWeb => {
                leaf.tools.contains_key(tool.name())
            }
            _ => false,
        }
    }

    pub(super) fn verify_permit(
        &self,
        definition: &Definition,
        permit: &Permit,
    ) -> Result<(), InferenceError> {
        let Some(leaf) = &self.leaf else {
            return Ok(());
        };
        let binding = match permit {
            Permit::WorkGet | Permit::WorkUpdate if leaf.tracked => return Ok(()),
            Permit::Directory(_, account) => serde_json::json!(account),
            Permit::Source(_, accounts) => serde_json::json!(accounts),
            Permit::CreateFile | Permit::SearchWeb => {
                serde_json::json!([definition.binding.service, definition.binding.connection])
            }
            _ => return Err(InferenceError::Forbidden),
        };
        if leaf.tools.get(&definition.name) != Some(&binding) {
            return Err(InferenceError::Forbidden);
        }
        Ok(())
    }
}

/// Only one Data inventory is part of the grant on a discovery leaf. A
/// reply, a tool call ID, and content originating in a document do not
/// authorize a second creation or change the owning Work.
pub(super) async fn inventory_creation(
    tx: &mut Tx<'_>,
    root: Uuid,
    leaf: Uuid,
    call: &EffectCall,
) -> Result<bool, InferenceError> {
    use crate::app::dispatch::plan::collection::Inventory;
    let args = &call.arguments;
    if args.get("path").and_then(Value::as_str) != Some("data://")
        || args.get("encoding").is_some_and(|v| v != "utf-8")
        || args
            .get("content")
            .and_then(Value::as_str)
            .and_then(|text| Inventory::parse(text, root))
            .is_none()
    {
        return Ok(false);
    }
    sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.work w
        JOIN public.work discovery ON discovery.parent_id=w.id
        WHERE w.id=$1 AND w.status='PLAN' AND w.paused AND w.plan ? 'collection'
          AND w.plan->'cursor'='0' AND discovery.id=$2 AND discovery.data->'plan_step'='0'
          AND NOT EXISTS(SELECT FROM jsonb_array_elements(w.data#>'{working_set,resources}') item
           WHERE item->'producer_work_id'=to_jsonb(discovery.id) AND item#>>'{metadata,last_operation}'='file_create'))")
        .bind(root).bind(leaf).fetch_one(&mut **tx).await.map_err(|_|InferenceError::Storage)
}
