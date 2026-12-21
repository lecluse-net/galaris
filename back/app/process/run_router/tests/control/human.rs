use super::*;
use crate::app::process::{execution_plan::Plan, human_requests::batch};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test and local HTTP"]
async fn postgres_process_http_human_requests_wait_retry_answer_and_cancel() {
    let pool = disposable_database().await;
    let marker = Uuid::new_v4().simple().to_string();
    let owner = user(&pool, format!("human-{marker}"), Some("PROCESS_LAUNCH")).await;
    let (agent, definition, _) = seed_definition(&pool, owner.id, &marker).await;
    let xml=r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:g="https://galaris.ai/bpmn/v1">
     <process id="Process" isExecutable="true">
     <extensionElements><g:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"galaris",
      "actors":[{"id":"Reviewer","kind":"human","name":"Synthetic reviewer","user_id":USER}],
      "variables":[{"name":"amount","type":"int","nullable":false,"default":{"type":"int","value":12}},
      {"name":"rate","type":"int","nullable":false,"default":{"type":"int","value":3}}]}</g:workflow></extensionElements>
     <startEvent id="Start"><extensionElements><g:variables>{"inputs":["amount"],"outputs":[]}</g:variables><g:config>{}</g:config></extensionElements></startEvent>
     <userTask id="Check" name="Check"><extensionElements><g:variables>{"inputs":["amount"],"outputs":["amount","rate"]}</g:variables>
     <g:config>{"actor":"Reviewer","prompt":"How much?"}</g:config></extensionElements></userTask>
     <exclusiveGateway id="Gate"><extensionElements><g:variables>{"inputs":["amount"],"outputs":[]}</g:variables>
     <g:config>{"mode":"human","actor":"Reviewer","prompt":"Accept?"}</g:config></extensionElements></exclusiveGateway>
     <endEvent id="Yes"><extensionElements><g:variables>{"inputs":[],"outputs":["amount","rate"]}</g:variables><g:config>{}</g:config></extensionElements></endEvent>
     <endEvent id="No"><extensionElements><g:variables>{"inputs":[],"outputs":[]}</g:variables><g:config>{}</g:config></extensionElements></endEvent>
     <sequenceFlow id="Review" sourceRef="Start" targetRef="Check"/>
     <sequenceFlow id="Submit" sourceRef="Check" targetRef="Gate"/>
     <sequenceFlow id="Positive" sourceRef="Gate" targetRef="Yes"><conditionExpression>decision</conditionExpression></sequenceFlow>
     <sequenceFlow id="Negative" sourceRef="Gate" targetRef="No"/>
     </process></definitions>"#.replace(":USER",&format!(":{}",owner.id));
    let (plan, _) = Plan::compile(&xml).unwrap();
    assert!(plan.is_interactive() && !plan.is_scheduled() && !plan.is_local());
    sqlx::query("UPDATE public.process_definitions SET bpmn_xml=$2 WHERE id=$1")
        .bind(definition)
        .bind(xml)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES('chat','Chat','','{}') ON CONFLICT(code) DO NOTHING")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='chat'")
        .bind(agent).execute(&pool).await.unwrap();
    let server = ControlServer::start(&pool).await;
    let token = owner.token(&server.key);
    let advance = async |run: Uuid| {
        Box::pin(scheduled_worker::step_selected(&pool, None, Some(run)))
            .await
            .unwrap()
    };
    let launch = async || {
        let response = server
            .http
            .post(format!(
                "{}/internal/definitions/realtime-process-{marker}/runs",
                server.root
            ))
            .bearer_auth(&token)
            .json(&json!({"agent_id":agent,"input":{},"idempotency_key":Uuid::new_v4()}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        let run = Uuid::parse_str(response["run_id"].as_str().unwrap()).unwrap();
        for _ in 0..3 {
            assert!(advance(run).await);
        }
        assert!(!advance(run).await);
        run
    };
    let dispatch = async |run: Uuid| {
        let (one, two) = tokio::join!(batch(&pool, Some(run)), batch(&pool, Some(run)));
        one.unwrap();
        two.unwrap();
        let rows: Vec<(Uuid,Uuid,String)>=sqlx::query_as("SELECT i.id,i.room_id::uuid,i.reference
            FROM public.messenger_interactions i JOIN public.process_node_attempts a ON i.id=a.id
            JOIN public.process_node_runs n ON n.id=a.node_run_id WHERE n.run_id=$1 AND i.status='PENDING'
            AND n.context->'human_request_sent'=to_jsonb(a.id)
            AND n.context#>>'{human_request_delivery,sent_at}' IS NOT NULL")
            .bind(run).fetch_all(&pool).await.unwrap();
        assert_eq!(rows.len(), 1);
        rows.into_iter().next().unwrap()
    };
    let run = launch().await;
    batch(&pool, Some(run)).await.unwrap();
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code IN ('CHAT_SEND','CHAT_ACCESS')")
        .bind(owner.role).execute(&pool).await.unwrap();
    let delay = batch(&pool, Some(run)).await.unwrap().unwrap();
    assert!(delay > std::time::Duration::from_secs(1), "retry must remain deferred");
    let pending = sqlx::query(
        "UPDATE public.process_node_runs SET context=context-'human_request_retry_at'
        WHERE run_id=$1 AND status='waiting' AND NOT context ? 'human_request_sent'
            AND (context->>'human_request_retry_at')::timestamptz>clock_timestamp()",
    )
    .bind(run)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(pending.rows_affected(), 1);
    let (_, room, reference) = dispatch(run).await;
    Box::pin(activity::submit(&pool, agent, owner.id, room, reference, json!({"amount":14})))
        .await
        .unwrap();
    assert!(advance(run).await);
    assert!(advance(run).await);
    assert!(!advance(run).await);
    let (gate, gate_room, _) = dispatch(run).await;
    Box::pin(crate::app::chat::exercise_decision(
        &pool, gate_room, gate, owner.id,
    ))
    .await;
    assert!(advance(run).await);
    assert!(advance(run).await);
    let output: Value = sqlx::query_scalar(
        "SELECT output FROM public.process_runs WHERE id=$1 AND status='success'",
    )
    .bind(run)
    .fetch_one(&pool)
    .await
    .unwrap();
    // The reply only changed amount. The omitted output keeps its initial value.
    assert_eq!(output, json!({"amount":{"type":"int","value":14},"rate":{"type":"int","value":3}}));
    let cancelled = launch().await;
    let (id, _, _) = dispatch(cancelled).await;
    server
        .http
        .post(format!("{}/internal/runs/{cancelled}/cancel", server.root))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    // One older page of archived questions has lost its Messenger rows.
    // The following live question must still be withdrawn on the next pass.
    sqlx::query(
        "WITH missing AS (
            SELECT gen_random_uuid() AS question,n FROM generate_series(1,20) n
         ), nodes AS (
            INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,status,context)
            SELECT gen_random_uuid(),$1,'Check','archived-'||n,'cancelled',
              jsonb_build_object('native_human',question,'human_request_sent',question,
                  'human_request_delivery',jsonb_build_object('room_id',gen_random_uuid()))
            FROM missing RETURNING id,context
         )
         INSERT INTO public.process_node_attempts(id,node_run_id,number,status,created_at)
         SELECT (context->>'native_human')::uuid,id,1,'cancelled',now()-interval '1 hour' FROM nodes",
    )
    .bind(cancelled)
    .execute(&pool)
    .await
    .unwrap();
    batch(&pool, Some(cancelled)).await.unwrap();
    let deferred: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.process_node_runs WHERE run_id=$1
           AND (context->>'human_request_retry_at')::timestamptz>now()
           AND context->>'human_request_closed' IS NULL",
    )
    .bind(cancelled)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(deferred, 20);
    batch(&pool, Some(cancelled)).await.unwrap();
    let delay = batch(&pool, Some(cancelled)).await.unwrap().unwrap();
    assert!(delay > std::time::Duration::from_secs(1));
    let closed:bool=sqlx::query_scalar("SELECT i.status='CANCELLED' AND a.status='cancelled' AND n.status='cancelled'
        AND n.context->>'human_request_closed' IS NOT NULL FROM public.messenger_interactions i
        JOIN public.process_node_attempts a ON i.id=a.id JOIN public.process_node_runs n ON n.id=a.node_run_id WHERE i.id=$1")
        .bind(id).fetch_one(&pool).await.unwrap();
    assert!(closed);

    // Historical summaries stay on their node, even when the answer
    // is replayed. A summary is not a typed process data patch.
    let legacy = json!({"graph":{
        "schema_version":"galaris.bpmn/v1","token_semantics":"galaris",
        "actors":[{"id":"Reviewer","kind":"human","name":"Synthetic reviewer","user_id":owner.id}],
        "nodes":[{"id":"Start","kind":"start"},{"id":"Check","kind":"human_task",
            "config":{"actor":"Reviewer","prompt":"Submit a summary"}},{"id":"Done","kind":"end"}],
        "flows":[{"id":"Review","source":"Start","target":"Check"},
            {"id":"Submit","source":"Check","target":"Done"}]
    }});
    let xml = crate::app::process::bpmn_linear_compiler::validation::authoring::prepare("ReviewProcess", &legacy).unwrap();
    sqlx::query("UPDATE public.process_definitions SET bpmn_xml=$2 WHERE id=$1")
        .bind(definition).bind(xml).execute(&pool).await.unwrap();
    let run = launch().await;
    let (id, room, reference) = dispatch(run).await;
    let fields: Value = sqlx::query_scalar("SELECT metadata->'outputs' FROM messenger_interactions WHERE id=$1")
        .bind(id).fetch_one(&pool).await.unwrap();
    assert_eq!(fields, Value::Null);
    let summary = json!({"text":"14"});
    Box::pin(activity::submit(&pool, agent, owner.id, room, reference, summary.clone()))
        .await.unwrap();
    assert!(advance(run).await);
    assert!(advance(run).await);
    let values: (Value, Value, Value) = sqlx::query_as(
        "SELECT n.output,r.data,r.output FROM process_node_runs n JOIN process_runs r ON r.id=n.run_id
         WHERE r.id=$1 AND n.node_key='Check' AND n.status='success' AND r.status='success'",
    ).bind(run).fetch_one(&pool).await.unwrap();
    assert_eq!(values, (summary, json!({}), json!({})));
    server.close().await;
}
