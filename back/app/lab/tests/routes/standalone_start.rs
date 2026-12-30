use super::*;
use crate::app::lab::process_campaign::worker::step;

pub(super) async fn exercise(
    pool: &PgPool,
    endpoint: &str,
    agent: i32,
    fixture: Uuid,
    owner: &str,
    previous: &str,
) {
    // Reuse the native Garden definition from the cancellation journey.
    let code = format!("garden-{}", fixture.simple());
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let path = format!("{endpoint}/process-campaigns");
    let submit = async |token: &str, suffix: &str, body: &Value, status: StatusCode| {
        let reply = client
            .post(format!("{path}{suffix}"))
            .bearer_auth(token)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), status);
        serde_json::from_str::<Value>(&reply.text().await.unwrap()).unwrap()
    };
    let inspect = async |id: Uuid| {
        let reply = client
            .get(format!("{path}/{id}"))
            .bearer_auth(owner)
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), StatusCode::OK);
        serde_json::from_str::<Value>(&reply.text().await.unwrap()).unwrap()
    };
    let source = json!({"agent_id":agent,"title":"Campaign fixture","invocation_key":"garden-source",
         "cases":[{"input":{},"expected":{"amount":{"type":"int","value":12}}}]});
    let dataset = submit(owner, "/datasets", &source, StatusCode::CREATED).await;
    let mut body = json!({"agent_id":agent,"code":code,"title":"Garden campaign","invocation_key":"garden-live",
        "dataset_document_id":dataset["dataset_id"]});
    submit(previous, "", &body, StatusCode::FORBIDDEN).await;
    let restricted = format!("lab_{}", fixture.simple());
    sqlx::query(
        "UPDATE share_configs SET global_access=0
         WHERE id=(SELECT share_id FROM process_definitions WHERE code=$1)",
    )
    .bind(&restricted)
    .execute(pool)
    .await
    .unwrap();
    let mut denied = body.clone();
    denied["code"] = json!(restricted);
    submit(owner, "", &denied, StatusCode::FORBIDDEN).await;
    let (a, b) = tokio::join!(
        submit(owner, "", &body, StatusCode::ACCEPTED),
        submit(owner, "", &body, StatusCode::ACCEPTED)
    );
    assert_eq!(a, b);
    assert_eq!(a["mode"], "live");
    assert_eq!(a["total"], 1);
    assert_eq!(a["items"][0]["status"], "queued");
    let id: Uuid = serde_json::from_value(a["id"].clone()).unwrap();
    let (first, second) = tokio::join!(step(pool, id), step(pool, id));
    first.unwrap();
    second.unwrap();
    let admitted = inspect(id).await;
    assert_eq!(admitted["items"][0]["status"], "running", "{admitted}");
    let run: Uuid = serde_json::from_value(admitted["items"][0]["run_id"].clone()).unwrap();
    let versions = async || {
        sqlx::query_as::<_, (String, String)>(
            "SELECT c.xmin::text, t.xmin::text FROM lab_process_campaigns c
             JOIN lab_process_cases t ON t.campaign_id=c.id WHERE c.id=$1 AND t.run_id=$2",
        )
        .bind(id)
        .bind(run)
        .fetch_one(pool)
        .await
        .unwrap()
    };
    let pending = versions().await;
    step(pool, id).await.unwrap();
    assert_eq!(versions().await, pending);
    assert_eq!(inspect(id).await, admitted);
    let finish = async |run: Uuid| {
        for _ in 0..8 {
            if !crate::app::process::advance_lab_run(pool, run).await.unwrap() {
                break;
            }
        }
    };
    finish(run).await;
    step(pool, id).await.unwrap();
    let completed = inspect(id).await;
    assert_eq!(completed["status"], "completed", "{completed}");
    assert_eq!(completed["items"][0]["run_id"], json!(run));
    let evidence = &completed["items"][0]["evidence"];
    assert_eq!(evidence["metrics"]["direct"]["calls"], 0);
    assert_eq!(
        evidence["data_uri"],
        format!("galaris://processes/runs/{run}/data")
    );
    assert_eq!(
        completed["items"][0]["evidence"]["exact_check"], true,
        "{completed}"
    );
    assert_eq!(
        submit(owner, "", &body, StatusCode::ACCEPTED).await,
        completed
    );
    body["mode"] = json!("simulation");
    submit(owner, "", &body, StatusCode::UNPROCESSABLE_ENTITY).await;
    body["invocation_key"] = json!("garden-simulation");
    let simulation = submit(owner, "", &body, StatusCode::ACCEPTED).await;
    let id: Uuid = serde_json::from_value(simulation["id"].clone()).unwrap();
    sqlx::query(
        "UPDATE lab_process_campaigns SET lease_token=gen_random_uuid(),
        lease_until=now()+interval '1 minute' WHERE id=$1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    step(pool, id).await.unwrap();
    assert_eq!(inspect(id).await, simulation);
    sqlx::query(
        "UPDATE lab_process_campaigns SET lease_until=now()-interval '1 minute'
        WHERE id=$1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    step(pool, id).await.unwrap();
    let simulated = inspect(id).await;
    assert_eq!(simulated["status"], "completed", "{simulated}");
    assert_eq!(simulated["items"][0]["status"], "success", "{simulated}");
    assert_eq!(simulated["items"][0]["evidence"]["simulation"], true);
    assert!(simulated["items"][0]["run_id"].is_null());
    assert!(simulated["definition_revision"].is_number());

    // A long-running first case must not delay the receipt for a later one.
    let mut pair = source.clone();
    pair["invocation_key"] = json!("garden-two-source");
    pair["cases"] = json!([source["cases"][0],source["cases"][0]]);
    let dataset = submit(owner, "/datasets", &pair, StatusCode::CREATED).await;
    let mut paired = body.clone();
    paired["dataset_document_id"] = dataset["dataset_id"].clone();
    paired["invocation_key"] = json!("garden-two-runs");
    paired["mode"] = json!("live");
    let started = submit(owner, "", &paired, StatusCode::ACCEPTED).await;
    let id: Uuid = serde_json::from_value(started["id"].clone()).unwrap();
    step(pool, id).await.unwrap();
    step(pool, id).await.unwrap();
    let running = inspect(id).await;
    let first = serde_json::from_value(running["items"][0]["run_id"].clone()).unwrap();
    let second = serde_json::from_value(running["items"][1]["run_id"].clone()).unwrap();
    finish(second).await;
    step(pool, id).await.unwrap();
    let waiting = inspect(id).await;
    assert_eq!(waiting["items"][0]["status"], "running");
    assert_eq!(waiting["items"][1]["status"], "success");
    finish(first).await;
    step(pool, id).await.unwrap();
    assert_eq!(inspect(id).await["status"], "completed");

    // A grant removed after admission cannot authorize another live effect.
    body["mode"] = json!("live");
    body["invocation_key"] = json!("revoked");
    let queued = submit(owner, "", &body, StatusCode::ACCEPTED).await;
    let id: Uuid = serde_json::from_value(queued["id"].clone()).unwrap();
    let grant: (i32, i32) = sqlx::query_as(
        "DELETE FROM role_privileges rp USING assignments a, privileges p, agents g
         WHERE g.id=$1 AND a.user_id=g.user_id AND rp.role_id=a.role_id
           AND rp.privilege_id=p.id AND p.code='PROCESS_LAUNCH'
         RETURNING rp.role_id,rp.privilege_id",
    )
    .bind(agent)
    .fetch_one(pool)
    .await
    .unwrap();
    step(pool, id).await.unwrap();
    let denied = inspect(id).await;
    assert_eq!(denied["status"], "failed");
    assert_eq!(denied["items"][0]["status"], "error");
    assert!(denied["items"][0]["run_id"].is_null());
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) VALUES ($1,$2)")
        .bind(grant.0)
        .bind(grant.1)
        .execute(pool)
        .await
        .unwrap();
    step(pool, id).await.unwrap();
    assert_eq!(inspect(id).await, denied);
}
