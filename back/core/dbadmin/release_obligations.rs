//! Release-owned coverage for historic DbAdmin effects. A caller's prepared
//! upgrade can describe a phase, but cannot prove the absence of other owners.

use serde::{Deserialize, Serialize};

use crate::{native_action, native_data};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inventory {
    version: u8,
    actions: Vec<String>,
    datasets: Vec<String>,
    reconcilers: Vec<String>,
}

#[derive(Serialize)]
pub(crate) struct Audit {
    inventory_version: u8,
    all_compiled: bool,
    missing_actions: Vec<String>,
    missing_datasets: Vec<String>,
    missing_reconcilers: Vec<String>,
    unresolved_dependencies: Option<String>,
}

impl Audit {
    pub(crate) fn startup_data_plan(&self, data: &native_data::Catalogue) -> Result<native_data::Plan, String> {
        // The compatibility-only omissions must not silently survive the
        // release cutover once every owner and every dependency is compiled.
        if self.all_compiled { data.compiled_plan() } else { data.standalone_bootstrap_plan() }
    }

    pub(crate) fn require_native_owners(&self) -> Result<(), String> {
        if self.all_compiled {
            return Ok(());
        }
        Err(format!(
            "native DbAdmin upgrade preparation requires the complete release catalogue ({} missing actions, {} datasets, {} reconcilers; dependency graph {})",
            self.missing_actions.len(), self.missing_datasets.len(), self.missing_reconcilers.len(),
            if self.unresolved_dependencies.is_some() { "incomplete" } else { "complete" },
        ))
    }
}

pub(crate) fn audit(actions: &native_action::Catalogue, data: &native_data::Catalogue) -> Result<Audit, String> {
    let inventory: Inventory = serde_json::from_str(include_str!("release_obligations.json"))
        .map_err(|_| "invalid embedded DbAdmin release obligations")?;
    if inventory.version != 1 || [&inventory.actions, &inventory.datasets, &inventory.reconcilers].iter().any(|keys| {
        keys.is_empty() || keys.iter().any(String::is_empty) || keys.windows(2).any(|pair| pair[0] >= pair[1])
    }) {
        return Err("invalid embedded DbAdmin release obligations".into());
    }
    Ok(audit_inventory(inventory, actions, data))
}

fn audit_inventory(inventory: Inventory, actions: &native_action::Catalogue, data: &native_data::Catalogue) -> Audit {
    let missing_actions: Vec<_> = inventory.actions.into_iter().filter(|key| actions.spec(key).is_err()).collect();
    let missing = |keys: Vec<String>, expected: native_data::Kind| -> Vec<String> {
        keys.into_iter().filter(|key| !data.kind_and_requirement(key).is_some_and(|(kind, _)| kind == expected)).collect()
    };
    let missing_datasets = missing(inventory.datasets, native_data::Kind::Dataset);
    let missing_reconcilers = missing(inventory.reconcilers, native_data::Kind::Reconciler);
    let unresolved_dependencies = data.compiled_plan().err();
    let all_compiled = missing_actions.is_empty() && missing_datasets.is_empty() && missing_reconcilers.is_empty()
        && unresolved_dependencies.is_none();
    Audit { inventory_version: inventory.version, all_compiled, missing_actions, missing_datasets,
        missing_reconcilers, unresolved_dependencies }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inventory() -> Inventory {
        Inventory { version: 1, actions: Vec::new(), datasets: vec!["seed".into()], reconcilers: vec!["repair".into()] }
    }

    #[test]
    fn native_preparation_requires_the_expected_data_owners_and_a_closed_graph() {
        let actions = native_action::Catalogue::default();
        let mut data = native_data::Catalogue::default();
        data.register_dataset("probe", "seed", &[], true, async |_| Ok(Default::default())).unwrap();
        data.register_mixed_reconciler("probe", "repair", &["owner"], true, async |_| Ok(())).unwrap();
        let incomplete = audit_inventory(inventory(), &actions, &data);
        assert!(incomplete.missing_datasets.is_empty() && incomplete.missing_reconcilers.is_empty());
        assert!(incomplete.require_native_owners().is_err());
        assert!(incomplete.startup_data_plan(&data).unwrap().reconcilers.is_empty());
        data.register_reconciler("probe", "owner", &["seed"], true, async |_| Ok(())).unwrap();
        let compiled = audit_inventory(inventory(), &actions, &data);
        assert!(compiled.require_native_owners().is_ok());
        assert_eq!(compiled.startup_data_plan(&data).unwrap().reconcilers, ["owner", "repair"]);
    }
}
