#[path = "process/change.rs"]
pub(super) mod change;
use super::*;
pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    peer: i32,
) -> Result<(), sqlx::Error> {
    let call = |name: &str, args: Value| {
        modern(
            client,
            url,
            token,
            "tools/call",
            json!({"name":name,"arguments":args}),
        )
    };
    sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES('galaris','Galaris','','{}'),('process','Process','','{}'),('n8n','n8n','','{}') ON CONFLICT(code) DO NOTHING").execute(pool).await?;
    let account:i32=sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='process' RETURNING id").bind(agent).fetch_one(pool).await?;
    let graph = json!({"nodes":[{"id":"start","kind":"start"},{"id":"end","kind":"end"}],"flows":[{"id":"link","source":"start","target":"end"}]});
    let xml = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:fixture"><process id="demo"><startEvent id="start"/><endEvent id="end"/><sequenceFlow id="link" sourceRef="start" targetRef="end"/></process></definitions>"#;
    for args in [
        json!({"graph":graph,"xml":"invalid","process_ref":"stale-process"}),
        json!({"xml":xml,"process_ref":"demo"}),
    ] {
        let checked = response(call("process_validate", args), StatusCode::OK).await;
        assert_eq!(
            checked["result"]["structuredContent"]["valid"], true,
            "{checked}"
        );
        assert_eq!(
            checked["result"]["structuredContent"]["graph"]["nodes"][0]["id"],
            "start"
        );
    }
    let mut invalid = graph;
    invalid["flows"][0]["target"] = json!("missing");
    assert_eq!(
        response(
            call("process_validate", json!({"graph":invalid})),
            StatusCode::OK
        )
        .await["result"]["isError"],
        true
    );
    let share = Uuid::new_v4();
    let code = format!("fixture_{share}");
    let id:i32=sqlx::query_scalar("WITH config AS(INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'process') RETURNING id)
        INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,code,bpmn_xml,share_id,share_kind)
        SELECT $3,s.id,$2,'Synthetic',$2,'<fixture/>',config.id,'process' FROM config,public.services s WHERE s.code='galaris' RETURNING id")
        .bind(share).bind(&code).bind(peer).fetch_one(pool).await?;
    sqlx::query("INSERT INTO public.process_definition_revisions(id,process_id,revision,bpmn_xml,author_agent_id) VALUES(gen_random_uuid(),$1,1,'<fixture/>',$2)").bind(id).bind(peer).execute(pool).await?;
    let root = Uuid::new_v4();
    let child = Uuid::new_v4();
    for (run, parent) in [(root, None), (child, Some(root))] {
        sqlx::query("INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,callback_token,status,launch_snapshot,raw_snapshot,parent_run_id)
         VALUES($1,$2,$3,'galaris',$4,'private-synthetic-callback','success',$5,$6,$7)")
         .bind(run).bind(id).bind(peer).bind(run.to_string()).bind(json!({"process_label":"Synthetic"})).bind(json!({"private":"private-synthetic-engine"})).bind(parent).execute(pool).await?;
    }
    sqlx::query("INSERT INTO public.process_run_events(run_id,source,event_type,payload) VALUES($1,'native','run.inputs.provenance',$2),($1,'native','finished','{}')")
        .bind(root).bind(json!({"private":"private-synthetic-evidence"})).execute(pool).await?;
    let node = Uuid::new_v4();
    sqlx::query("INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence) VALUES($1,$2,'test-node','one')").bind(node).bind(root).execute(pool).await?;
    sqlx::query("INSERT INTO public.process_node_attempts(id,node_run_id,number,receipt,child_run_id) VALUES(gen_random_uuid(),$1,1,$2,$3)").bind(node).bind(json!({"call":"test","signature":"private-synthetic-signature","arguments":{"value":"private-synthetic-argument"},"authorization":{"continuation":"private-synthetic-control","status":"approved"}})).bind(child).execute(pool).await?;
    sqlx::query("UPDATE public.process_runs SET caller_node_attempt_id=(SELECT id FROM public.process_node_attempts WHERE node_run_id=$1) WHERE id=$2").bind(node).bind(child).execute(pool).await?;
    sqlx::query("INSERT INTO public.llm_calls(id,agent_id,process_run_id,started_at,created_at,updated_at,completed_at,status,
        provider_name,effective_model,requested_model,stream,request_messages,prompt,system_prompt,response_text,
        reasoning,tool_calls,usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,duration)
        VALUES(gen_random_uuid(),$1,$2,'2026-01-03T11:00:00Z',now(),now(),now(),'completed','local','test','test',false,'[]',
        'synthetic supervision','policy','private inspection response','','[]','{}',3,4,7,0,0,0,1.5)").bind(peer).bind(child).execute(pool).await?;
    let metrics = || call("process_run_metrics", json!({"run_id":root}));
    let occurrence = || {
        call(
            "process_run_occurrence",
            json!({"run_id":root,"occurrence_id":node}),
        )
    };
    let children = || call("process_run_children", json!({"run_id":root}));
    let details = || {
        call(
            "process_admin_get_run",
            json!({"run_id":format!("galaris://processes/runs/{root}")}),
        )
    };
    let history = || call("process_history", json!({"process_code":code}));
    let get = || call("process_admin_get", json!({"process_id":id}));
    let engines = || call("process_admin_engines", json!({}));
    for req in [
        history(),
        children(),
        occurrence(),
        metrics(),
        details(),
        get(),
        engines(),
        call("process_admin_list", json!({})),
    ] {
        let denied = response(req, StatusCode::OK).await;
        assert_eq!(denied["result"]["isError"], true, "{denied}");
    }
    sqlx::query("UPDATE public.share_configs SET global_access=1 WHERE id=$1")
        .bind(share)
        .execute(pool)
        .await?;
    let billed = response(metrics(), StatusCode::OK).await;
    let report = &billed["result"]["structuredContent"];
    assert_eq!(report["partial"], false, "{billed}");
    assert_eq!(report["direct"]["calls"], 0);
    assert_eq!(report["inclusive"]["tokens"], 7);
    assert_eq!(
        report["occurrences"][node.to_string()]["inclusive"]["calls"],
        1
    );
    assert!(!billed.to_string().contains("private inspection"));
    let attempt = response(occurrence(), StatusCode::OK).await;
    assert_eq!(
        attempt["result"]["structuredContent"]["attempts"][0]["child_run_id"],
        json!(child),
        "{attempt}"
    );
    assert_eq!(
        attempt["result"]["structuredContent"]["attempts"][0]["receipt"]["authorization"]["status"],
        "approved"
    );
    assert!(!attempt.to_string().contains("private-synthetic"));
    let visible = response(children(), StatusCode::OK).await;
    assert_eq!(
        visible["result"]["structuredContent"]["items"][0]["id"],
        json!(child),
        "{visible}"
    );
    assert_eq!(
        response(details(), StatusCode::OK).await["result"]["isError"],
        true
    );
    let history_result = response(history(), StatusCode::OK).await;
    assert_eq!(
        history_result["result"]["structuredContent"]["items"][0]["author_agent_id"], peer,
        "{history_result}"
    );
    assert!(!history_result.to_string().contains("<fixture/>"));
    sqlx::query("UPDATE public.share_configs SET global_access=0 WHERE id=$1")
        .bind(share)
        .execute(pool)
        .await?;
    assert_eq!(
        response(history(), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'services.management_scope','personal')").bind(account).execute(pool).await?;
    assert_eq!(
        response(get(), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("UPDATE public.connection_params SET param_value='team' WHERE connection_id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    let detail = response(details(), StatusCode::OK).await;
    assert_eq!(
        detail["result"]["structuredContent"]["events"][0]["event_type"], "finished",
        "{detail}"
    );
    assert!(!detail.to_string().contains("private-synthetic"));
    let runs = response(
        call(
            "process_admin_list_runs",
            json!({"agent_id":peer,"workflow_id":code,"status":"success"}),
        ),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        runs["result"]["structuredContent"]["result"]
            .as_array()
            .expect("runs")
            .len(),
        2
    );
    assert!(!runs.to_string().contains("private-synthetic"));
    let warned = response(
        call(
            "process_admin_list_runs",
            json!({"agent_id":peer,"workflow_id":code,"status":"success","legacy_filter":true}),
        ),
        StatusCode::OK,
    ).await;
    let result = &warned["result"];
    assert_eq!(result["structuredContent"], runs["result"]["structuredContent"]);
    assert_eq!(result["_meta"]["fastmcp"]["wrap_result"], true);
    assert_eq!(
        result["_meta"]["galaris.tool-arguments/v1"]["ignored_parameters"],
        json!(["legacy_filter"])
    );
    assert_eq!(result["content"].as_array().unwrap().len(), 2);
    let metadata = response(get(), StatusCode::OK).await;
    assert_eq!(
        metadata["result"]["structuredContent"]["service_code"], "galaris",
        "{metadata}"
    );
    assert!(
        metadata["result"]["structuredContent"]
            .get("bpmn_xml")
            .is_none()
    );
    let list = response(
        call("process_admin_list", json!({"agent_id":peer,"limit":1})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        list["result"]["structuredContent"]["result"][0], metadata["result"]["structuredContent"],
        "{list}"
    );
    assert_eq!(
        response(engines(), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("UPDATE public.connection_params SET param_value='all' WHERE connection_id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    let available = response(engines(), StatusCode::OK).await;
    assert!(
        available["result"]["structuredContent"]["result"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["code"] == "n8n")
    );
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    assert_eq!(
        response(get(), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("DELETE FROM public.llm_calls WHERE process_run_id=$1")
        .bind(child)
        .execute(pool)
        .await?;
    sqlx::query("UPDATE public.process_runs SET caller_node_attempt_id=NULL WHERE id=$1")
        .bind(child)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.process_node_runs WHERE id=$1")
        .bind(node)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.process_run_events WHERE run_id=$1")
        .bind(root)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.process_runs WHERE process_id=$1")
        .bind(id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.process_definitions WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.share_configs WHERE id=$1")
        .bind(share)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.connection_params WHERE connection_id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.connections WHERE id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    Ok(())
}
