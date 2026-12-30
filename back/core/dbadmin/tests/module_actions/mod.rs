use super::*;
use serde_json::json;

fn column(name: &str) -> serde_json::Value {
    json!({
        "name": name, "data_type": "text", "nullable": true, "default": null,
        "identity": "", "generated": false, "collation": null, "comment": null
    })
}

#[test]
fn recognizes_changes_in_the_initial_schema() {
    let before = serde_json::from_value(json!({
        "tables": {
            "roles": {"persistence": "p", "columns": [column("code")]},
            "old_log": {"persistence": "p", "columns": []}
        },
        "objects": {},
        "enums": {"state": {"values": ["running", "done"], "comment": null}}
    }))
    .unwrap();
    let target = serde_json::from_value(json!({
        "tables": {
            "roles": {"persistence": "p", "columns": [column("marker")]},
            "new_log": {"persistence": "p", "columns": [column("id")]}
        },
        "objects": {},
        "enums": {"state": {"values": ["done", "running"], "comment": null}}
    }))
    .unwrap();
    let required = StagedColumns::from([("roles".into(), "marker".into())]);
    let delta = TransitionSet::new(&before, &target, &required);
    assert!(delta.table_added("new_log"));
    assert!(delta.table_removed("old_log"));
    assert!(delta.column_added("roles", "marker"));
    assert!(delta.column_added("new_log", "id"));
    assert!(delta.column_removed("roles", "code"));
    assert!(delta.requires_backfill("roles", "marker"));
    assert!(!delta.requires_backfill("new_log", "id"));
    assert!(delta.enum_changed("state"));
    assert!(!delta.enum_changed("missing"));
}

fn no_op(_: &mut PgConnection) -> Operation<'_, ()> {
    Box::pin(async { Ok(()) })
}

static FIRST: ModuleReconciler = ModuleReconciler {
    key: "first",
    depends_on: &["dataset"],
    required: true,
    apply: no_op,
};
static NEXT: ModuleReconciler = ModuleReconciler {
    key: "next",
    depends_on: &["first"],
    required: true,
    apply: no_op,
};
static CYCLE: ModuleReconciler = ModuleReconciler {
    key: "cycle",
    depends_on: &["cycle"],
    required: true,
    apply: no_op,
};

#[test]
fn rejects_missing_or_cyclic_reconciler_dependencies() {
    let registered = BTreeMap::from([(NEXT.key, &NEXT), (FIRST.key, &FIRST)]);
    assert!(ordered_reconcilers(registered.clone(), BTreeSet::new()).is_err());
    let ordered = ordered_reconcilers(registered, BTreeSet::from(["dataset"])).unwrap();
    assert_eq!(
        ordered.iter().map(|item| item.key).collect::<Vec<_>>(),
        ["first", "next"]
    );
    assert!(
        ordered_reconcilers(BTreeMap::from([(CYCLE.key, &CYCLE)]), BTreeSet::new()).is_err()
    );
}
