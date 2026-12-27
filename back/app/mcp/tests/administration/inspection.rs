use super::*;

pub(super) async fn run(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    peer: i32,
    role: i32,
    session: &str,
    approvals: &str,
) -> Result<(), sqlx::Error> {
    let call = |name: &str, args: Value, meta: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":name,"arguments":args,"_meta":meta}),
        )
    };
    let account = |code: &str| {
        let code = code.to_owned();
        async move {
            sqlx::query_scalar::<_,i32>("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code=$2 RETURNING id")
        .bind(agent).bind(code).fetch_one(pool).await
        }
    };
    sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES('galaris','Galaris','','{}'),('service','Services','','{}') ON CONFLICT(code) DO NOTHING").execute(pool).await?;
    let built_in = account("galaris").await?;
    let management = account("service").await?;
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'services.management_scope','personal')").bind(management).execute(pool).await?;
    sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state) VALUES($1,'llm_call',true,'ask'),($1,'llm_calls',true,'ask')").bind(built_in).execute(pool).await?;
    let id = Uuid::new_v4();
    let other = Uuid::new_v4();
    for (trace, owner) in [(id, agent), (other, peer)] {
        sqlx::query("INSERT INTO public.llm_calls(id,agent_id,started_at,created_at,updated_at,completed_at,status,
        provider_name,effective_model,requested_model,stream,request_messages,prompt,system_prompt,response_text,
        reasoning,tool_calls,usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,duration)
        VALUES($1,$2,'2026-01-03T11:00:00Z',now(),now(),now(),'completed','local','test','test',false,'[]',
        'synthetic supervision','policy','private inspection response','','[]','{}',0,0,0,0,0,0,0)").bind(trace).bind(owner).execute(pool).await?;
    }
    let trace_args = json!({"llm_call_id":&id.to_string()[..12]});
    let forbidden = response(
        call("llm_call", trace_args.clone(), json!({})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(forbidden["result"]["isError"], true, "{forbidden}");
    assert!(forbidden["result"]["_meta"]["galaris.authorization/v1"].is_null());
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='LLM_CALL_ACCESS'").bind(role).execute(pool).await?;
    sqlx::query(
        "UPDATE public.connection_function_state SET state='enabled' WHERE connection_id=$1",
    )
    .bind(built_in)
    .execute(pool)
    .await?;
    let direct = response(
        call("llm_call", trace_args.clone(), json!({})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(direct["result"]["isError"], false, "{direct}");
    assert!(direct.to_string().contains("private inspection response"));
    sqlx::query("UPDATE public.connection_function_state SET state='ask' WHERE connection_id=$1")
        .bind(built_in)
        .execute(pool)
        .await?;
    let outside = response(
        call("llm_call", json!({"llm_call_id":other}), json!({})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(outside["result"]["isError"], true, "{outside}");
    assert!(outside["result"]["_meta"]["galaris.authorization/v1"].is_null());
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('chat','Chat','','{}') ON CONFLICT(code) DO NOTHING").execute(pool).await?;
    let chat = account("chat").await?;
    let (room, voice, turn) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::query("INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type) VALUES($1,$2,'synthetic-audio','Synthetic audio','direct','audio')").bind(room).bind(chat).execute(pool).await?;
    sqlx::query("INSERT INTO voice_sessions(id,messenger_room_id,status,started_at,finished_at) VALUES($1,$2,'COMPLETED',now(),now())").bind(voice).bind(room).execute(pool).await?;
    sqlx::query("INSERT INTO conversation_rounds(id,room_id,voice_session_id,sequence,status,effective_objective) VALUES($1,$2,$3,1,'COMPLETED','Private voice objective')").bind(turn).bind(room).bind(voice).execute(pool).await?;
    let denied = response(
        call("voice_turn_get", json!({"turn_id":turn}), json!({})),
        StatusCode::OK,
    )
    .await;
    assert!(denied["result"]["_meta"]["galaris.authorization/v1"].is_null());
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='VOICE_HISTORY_ACCESS'").bind(role).execute(pool).await?;
    let round = Uuid::new_v4();
    let lease = Uuid::new_v4();
    sqlx::query("INSERT INTO conversation_rounds(id,room_id,status,lease_token) VALUES($1,$2,'COMPLETED',$3)").bind(round).bind(room).bind(lease).execute(pool).await?;
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='CONVERSATION_ACCESS' ON CONFLICT DO NOTHING").bind(role).execute(pool).await?;
    sqlx::query("UPDATE llm_calls SET conversation_round_id=$1 WHERE id IN ($2,$3)")
        .bind(round)
        .bind(id)
        .bind(other)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('multimedia','Multimedia','','{}') ON CONFLICT(code) DO NOTHING").execute(pool).await?;
    let media = account("multimedia").await?;
    #[cfg(target_os = "linux")]
    crate::app::llm::fixture_catalog::with_catalog_slot(pool, "elevenlabs", async {
        for remember in [false, true] {
            Box::pin(super::generation::exercise(
                pool, client, url, token, agent, role, session, approvals, remember,
            ))
            .await
            .expect("MCP sound generation fixture");
        }
    })
    .await;
    let run = Uuid::new_v4();
    let foreign = Uuid::new_v4();
    sqlx::query("INSERT INTO multimedia_generations(id,agent_id,input,status,callback_token,created_at,updated_at) VALUES($1,$2,'{}','queued','private-callback',now(),now()),($3,$4,'{}','queued','other-callback',now(),now())").bind(run).bind(agent).bind(foreign).bind(peer).execute(pool).await?;
    let denied = response(
        call("multimedia_get_run", json!({"run_id":foreign}), json!({})),
        StatusCode::OK,
    )
    .await;
    assert!(denied["result"]["_meta"]["galaris.authorization/v1"].is_null());
    for (name, args) in [
        ("multimedia_get_run", json!({"run_id":run})),
        ("chat_round_get", json!({"round_id":round})),
        ("voice_turn_get", json!({"turn_id":turn})),
        (
            "llm_calls",
            json!({"date_debut":"2026-01-03T12:00:00+01:00","date_fin":"2026-01-03T11:00:00Z"}),
        ),
        ("llm_call", trace_args),
    ] {
        let pending = response(call(name, args.clone(), json!({})), StatusCode::OK).await;
        let meta = &pending["result"]["_meta"];
        assert!(!pending.to_string().contains("private inspection response"));
        let control = &meta["galaris.authorization/v1"];
        assert_eq!(control["status"], "pending", "{pending}");
        let request: Uuid = serde_json::from_value(control["request_id"].clone()).unwrap();
        let reply = response(
            client
                .post(format!("{approvals}/{request}/answer"))
                .bearer_auth(session)
                .json(&json!({"approved":true,"remember":name == "multimedia_get_run"})),
            StatusCode::OK,
        )
        .await;
        assert_eq!(reply["accepted"], true, "{reply}");
        let completed = response(call(name, args.clone(), meta.clone()), StatusCode::OK).await;
        assert_eq!(completed["result"]["isError"], false, "{completed}");
        if name == "multimedia_get_run" {
            assert_eq!(
                completed["result"]["structuredContent"],
                json!({"generation_id":run,"run_id":run,"status":"queued","output":null,"error":null})
            );
            assert!(!completed.to_string().contains("private-callback"));
            sqlx::query("DELETE FROM service_action_authorizations WHERE id=$1")
                .bind(request)
                .execute(pool)
                .await?;
            sqlx::query("DELETE FROM multimedia_generations WHERE id IN ($1,$2)")
                .bind(run)
                .bind(foreign)
                .execute(pool)
                .await?;
            sqlx::query("DELETE FROM connections WHERE id=$1")
                .bind(media)
                .execute(pool)
                .await?;
            continue;
        }
        if name == "chat_round_get" {
            let payload = &completed["result"]["structuredContent"];
            assert_eq!(payload["round"]["id"], json!(round), "{completed}");
            assert_eq!(payload["llm_calls"].as_array().unwrap().len(), 1);
            assert_eq!(payload["llm_calls"][0]["id"], json!(id));
            assert!(!completed.to_string().contains(&lease.to_string()));
            let replay = response(call(name, args.clone(), meta.clone()), StatusCode::OK).await;
            assert_eq!(replay["result"]["structuredContent"], *payload, "{replay}");
            sqlx::query(
                "UPDATE llm_calls SET conversation_round_id=NULL WHERE conversation_round_id=$1",
            )
            .bind(round)
            .execute(pool)
            .await?;
            let denied = response(call(name, args, meta.clone()), StatusCode::OK).await;
            assert_eq!(denied["result"]["isError"], true, "{denied}");
            assert!(!denied.to_string().contains("private inspection response"));
            sqlx::query("DELETE FROM service_action_authorizations WHERE id=$1")
                .bind(request)
                .execute(pool)
                .await?;
            sqlx::query("DELETE FROM conversation_rounds WHERE id=$1")
                .bind(round)
                .execute(pool)
                .await?;
            continue;
        }
        if name == "voice_turn_get" {
            let data = &completed["result"]["structuredContent"];
            assert_eq!(
                data["turn"]["effective_objective"], "Private voice objective",
                "{completed}"
            );
            assert_eq!(data["session"]["id"], json!(voice));
            assert_eq!(data["agent"]["id"], agent);
            assert_eq!(data["llm_calls"], json!([]));
            sqlx::query("UPDATE conversation_rounds SET effective_objective='Changed' WHERE id=$1")
                .bind(turn)
                .execute(pool)
                .await?;
            let replay = response(call(name, args.clone(), meta.clone()), StatusCode::OK).await;
            assert_eq!(replay["result"]["structuredContent"], *data, "{replay}");
            sqlx::query("UPDATE voice_sessions SET deleted_at=now() WHERE id=$1")
                .bind(voice)
                .execute(pool)
                .await?;
            let denied = response(call(name, args, meta.clone()), StatusCode::OK).await;
            assert_eq!(denied["result"]["isError"], true, "{denied}");
            assert!(!denied.to_string().contains("Private voice objective"));
            sqlx::query("DELETE FROM service_action_authorizations WHERE id=$1")
                .bind(request)
                .execute(pool)
                .await?;
            continue;
        }
        let body: Value = serde_json::from_str(
            completed["result"]["structuredContent"]["result"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        if name == "llm_calls" {
            assert_eq!(body, json!([id]));
            // Another trace enters the same window. Approval only covered the original page.
            sqlx::query("UPDATE public.llm_calls SET agent_id=$1 WHERE id=$2")
                .bind(agent).bind(other).execute(pool).await?;
            let replay = response(call(name, args.clone(), meta.clone()), StatusCode::OK).await;
            assert_eq!(replay["result"]["structuredContent"], completed["result"]["structuredContent"], "{replay}");
            sqlx::query("UPDATE public.llm_calls SET agent_id=$1 WHERE id=$2")
                .bind(peer).bind(other).execute(pool).await?;
        } else {
            assert_eq!(body["response_text"], "private inspection response");
            assert_eq!(body["agent"]["id"], agent);
            sqlx::query("DELETE FROM public.connection_params WHERE connection_id=$1")
                .bind(management)
                .execute(pool)
                .await?;
            let denied = response(call(name, args, meta.clone()), StatusCode::OK).await;
            assert_eq!(denied["result"]["isError"], true, "{denied}");
            assert!(!denied.to_string().contains("private inspection response"));
        }
        sqlx::query("DELETE FROM public.service_action_authorizations WHERE id=$1")
            .bind(request)
            .execute(pool)
            .await?;
    }
    sqlx::query("DELETE FROM conversation_rounds WHERE id=$1")
        .bind(turn)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM voice_sessions WHERE id=$1")
        .bind(voice)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM messenger_rooms WHERE id=$1")
        .bind(room)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM connections WHERE id=$1")
        .bind(chat)
        .execute(pool)
        .await?;
    // The global pattern aggregates another agent's incident too.
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='INCIDENT_ACCESS'").bind(role).execute(pool).await?;
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'services.management_scope','personal')").bind(management).execute(pool).await?;
    sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state) VALUES($1,'incidents_list',true,'enabled'),($1,'incident_get',true,'ask')").bind(built_in).execute(pool).await?;
    let pattern = Uuid::new_v4();
    sqlx::query("INSERT INTO public.failure_patterns(id,fingerprint,kind,category,title,first_seen_at,last_seen_at,occurrence_count)
        VALUES ($1,$2,'llm','timeout','global pattern title',now(),now(),2)").bind(pattern).bind(pattern.to_string()).execute(pool).await?;
    for (trace, owner) in [(id, agent), (other, peer)] {
        sqlx::query("INSERT INTO public.failure_incidents(id,pattern_id,idempotency_key,kind,category,phase,severity,error_type,error_message,occurred_at,agent_id)
            VALUES($1,$2,$3,'llm','timeout','execution','error','TimeoutError','synthetic incident','2026-01-03T11:00:00Z',$4)")
            .bind(trace).bind(pattern).bind(trace.to_string()).bind(owner).execute(pool).await?;
        sqlx::query("INSERT INTO public.failure_incident_traces(incident_id,schema_version,payload,redacted_fields,content_hash,byte_size)
            VALUES($1,'galaris.failure-trace/v1',$2,$3,'hash',16)").bind(trace).bind(json!({"key":"[REDACTED]", "full":"x".repeat(1_048_577)})).bind(json!(["$.key"])).execute(pool).await?;
    }
    let page=response(call("incidents_list",json!({"page_size":501,"occurred_from":"2026-01-03T11:00:00Z","occurred_until":"2026-01-03T11:00:00Z"}),json!({})),StatusCode::OK).await;
    let summary = &page["result"]["structuredContent"];
    assert_eq!(summary["total"], 1, "{page}");
    assert_eq!(summary["items"][0]["id"], json!(id));
    for field in [
        "trace",
        "pattern",
        "pattern_status",
        "pattern_occurrence_count",
    ] {
        assert!(summary["items"][0].get(field).is_none());
    }
    let foreign = response(
        call("incident_get", json!({"incident_id":other}), json!({})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(foreign["result"]["isError"], true, "{foreign}");
    assert!(foreign["result"]["_meta"]["galaris.authorization/v1"].is_null());
    let args = json!({"incident_id":id});
    let pending = response(
        call("incident_get", args.clone(), json!({})),
        StatusCode::OK,
    )
    .await;
    let meta = &pending["result"]["_meta"];
    let ticket: Uuid =
        serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone()).unwrap();
    let reply = response(
        client
            .post(format!("{approvals}/{ticket}/answer"))
            .bearer_auth(session)
            .json(&json!({"approved":true})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(reply["accepted"], true, "{reply}");
    let result = response(call("incident_get", args, meta.clone()), StatusCode::OK).await;
    let body = &result["result"]["structuredContent"];
    assert_eq!(body["trace"]["key"], "[REDACTED]");
    assert_eq!(
        body["trace"]["full"].as_str().map(str::len),
        Some(1_048_577)
    );
    for field in ["pattern", "pattern_status", "pattern_occurrence_count"] {
        assert!(body.get(field).is_none());
    }
    assert!(!result.to_string().contains("global pattern title"));
    sqlx::query("DELETE FROM public.service_action_authorizations WHERE id=$1")
        .bind(ticket)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.failure_incident_traces WHERE incident_id IN ($1,$2)")
        .bind(id)
        .bind(other)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.failure_incidents WHERE pattern_id=$1")
        .bind(pattern)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.failure_patterns WHERE id=$1")
        .bind(pattern)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.connection_params WHERE connection_id=$1")
        .bind(management)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.llm_calls WHERE id IN ($1,$2)")
        .bind(id)
        .bind(other)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.connection_function_state WHERE connection_id=$1")
        .bind(built_in)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.connections WHERE id IN ($1,$2)")
        .bind(built_in)
        .bind(management)
        .execute(pool)
        .await?;
    Ok(())
}
