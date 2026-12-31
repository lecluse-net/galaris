//! Shared assertions for Work and native conversation journeys through v1.
use super::*;
use crate::app::orchestration::execution::{self, Context, wire};

pub(crate) async fn snapshot(ctx: &Context<'_>, run: Uuid) -> wire::Snapshot {
    let get = wire::Get::try_from(json!({
        "version":1,"type":"get","request_id":Uuid::new_v4(),"execution_id":run
    }))
    .unwrap();
    execution::get(ctx, get).await.unwrap_or_else(|error| {
        panic!(
            "Could not read execution {run}: {}",
            error["problem"]["code"]
        )
    })
}

pub(crate) async fn reconnect_after_restore(
    ctx: &Context<'_>,
    run: Uuid,
    after: Value,
    finished: &wire::Snapshot,
) {
    use futures_util::TryStreamExt;
    let request = wire::Observe::try_from(json!({
        "version":1,"type":"observe","request_id":Uuid::new_v4(),"execution_id":run,"after":after
    }))
    .unwrap();
    let stream = execution::observe(ctx, request).await.unwrap();
    let events: Vec<_> =
        tokio::time::timeout(std::time::Duration::from_secs(5), stream.try_collect())
            .await
            .expect("restored execution must close")
            .unwrap();
    let mut cursors = std::collections::HashSet::new();
    for frame in &events {
        assert_ne!(frame["cursor"], after);
        assert!(cursors.insert(frame["cursor"].as_str().unwrap()));
    }
    let results: Vec<_> = events
        .iter()
        .filter(|frame| frame["event"]["kind"] == "result")
        .map(|frame| &frame["event"])
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["result"]["outcome"], "interrupted");
    assert_ne!(
        results[0]["producer"]["attempt_id"],
        results[1]["producer"]["attempt_id"]
    );
    assert_eq!(results[1]["result"], finished["latest"]["result"]);
    assert_eq!(events.last().unwrap()["cursor"], finished["cursor"]);
    assert_eq!(finished["latest"]["result"]["usage"]["model_calls"], 3);
    // The restored result spans several immutable attempts. A later invoice
    // must not rewrite the conclusion retained by the reconnecting client.
    let corrected = sqlx::query(
        "UPDATE llm_calls c SET cost=cost+1 FROM llm_inference_attempts a
         WHERE a.id=c.inference_attempt_id AND a.inference_id=$1",
    )
    .bind(run)
    .execute(ctx.pool)
    .await
    .unwrap();
    let latest = snapshot(ctx, run).await;
    sqlx::query(
        "UPDATE llm_calls c SET cost=cost-1 FROM llm_inference_attempts a
         WHERE a.id=c.inference_attempt_id AND a.inference_id=$1",
    )
    .bind(run)
    .execute(ctx.pool)
    .await
    .unwrap();
    assert_eq!(corrected.rows_affected(), 1);
    assert_eq!(latest["latest"], finished["latest"]);
}

pub(crate) async fn decide(ctx: &Context<'_>, run: Uuid, wait: Uuid, allow: bool) -> wire::Respond {
    let before = snapshot(ctx, run).await;
    assert!(
        matches!(
            before["status"]["state"].as_str(),
            Some("waiting" | "paused")
        ),
        "{before:?}"
    );
    let waits = before["status"]["waits"].as_array().unwrap();
    assert_eq!(waits.len(), 1);
    assert_eq!(waits[0]["wait_id"], json!(wait));
    assert_eq!(waits[0]["kind"], "approval");
    if waits[0]["operation_id"] != json!(wait) {
        let result = &before["latest"]["result"];
        let effects = result["effects"].as_array().unwrap();
        let pending = effects
            .iter()
            .find(|effect| effect["operation_id"] == waits[0]["operation_id"])
            .unwrap();
        assert_eq!(pending["name"], "team_list");
        // The first Work action requests the default page. The second asks
        // for one row, both after a read and after a committed contact write.
        let expected = if effects.len() == 1 { 50 } else { 1 };
        let summary = waits[0]["summary"].as_str().unwrap();
        assert!(
            summary.ends_with(&format!("offset 0, limit {expected}")),
            "{summary}"
        );
        assert!(!summary.contains("call_directory"));
        assert!(!summary.contains("second_page"));
        assert!(
            result["proposals"]
                .as_array()
                .unwrap()
                .iter()
                .all(|p| p["arguments"] == json!({}))
        );
    }
    let mut body = json!({
        "version":1,"type":"respond","request_id":Uuid::new_v4(),"execution_id":run,
        "expected_revision":before["revision"],"wait_id":wait,
        "answer":{"kind":"approval","decision":if allow {"approve"} else {"deny"}}
    });
    let request = wire::Respond::try_from(body.clone()).unwrap();
    let first = execution::respond(ctx, request.clone()).await.unwrap();
    assert_eq!(first["status"], "accepted");
    let replay = execution::respond(ctx, request.clone()).await.unwrap();
    assert_eq!(Value::from(first), Value::from(replay));
    body["answer"]["decision"] = json!(if allow { "deny" } else { "approve" });
    let conflict = execution::respond(ctx, wire::Respond::try_from(body).unwrap())
        .await
        .unwrap_err();
    assert_eq!(conflict["problem"]["code"], "conflict");
    request
}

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
