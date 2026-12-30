use super::*;

#[test]
fn renders_policy_commands_view_triggers_and_builtin_c_locale() {
    for (command, clause) in [
        (PolicyCommand::All, "ALL"),
        (PolicyCommand::Update, "UPDATE"),
        (PolicyCommand::Delete, "DELETE"),
    ] {
        let sql = Policy::new("example", command).statement("example_policy");
        assert!(sql.ends_with(&format!(" AS PERMISSIVE FOR {clause}")), "{sql}");
    }
    let trigger = Trigger::new(
        "example_view",
        TriggerTiming::InsteadOf,
        "INSERT",
        "FOR EACH ROW EXECUTE FUNCTION insert_example()",
    );
    assert!(trigger.statement("on_insert").contains(" INSTEAD OF INSERT ON "));
    assert_eq!(
        Collation::Builtin(BuiltinLocale::C).definition(),
        "(PROVIDER = builtin, LOCALE = E'C')"
    );
}
