use serde_json::{json, to_value};

use super::*;

fn schema() -> Value {
    json!({"params": {
        "label": {"type": "string"},
        "password": {"type": "password"},
        "interval": {"type": "integer"},
        (MANAGEMENT_SCOPE): {"type": "string", "options": [{"value": "personal"}, {"value": "team"}, {"value": "all"}]},
        (WORK_DELEGATION_SCOPE): {"type": "string", "options": [{"value": "personal"}, {"value": "team"}, {"value": "all"}]}
    }})
}

fn encryption() -> Encryption {
    Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false).unwrap()
}

#[test]
fn global_values_inherit_mask_clear_and_preserve_configured_secrets() {
    let schema = schema();
    let key = encryption();
    let configured = update_globals(
        &schema,
        &GlobalParams::new(),
        BTreeMap::from([
            (
                "label".into(),
                GlobalUpdate {
                    value: Some("Shared name".into()),
                    forced: false,
                    clear: false,
                },
            ),
            (
                "password".into(),
                GlobalUpdate {
                    value: Some("synthetic-password".into()),
                    forced: true,
                    clear: false,
                },
            ),
        ]),
        Some(&key),
    )
    .unwrap();
    let public = to_value(public_globals(&schema, &configured, Some(&key))).unwrap();
    assert_eq!(
        public["password"],
        json!({"value":null,"configured":true,"secret":true,"forced":true})
    );
    assert_eq!(public["label"]["value"], "Shared name");
    assert!(public.get(MANAGEMENT_SCOPE).is_none());
    assert!(public.get(WORK_DELEGATION_SCOPE).is_none());
    assert!(update_globals(
        &schema,
        &configured,
        BTreeMap::from([(WORK_DELEGATION_SCOPE.into(), GlobalUpdate {
            value: Some("all".into()), forced: true, clear: false,
        })]),
        Some(&key),
    ).is_err());
    let stored = effective(Some("local password"), configured.get("password")).unwrap();
    assert_ne!(stored, "synthetic-password");
    assert_eq!(
        reveal(definition(&schema, "password").unwrap(), stored, Some(&key)).unwrap(),
        "synthetic-password"
    );
    assert_eq!(
        effective(Some("Local name"), configured.get("label")),
        Some("Local name")
    );
    assert_eq!(
        effective(Some(""), configured.get("label")),
        Some("Shared name")
    );

    let preserved = update_globals(
        &schema,
        &configured,
        BTreeMap::from([(
            "password".into(),
            GlobalUpdate {
                value: Some(SECRET_MASK.into()),
                forced: false,
                clear: false,
            },
        )]),
        Some(&key),
    )
    .unwrap();
    assert_eq!(effective(None, preserved.get("password")), Some(stored));
    let cleared = update_globals(
        &schema,
        &preserved,
        BTreeMap::from([(
            "password".into(),
            GlobalUpdate {
                value: None,
                forced: true,
                clear: true,
            },
        )]),
        Some(&key),
    )
    .unwrap();
    assert_eq!(effective(None, cleared.get("password")), None);
    assert_eq!(
        to_value(public_globals(&schema, &cleared, Some(&key))).unwrap()["password"]["forced"],
        false
    );
}

#[test]
fn local_batches_reject_bad_inputs_before_persistence_and_redact_legacy_secrets() {
    let schema = schema();
    let key = encryption();
    let globals = GlobalParams::from([(
        "label".into(),
        GlobalParam {
            value: Some("Imposed".into()),
            forced: true,
        },
    )]);
    let before = LocalParams::from([("password".into(), Some(key.encrypt("synthetic local")))]);
    let prepare = |updates, delegated| {
        prepare_local_changes(
            &schema,
            &globals,
            &before,
            updates,
            delegated,
            &[("interval", 1, 8760)],
            Some(&key),
        )
    };
    assert!(
        prepare(
            LocalParams::from([("label".into(), Some("Override".into()))]),
            false
        )
        .is_err()
    );
    assert!(
        prepare(
            LocalParams::from([(MANAGEMENT_SCOPE.into(), Some("all".into()))]),
            false
        )
        .is_err()
    );
    assert!(prepare(LocalParams::from([(WORK_DELEGATION_SCOPE.into(), None)]), false).is_err());
    assert!(
        prepare(
            LocalParams::from([("interval".into(), Some("8761".into()))]),
            false
        )
        .is_err()
    );
    let unicode = prepare(
        LocalParams::from([("interval".into(), Some("٨_٧٦٠".into()))]),
        false,
    )
    .unwrap();
    assert_eq!(unicode["interval"].as_deref(), Some("8760"));
    assert!(
        prepare(
            LocalParams::from([("interval".into(), Some("٨_٧٦١".into()))]),
            false,
        )
        .is_err()
    );
    let mut updates = prepare(
        LocalParams::from([
            ("label".into(), None),
            ("password".into(), Some(SECRET_MASK.into())),
            (MANAGEMENT_SCOPE.into(), Some("team".into())),
            (WORK_DELEGATION_SCOPE.into(), Some("personal".into())),
        ]),
        true,
    )
    .unwrap();
    assert_eq!(updates["password"], before["password"]);
    let password_matches = |value: &str| {
        same_value(
            &schema, "password", before["password"].as_deref(), Some(value), Some(&key),
        )
    };
    assert!(password_matches(&key.encrypt("synthetic local")));
    assert!(!password_matches(&key.encrypt("synthetic replacement")));
    assert!(!password_matches("gAAAAA-damaged"));
    assert!(!same_value(
        &schema, "password", Some("gAAAAA-broken"), Some("gAAAAA-damaged"), Some(&key)
    ));
    assert_eq!(updates[MANAGEMENT_SCOPE].as_deref(), Some("team"));
    assert_eq!(updates[WORK_DELEGATION_SCOPE].as_deref(), Some("personal"));
    updates.insert(
        "removed_from_schema".into(),
        Some(key.encrypt("synthetic historical secret")),
    );
    let (public, configured) = public_locals(&schema, updates, Some(&key));
    assert_eq!(public["password"], None);
    assert_eq!(public["removed_from_schema"], None);
    assert_eq!(
        configured,
        BTreeSet::from(["password".into(), "removed_from_schema".into()])
    );
}
