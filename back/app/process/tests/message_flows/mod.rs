use super::*;

const START: &str = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
    xmlns:g="https://galaris.ai/bpmn/v1" xmlns:t="urn:fixture:messages"
    targetNamespace="urn:fixture:messages" g:processRef="Receiver">
    <message id="Notice"/>
    <process id="Sender" isExecutable="true">
        <startEvent id="begin"/><sendTask id="send" messageRef="t:Notice"/><endEvent id="sent"/>
        <sequenceFlow id="stage" sourceRef="begin" targetRef="send"/>
        <sequenceFlow id="released" sourceRef="send" targetRef="sent"/>
    </process>
    <process id="Receiver" isExecutable="true">
        <startEvent id="receive"><messageEventDefinition messageRef="t:Notice"/></startEvent>
        <endEvent id="done"/><sequenceFlow id="ack" sourceRef="receive" targetRef="done"/>
    </process>
    <collaboration id="exchange">
        <participant id="orders" processRef="t:Sender"/>
        <participant id="shipping" processRef="t:Receiver"/>
        <messageFlow id="transfer" sourceRef="t:send" targetRef="t:receive" messageRef="t:Notice"/>
    </collaboration>
</definitions>"#;

fn route() -> Value {
    json!({"collaboration":"exchange","flow":"transfer","source_process":"Sender","source_node":"send",
        "target_process":"Receiver","target_node":"receive","message_ref":{"namespace":"urn:fixture:messages","id":"Notice"},
        "source_pool":{"namespace":"urn:fixture:messages","collaboration":"exchange","id":"orders"},
        "target_pool":{"namespace":"urn:fixture:messages","collaboration":"exchange","id":"shipping"}})
}

fn receiver() -> String {
    START.replace(
        r#"<startEvent id="receive"><messageEventDefinition messageRef="t:Notice"/></startEvent>"#,
        r#"<startEvent id="ready"/><receiveTask id="receive" messageRef="t:Notice"/>
           <sequenceFlow id="wait" sourceRef="ready" targetRef="receive"/>"#,
    )
}

#[test]
fn message_flow_requires_exact_qualified_route_and_receiver() {
    let route: Route = serde_json::from_value(route()).unwrap();
    let xml = receiver();
    assert!(route.matches(&xml, None));
    assert!(!route.matches(START, None));
    assert!(!route.matches(&xml.replace("t:receive", "t:done"), None));
    assert!(!route.matches(&xml.replace("t:Notice", "t:Other"), None));
    assert!(!route.matches(&xml.replace("urn:fixture:messages", "urn:other"), None));
    assert!(!route.matches(
        &xml.replace("g:processRef=\"Receiver\"", "g:processRef=\"Sender\""),
        None
    ));
    assert!(!route.matches(&xml, Some(&json!({"id":"orders"}))));
    let xml = xml.replace("</collaboration>", r#"<correlationKey id="order"/></collaboration>"#)
        .replace(r#"<message id="Notice"/>"#,r#"<message id="Notice"/>
        <interface id="api"><operation id="notice"><inMessageRef>t:Notice</inMessageRef></operation></interface>"#)
        .replace(r#"<receiveTask id="receive""#,r#"<receiveTask operationRef="t:notice" id="receive""#);
    assert!(route.matches(&xml, None));
    assert!(!route.matches(&xml.replace("t:notice", "t:unknown"), None));
}

#[cfg(galaris_server)]
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_message_flows_recheck_owners_defer_ambiguity_and_deliver_once()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (agent, target, _) = signal_starts::tests::fixture(&pool, START).await;
    let source:i32=sqlx::query_scalar(
        "WITH config AS(INSERT INTO share_configs(id,resource_kind) VALUES(gen_random_uuid(),'process') RETURNING id)
         INSERT INTO process_definitions(agent_id,owner_user_id,service_id,engine_process_id,label,code,bpmn_xml,share_id,share_kind)
         SELECT d.agent_id,d.owner_user_id,d.service_id,$2,'Synthetic sender',$2,$3,config.id,'process'
         FROM process_definitions d CROSS JOIN config WHERE d.id=$1 RETURNING id"
    ).bind(target).bind(format!("sender-{}",Uuid::new_v4())).bind(START.replace("g:processRef=\"Receiver\"","g:processRef=\"Sender\"")).fetch_one(&pool).await?;
    let emit = async |start: bool| {
        let mut path = route();
        if start {
            path["instantiates"] = json!(true);
        }
        sqlx::query_scalar::<_,Uuid>(
            "WITH r AS (INSERT INTO process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token,status)
               VALUES(gen_random_uuid(),$1,$2,'galaris',gen_random_uuid()::text,'fixture','success') RETURNING id),
             n AS (INSERT INTO process_node_runs(id,run_id,node_key,occurrence,status)
               SELECT gen_random_uuid(),id,'send','send','success' FROM r RETURNING id)
             INSERT INTO process_message_dispatches(id,source_occurrence_id,flow_key,route,correlation)
               SELECT gen_random_uuid(),id,'transfer',$3,'order' FROM n RETURNING id"
        ).bind(source).bind(agent).bind(path).fetch_one(&pool).await
    };
    let wait = async || {
        sqlx::query_as::<_,(Uuid,Uuid)>(
            "WITH r AS (INSERT INTO process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token,status,launch_snapshot)
               VALUES(gen_random_uuid(),$1,$2,'galaris',gen_random_uuid()::text,'fixture','waiting',$3) RETURNING id)
             INSERT INTO process_node_runs(id,run_id,node_key,occurrence,status,context)
               SELECT gen_random_uuid(),id,'receive','receive','waiting',$4 FROM r RETURNING run_id,id"
        ).bind(target).bind(agent).bind(json!({"definition":{"xml":receiver()}}))
         .bind(json!({"pending_waits":[{"node_key":"receive","message_ref":route()["message_ref"],"correlation":"order"}]}))
         .fetch_one(&pool).await
    };
    let dispatch = emit(false).await?;
    let (run, occurrence) = wait().await?;
    let (other, _) = wait().await?;
    assert!(attempt(&pool, Some(dispatch)).await?);
    assert!(!attempt(&pool, Some(dispatch)).await?);
    sqlx::query("UPDATE process_runs SET status='cancelled' WHERE id=$1")
        .bind(other)
        .execute(&pool)
        .await?;
    let retry = async || {
        sqlx::query("UPDATE process_message_dispatches SET available_at=now() WHERE id=$1")
            .bind(dispatch)
            .execute(&pool)
            .await
    };
    sqlx::query("UPDATE process_definitions SET agent_id=NULL,owner_user_id=NULL WHERE id=$1")
        .bind(source)
        .execute(&pool)
        .await?;
    retry().await?;
    assert!(attempt(&pool, Some(dispatch)).await?);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT attempts=2 AND delivered_at IS NULL
        AND available_at>now() FROM process_message_dispatches WHERE id=$1"
        )
        .bind(dispatch)
        .fetch_one(&pool)
        .await?
    );
    sqlx::query(
        "UPDATE process_definitions s SET agent_id=d.agent_id,owner_user_id=d.owner_user_id
        FROM process_definitions d WHERE s.id=$1 AND d.id=$2",
    )
    .bind(source)
    .bind(target)
    .execute(&pool)
    .await?;
    retry().await?;
    let (a, b) = tokio::join!(
        Box::pin(attempt(&pool, Some(dispatch))),
        Box::pin(attempt(&pool, Some(dispatch)))
    );
    assert_ne!(a?, b?);
    assert!(sqlx::query_scalar::<_,bool>("SELECT d.delivered_at IS NOT NULL AND d.target_occurrence_id=$2
        AND d.target_run_id IS NULL AND n.context#>>'{wake_receipt,event,event_id}'=d.id::text
        AND (SELECT count(*) FROM process_run_events WHERE run_id=$3 AND event_type='run.signal.received')=1
        FROM process_message_dispatches d JOIN process_node_runs n ON n.id=$2 WHERE d.id=$1")
        .bind(dispatch).bind(occurrence).bind(run).fetch_one(&pool).await?);
    let start = emit(true).await?;
    let payload = json!({"type":"int","value":42});
    sqlx::query("UPDATE process_message_dispatches SET payload=$2 WHERE id=$1")
        .bind(start)
        .bind(&payload)
        .execute(&pool)
        .await?;
    assert!(attempt(&pool, Some(start)).await?);
    assert!(!attempt(&pool, Some(start)).await?);
    let launched: Uuid =
        sqlx::query_scalar("SELECT target_run_id FROM process_message_dispatches WHERE id=$1")
            .bind(start)
            .fetch_one(&pool)
            .await?;
    for _ in 0..3 {
        assert!(super::super::scheduled_worker::step_selected(&pool, None, Some(launched)).await?);
    }
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM process_message_dispatches d
        JOIN process_runs r ON r.id=d.target_run_id WHERE d.id=$1 AND d.delivered_at IS NOT NULL
        AND r.status='success' AND r.process_id=$2 AND r.idempotency_key='bpmn-message:'||d.id::text
        AND r.launch_snapshot#>>'{start_message,event_id}'=d.id::text AND r.launch_snapshot#>'{start_message,payload}'=d.payload)"
        )
        .bind(start)
        .bind(target)
        .fetch_one(&pool)
        .await?
    );
    Ok(())
}
