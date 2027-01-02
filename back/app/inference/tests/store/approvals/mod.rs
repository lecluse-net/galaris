use super::*;

#[test]
fn a_decision_is_distinct_from_a_completed_effect() {
    let operation = Uuid::new_v4();
    let approval = Uuid::new_v4();

    for (state, outcome) in [
        ("pending", "pending_approval"),
        ("approved", "not_dispatched"),
        ("denied", "rejected"),
        ("outcome_unknown", "unknown"),
    ] {
        let mut projection = Evidence::default();
        projection.approval(Approval {
            id: approval,
            operation,
            name: "project_create".into(),
            status: state.into(),
            remember: false,
            expires_at: None,
            reviewer: 1,
            summary: "project_create · project #1".into(),
        });
        let effect = &projection.effects[0];
        assert_eq!(effect["status"], outcome);
        assert!(effect.get("receipt_ref").is_none());
        assert_eq!(
            effect["proposal_id"],
            projection.proposals[0]["proposal_id"]
        );
        assert_eq!(effect["operation_id"], json!(operation));
        if state == "pending" {
            assert_eq!(projection.waits[0]["wait_id"], json!(approval));
        } else if state == "outcome_unknown" {
            assert_eq!(projection.waits[0]["kind"], "reconciliation");
        } else {
            assert!(projection.waits.is_empty());
        }
    }
}
