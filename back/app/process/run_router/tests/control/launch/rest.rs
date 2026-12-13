use super::*;
use crate::app::process::rest_activities;
use std::sync::atomic::{AtomicUsize, Ordering};

const XML: &str = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:g="https://galaris.ai/bpmn/v1">
<process id="Process" isExecutable="true">
<extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"galaris",
"variables":[{"name":"method","type":"string","nullable":false}]}</g:workflow></extensionElements>
<startEvent id="Start"/>
<serviceTask id="Rest"><extensionElements><g:variables>{"outputs":["method"]}</g:variables>
<g:config>{"activity_kind":"rest","service_code":"fixture","request":{"method":"POST","path":"synthetic"},
"external_output":{"method":{"$expr":"result.body.method"}}}</g:config></extensionElements></serviceTask>
<endEvent id="End"><extensionElements><g:variables>{"outputs":["method"]}</g:variables><g:config>{}</g:config></extensionElements></endEvent>
<sequenceFlow id="First" sourceRef="Start" targetRef="Rest"/>
<sequenceFlow id="Next" sourceRef="Rest" targetRef="End"/>
</process></definitions>"#;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_http_launch_rest_sends_once_and_replays_terminal_receipt()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = disposable_database().await;
    let marker = Uuid::new_v4().simple().to_string();
    let owner = user(
        &pool,
        format!("rest-owner-{marker}"),
        Some("PROCESS_LAUNCH"),
    )
    .await;
    let denied = user(&pool, format!("rest-read-{marker}"), Some("PROCESS_READ")).await;
    let (agent, definition, _) = seed_definition(&pool, owner.id, &marker).await;
    let hits = Arc::new(AtomicUsize::new(0));
    let observed = hits.clone();
    let service = axum::Router::new().route(
        "/synthetic",
        axum::routing::post(move || async move {
            observed.fetch_add(1, Ordering::SeqCst);
            axum::Json(json!({"method":"POST"}))
        }),
    );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(socket, service).await.unwrap() });
    let code = format!("rest_{marker}");
    let xml = XML.replace("fixture", &code);
    let browser = ControlServer::start(&pool).await;
    let endpoint = format!(
        "{}/internal/definitions/realtime-process-{marker}/runs",
        browser.root
    );
    let launch =
        json!({"agent_id":agent,"idempotency_key":"rest-example","start_event_id":"Start"});
    let send = |user: &User| {
        browser
            .http
            .post(&endpoint)
            .bearer_auth(user.token(&browser.key))
            .json(&launch)
            .send()
    };
    let install = async |source: &str| {
        sqlx::query("UPDATE process_definitions SET bpmn_xml=$2 WHERE id=$1")
            .bind(definition)
            .bind(source)
            .execute(&pool)
            .await
            .unwrap();
    };
    install(&xml).await;
    assert_eq!(send(&denied).await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(send(&owner).await?.status(), StatusCode::FORBIDDEN);
    sqlx::query("WITH s AS (
        INSERT INTO services(code,label,description,connection_schema,rest_config)
        VALUES($1,$1,'','{}',$2) RETURNING id)
        INSERT INTO connections(service_id,agent_id,active,singleton_key) SELECT id,$3,true,NULL FROM s")
        .bind(&code).bind(json!({"base_url":base})).bind(agent).execute(&pool).await?;
    for bad in [
        xml.replace("isExecutable=\"true\"", "isExecutable=\"false\""),
        xml.replace("result.body.method", "unsupported()"),
        xml.replace("\"POST\"", "\"UNSUPPORTED\""),
        xml.replace(
            "\"activity_kind\"",
            "\"preprocess\":\"pass\",\"activity_kind\"",
        ),
    ] {
        install(&bad).await;
        let reply = send(&owner).await?;
        assert_eq!(
            reply.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{}",
            reply.text().await?
        );
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM process_runs WHERE process_id=$1")
            .bind(definition)
            .fetch_one(&pool)
            .await?,
        0
    );
    install(&xml).await;
    let (a, b) = tokio::join!(send(&owner), send(&owner));
    let a = a?.error_for_status()?.json::<Value>().await?;
    let b = b?.error_for_status()?.json::<Value>().await?;
    assert_eq!(a["run_id"], b["run_id"]);
    assert_ne!(a["deduplicated"], b["deduplicated"]);
    let run = Uuid::parse_str(a["run_id"].as_str().unwrap())?;
    let (attempt,receipt):(Uuid,Value)=sqlx::query_as(
        "SELECT a.id,a.receipt FROM process_node_attempts a JOIN process_node_runs n ON n.id=a.node_run_id
        WHERE n.run_id=$1 AND n.node_key='Rest' AND n.status='waiting' AND a.status='rest_ready'")
        .bind(run).fetch_one(&pool).await?;
    assert_eq!(
        receipt,
        json!({"request":{"method":"POST","path":"synthetic"}})
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    install(&xml.replace("synthetic", "changed")).await;
    let (a, b) = tokio::join!(
        rest_activities::step(&pool, attempt, None),
        rest_activities::step(&pool, attempt, None)
    );
    a?;
    b?;
    for _ in 0..2 {
        rest_activities::step(&pool, attempt, None).await?;
    }
    let output: Value =
        sqlx::query_scalar("SELECT output FROM process_runs WHERE id=$1 AND status='success'")
            .bind(run)
            .fetch_one(&pool)
            .await?;
    assert_eq!(output["method"], json!({"type":"string","value":"POST"}));
    let replay = send(&owner)
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(replay["run_id"], run.to_string());
    assert_eq!(replay["status"], "success");
    assert_eq!(replay["deduplicated"], true);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    server.abort();
    Ok(())
}
