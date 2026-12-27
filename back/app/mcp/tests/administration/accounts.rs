use super::*;

pub(super) async fn run(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    peer: i32,
    role: i32,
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
    let code = format!("config_{}", Uuid::new_v4().simple());
    let list = || call("agent_service_list", json!({"agent_id":peer,"search":code}));
    assert_eq!(
        response(list(), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='CONNECTION_EDIT'").bind(role).execute(pool).await?;
    let service:i32=sqlx::query_scalar("INSERT INTO public.services(code,label,description,connection_schema,global_params)
        VALUES($1,'Synthetic account','','{}'::jsonb||$2,$3) RETURNING id")
        .bind(&code).bind(json!({"params":{"login":{"type":"string"},"password":{"type":"password","default":"fixture-private-default"}}}))
        .bind(json!({"login":{"value":"global","forced":true}})).fetch_one(pool).await?;
    let connection:i32=sqlx::query_scalar("INSERT INTO public.connections(service_id,agent_id,active) VALUES($1,$2,false) RETURNING id")
        .bind(service).bind(peer).fetch_one(pool).await?;
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'password','fixture-private-password'),($1,'login','local')")
        .bind(connection).execute(pool).await?;
    let menu = response(list(), StatusCode::OK).await;
    let item = &menu["result"]["structuredContent"]["items"][0];
    assert_eq!(item["service_code"], code, "{menu}");
    assert_eq!(
        item["connection_schema"]["params"]["password"]["default"],
        ""
    );
    assert!(!menu.to_string().contains("fixture-private"));
    let name = "agent_connection_get";
    let args = json!({"agent_id":peer,"service_code":code});
    let details = response(call(name, args.clone()), StatusCode::OK).await;
    let values = &details["result"]["structuredContent"];
    assert_eq!(values["active"], false, "{details}");
    assert_eq!(values["effective_params"]["password"]["configured"], true);
    assert_eq!(values["effective_params"]["login"]["value"], "global");
    assert_eq!(values["local_params"]["login"], "local");
    assert!(!details.to_string().contains("fixture-private"));
    for unauthorized in [
        json!({"agent_id":agent,"service_code":code}),
        json!({"agent_id":peer,"service_code":code,"account_email":"other@example.invalid"}),
    ] {
        assert_eq!(
            response(call(name, unauthorized), StatusCode::OK).await["result"]["isError"],
            true
        );
    }
    for active_only in [false, true] {
        let accounts = response(
            call(
                "agent_connection_list",
                json!({"agent_id":peer,"service_code":code,"active_only":active_only}),
            ),
            StatusCode::OK,
        )
        .await;
        assert_eq!(
            accounts["result"]["structuredContent"]["items"]
                .as_array()
                .unwrap()
                .len(),
            usize::from(!active_only)
        );
    }
    let linked:i32=sqlx::query_scalar("INSERT INTO public.connections(service_id,agent_id,active) SELECT id,$1,false FROM public.services WHERE code='agent' RETURNING id").bind(peer).fetch_one(pool).await?;
    let functions = response(
        call(
            "agent_connection_function_list",
            json!({"agent_id":peer,"service_code":"agent","limit":1}),
        ),
        StatusCode::OK,
    )
    .await;
    let items = &functions["result"]["structuredContent"]["functions"];
    assert_eq!(items[0]["effective"], false, "{functions}");
    assert_eq!(items.as_array().unwrap().len(), 1);
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id IN (SELECT id FROM public.privileges WHERE code='CONNECTION_EDIT')").bind(role).execute(pool).await?;
    assert_eq!(
        response(call(name, args), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("DELETE FROM public.connections WHERE id=ANY($1)")
        .bind(&[linked, connection][..])
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.services WHERE id=$1")
        .bind(service)
        .execute(pool)
        .await?;
    Ok(())
}

pub(super) async fn mutations(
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
    let code = format!("optional_{}", Uuid::new_v4().simple());
    let service:i32=sqlx::query_scalar("INSERT INTO public.services(code,label,description,connection_schema,calendar_config)
        VALUES($1,'Synthetic optional service','',$2,$3) RETURNING id")
        .bind(&code).bind(json!({"params":{"url":{"type":"password"},"label":{"type":"string"},"password":{"type":"password"}}}))
        .bind(json!({"settings":{"source_kind":"ical"},"param_map":{"url":"url","label":"label"}})).fetch_one(pool).await?;
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code IN ('CONNECTION_EDIT','PERMISSION_REVOKE') ON CONFLICT DO NOTHING").bind(role).execute(pool).await?;
    for (name, args) in [
        (
            "agent_connection_create",
            json!({"agent_id":agent,"service_code":code}),
        ),
        (
            "agent_connection_create",
            json!({"agent_id":peer,"service_code":"agent"}),
        ),
        (
            "agent_connection_params_set",
            json!({"agent_id":peer,"service_code":code,"params":{"services.management_scope":"all"}}),
        ),
    ] {
        let refused = response(call(name, args, json!({})), StatusCode::OK).await;
        assert!(
            refused["result"]["_meta"]["galaris.authorization/v1"].is_null(),
            "{refused}"
        );
        assert_eq!(refused["result"]["isError"], true, "{refused}");
    }
    let mut previous = None;
    for (suffix, extra) in [
        ("create", json!({})),
        ("update", json!({"active":true})),
        (
            "params_set",
            json!({"params":{"password":"synthetic-private-account","label":"Synthetic"}}),
        ),
        (
            "function_set",
            json!({"function_name":"calendar_list","state":"disabled"}),
        ),
        ("param_delete", json!({"param_name":"label"})),
        ("delete", json!({})),
    ] {
        let tool = format!("agent_connection_{suffix}");
        let mut args = json!({"agent_id":peer,"service_code":code});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let pending = response(call(&tool, args.clone(), json!({})), StatusCode::OK).await;
        let meta = &pending["result"]["_meta"];
        let control = &meta["galaris.authorization/v1"];
        assert_eq!(control["status"], "pending", "{tool} {pending}");
        let id: Uuid = serde_json::from_value(control["request_id"].clone()).unwrap();
        let approve = || {
            client
                .post(format!("{approvals}/{id}/answer"))
                .bearer_auth(session)
                .json(&json!({"approved":true}))
        };
        if suffix == "params_set" {
            let view = response(
                client.get(format!("{approvals}/{id}")).bearer_auth(session),
                StatusCode::OK,
            )
            .await;
            assert!(view.to_string().contains("password"));
            assert!(!view.to_string().contains("synthetic-private-account"));
        }
        if suffix == "update" {
            // A different row with the same public settings cannot consume
            // an approval for the original account.
            let remove =
                "DELETE FROM public.connections WHERE service_id=$1 AND agent_id=$2 RETURNING id";
            let original: i32 = sqlx::query_scalar(remove)
                .bind(service)
                .bind(peer)
                .fetch_one(pool)
                .await?;
            sqlx::query(
                "INSERT INTO public.connections(service_id,agent_id,active) VALUES($1,$2,false)",
            )
            .bind(service)
            .bind(peer)
            .execute(pool)
            .await?;
            assert!(!approve().send().await.unwrap().status().is_success());
            let _ = sqlx::query_scalar::<_, i32>(remove)
                .bind(service)
                .bind(peer)
                .fetch_one(pool)
                .await?;
            sqlx::query("INSERT INTO public.connections(id,service_id,agent_id,active) VALUES($1,$2,$3,false)").bind(original).bind(service).bind(peer).execute(pool).await?;
        }
        assert_eq!(response(approve(), StatusCode::OK).await["accepted"], true);
        let result = response(call(&tool, args.clone(), meta.clone()), StatusCode::OK).await;
        assert_eq!(result["result"]["isError"], false, "{tool} {result}");
        assert!(!result.to_string().contains("synthetic-private-account"));
        let data = &result["result"]["structuredContent"];
        assert_eq!(data["agent_id"], peer);
        match suffix {
            "create" => assert_eq!(data["active"], false),
            "update" => assert_eq!(data["active"], true),
            "params_set" => {
                assert_eq!(data["local_params"]["label"], "Synthetic");
                assert!(data["local_params"]["password"].is_null());
                assert_eq!(data["effective_params"]["password"]["configured"], true);
            }
            "param_delete" => assert!(data["local_params"].get("label").is_none()),
            "function_set" => assert_eq!(data["effective"], false),
            _ => assert_eq!(data["deleted"], true),
        }
        let replay = response(call(&tool, args.clone(), meta.clone()), StatusCode::OK).await;
        assert_eq!(replay["result"], result["result"], "{tool}");
        if let Some((name, old_args, old_meta)) = previous.take() {
            let stale = response(call(name, old_args, old_meta), StatusCode::OK).await;
            assert_eq!(stale["result"]["isError"], true);
        }
        if suffix == "params_set" {
            previous = Some(("agent_connection_params_set", args, meta.clone()));
        }
        if suffix != "params_set" {
            sqlx::query("DELETE FROM public.service_action_authorizations WHERE id=$1 AND status='completed'").bind(id).execute(pool).await?;
        }
    }
    sqlx::query("DELETE FROM public.service_action_authorizations WHERE agent_id=$1 AND capability_name='agent_connection_params_set' AND status='completed'").bind(agent).execute(pool).await?;
    let delegation:i32=sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='service' RETURNING id")
        .bind(agent).fetch_one(pool).await?;
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'services.management_scope','personal')").bind(delegation).execute(pool).await?;
    let stamp = response(
        call("service_get", json!({"service_code":code}), json!({})),
        StatusCode::OK,
    )
    .await;
    let initial: Value = serde_json::from_str(
        stamp["result"]["structuredContent"]["result"]
            .as_str()
            .expect("Service snapshot"),
    )
    .unwrap();
    // A personal grant can refresh only its own catalogue. Explicit requests
    // are atomic at admission, including mixed or ambiguous selectors.
    for args in [
        json!({}),
        json!({"agent_ids":[]}),
        json!({"agent_ids":[agent, peer]}),
        json!({"agent_ids":[agent], "service_code":"service"}),
    ] {
        let reply = response(call("service_catalog_refresh", args, json!({})), StatusCode::OK).await;
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert!(reply["result"]["_meta"]["galaris.authorization/v1"].is_null());
    }
    for args in [json!({"service_code":"service"}), json!({"agent_ids":[agent,agent]})] {
        let name = "service_catalog_refresh";
        let reply = response(call(name, args.clone(), json!({})), StatusCode::OK).await;
        let meta = &reply["result"]["_meta"];
        let pending = &meta["galaris.authorization/v1"];
        assert_eq!(pending["status"], "pending", "{reply}");
        let id: Uuid = serde_json::from_value(pending["request_id"].clone()).unwrap();
        let decision = client.post(format!("{approvals}/{id}/answer"))
            .bearer_auth(session).json(&json!({"approved":true}));
        assert_eq!(response(decision, StatusCode::OK).await["accepted"], true);
        let done = response(call(name, args.clone(), meta.clone()), StatusCode::OK).await;
        assert_eq!(done["result"]["isError"], false, "{done}");
        let result: Value = serde_json::from_str(done["result"]["structuredContent"]["result"].as_str().unwrap()).unwrap();
        let report = &result["refresh"];
        assert_eq!(report["agents_scanned"], 1, "{result}");
        assert_eq!(report["agents_refreshed"], 1, "{result}");
        assert_eq!(report["complete"], true, "{result}");
        assert_eq!(report["documents_pruned"], 0);
        assert!(report["documents_indexed"].as_u64().unwrap() > 0);
        assert_eq!(report["remaining_agent_ids"], json!([]));
        assert_eq!(report["failed_agent_ids"], json!([]));
        let indexed = || sqlx::query_scalar::<_, String>(
            "SELECT max(last_seen_at)::text FROM public.tool_search_documents",
        ).fetch_one(pool);
        let stamp = indexed().await?;
        assert_eq!(response(call(name, args, meta.clone()), StatusCode::OK).await["result"], done["result"]);
        assert_eq!(indexed().await?, stamp);
        sqlx::query("DELETE FROM service_action_authorizations WHERE id=$1 AND status='completed'")
            .bind(id).execute(pool).await?;
    }
    let mut version = initial["version"].clone();
    for invalid in [
        json!({"agent_id":peer,"service_code":code,"expected_version":version}),
        json!({"agent_id":agent,"service_code":code,"expected_version":"0".repeat(64)}),
    ] {
        let refused = response(
            call("service_connection_create", invalid, json!({})),
            StatusCode::OK,
        )
        .await;
        assert_eq!(refused["result"]["isError"], true, "{refused}");
        assert!(refused["result"]["_meta"]["galaris.authorization/v1"].is_null());
    }
    for (suffix, extra) in [
        ("create", json!({})),
        ("update", json!({"active":true})),
        (
            "params_set",
            json!({"params":{"label":{"value":"Private label"}}}),
        ),
        (
            "function_set",
            json!({"function_name":"calendar_list","state":"disabled"}),
        ),
        ("param_delete", json!({"param_name":"label"})),
        ("delete", json!({})),
    ] {
        let tool = format!("service_connection_{suffix}");
        let mut args = json!({"agent_id":agent,"service_code":code,"expected_version":version});
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let reply = response(call(&tool, args.clone(), json!({})), StatusCode::OK).await;
        let meta = &reply["result"]["_meta"];
        let pending = &meta["galaris.authorization/v1"];
        assert_eq!(pending["status"], "pending", "{tool} {reply}");
        let id: Uuid = serde_json::from_value(pending["request_id"].clone()).unwrap();
        let decision = || {
            client
                .post(format!("{approvals}/{id}/answer"))
                .bearer_auth(session)
                .json(&json!({"approved":true}))
        };
        if suffix == "params_set" {
            let view = response(
                client.get(format!("{approvals}/{id}")).bearer_auth(session),
                StatusCode::OK,
            )
            .await;
            assert!(view.to_string().contains(&code));
            assert!(!view.to_string().contains("Private label"));
            sqlx::query(
                "UPDATE public.connections SET active=false WHERE agent_id=$1 AND service_id=$2",
            )
            .bind(agent)
            .bind(service)
            .execute(pool)
            .await?;
            assert!(!decision().send().await.unwrap().status().is_success());
            sqlx::query(
                "UPDATE public.connections SET active=true WHERE agent_id=$1 AND service_id=$2",
            )
            .bind(agent)
            .bind(service)
            .execute(pool)
            .await?;
        }
        assert_eq!(response(decision(), StatusCode::OK).await["accepted"], true);
        let done = response(call(&tool, args.clone(), meta.clone()), StatusCode::OK).await;
        assert_eq!(done["result"]["isError"], false, "{tool} {done}");
        let data: Value = serde_json::from_str(
            done["result"]["structuredContent"]["result"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(data["persisted"], true);
        match suffix {
            "create" => assert_eq!(data["connection"]["active"], false),
            "update" => assert_eq!(data["connection"]["active"], true),
            "params_set" => {
                assert_eq!(data["connection"]["local_params"]["label"], "Private label")
            }
            "function_set" => assert_eq!(data["function"]["effective_state"], "disabled"),
            "param_delete" => assert!(data["connection"]["local_params"]["label"].is_null()),
            _ => assert_eq!(data["deleted"], true),
        }
        version = data["version"].clone();
        assert_eq!(
            response(call(&tool, args, meta.clone()), StatusCode::OK).await["result"],
            done["result"]
        );
        sqlx::query(
            "DELETE FROM public.service_action_authorizations WHERE id=$1 AND status='completed'",
        )
        .bind(id)
        .execute(pool)
        .await?;
    }
    let stamp = response(
        call("service_get", json!({"service_code":code}), json!({})),
        StatusCode::OK,
    )
    .await;
    let snapshot: Value = serde_json::from_str(
        stamp["result"]["structuredContent"]["result"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let global = |meta: Value| {
        call(
            "service_function_set",
            json!({"service_code":code,"function_name":"calendar_list","state":"disabled","expected_version":snapshot["version"]}),
            meta,
        )
    };
    assert_eq!(
        response(global(json!({})), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("UPDATE public.connection_params SET param_value='all' WHERE connection_id=$1")
        .bind(delegation)
        .execute(pool)
        .await?;
    let added=sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='SERVICE_EDIT' ON CONFLICT DO NOTHING").bind(role).execute(pool).await?.rows_affected();
    let pending = response(global(json!({})), StatusCode::OK).await;
    let meta = &pending["result"]["_meta"];
    let id: Uuid = serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone())
        .expect("global decision");
    assert_eq!(
        response(
            client
                .post(format!("{approvals}/{id}/answer"))
                .bearer_auth(session)
                .json(&json!({"approved":true})),
            StatusCode::OK
        )
        .await["accepted"],
        true
    );
    let done = response(global(meta.clone()), StatusCode::OK).await;
    assert_eq!(done["result"]["isError"], false, "{done}");
    let outcome: Value = serde_json::from_str(
        done["result"]["structuredContent"]["result"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(outcome["global_state"], "disabled");
    assert_eq!(
        response(global(meta.clone()), StatusCode::OK).await["result"],
        done["result"]
    );
    sqlx::query("DELETE FROM public.service_action_authorizations WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await?;
    let patch = |params: Value, meta: Value| {
        call(
            "service_global_params_set",
            json!({"service_code":code,"params":params,"expected_version":outcome["version"]}),
            meta,
        )
    };
    let rejected = response(
        patch(json!({"password":{"value":"literal-secret"}}), json!({})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(rejected["result"]["isError"], true, "{rejected}");
    assert!(rejected["result"]["_meta"]["galaris.authorization/v1"].is_null());
    let params = json!({"label":{"value":"Synthetic default","forced":true}});
    let held = response(patch(params.clone(), json!({})), StatusCode::OK).await;
    let meta = &held["result"]["_meta"];
    let id: Uuid = serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone())
        .expect("global defaults decision");
    assert_eq!(
        response(
            client
                .post(format!("{approvals}/{id}/answer"))
                .bearer_auth(session)
                .json(&json!({"approved":true})),
            StatusCode::OK
        )
        .await["accepted"],
        true
    );
    let result = response(patch(params.clone(), meta.clone()), StatusCode::OK).await;
    assert_eq!(result["result"]["isError"], false, "{result}");
    assert_eq!(
        sqlx::query_scalar::<_, Value>(
            "SELECT global_params->'label' FROM public.services WHERE id=$1"
        )
        .bind(service)
        .fetch_one(pool)
        .await?,
        params["label"]
    );
    assert_eq!(
        response(patch(params, meta.clone()), StatusCode::OK).await["result"],
        result["result"]
    );
    sqlx::query("DELETE FROM public.service_action_authorizations WHERE id=$1")
        .bind(id)
        .execute(pool)
        .await?;
    let local = format!("optional_{}", Uuid::new_v4().simple());
    for denied in [
        json!({"definition":{"label":"Untrusted","code":"galaris"}}),
        json!({"definition":{"label":"Untrusted","code":local,"mcp_config":{"url":"https://example.invalid"}}}),
        json!({"definition":{"label":"Untrusted","code":local,"connection_schema":{"params":{"password":{"type":"password","default":"literal"}}}}}),
    ] {
        let refused = response(call("service_create", denied, json!({})), StatusCode::OK).await;
        assert!(refused["result"]["_meta"]["galaris.authorization/v1"].is_null());
        assert_eq!(refused["result"]["isError"], true, "{refused}");
    }
    let mut stamp = Value::Null;
    for name in ["service_create", "service_update", "service_delete"] {
        let args = match name {
            "service_create" => {
                json!({"definition":{"label":"Local fixture","code":local,"description":"Synthetic","connection_schema":{"params":{"label":{"type":"string","default":"Synthetic default"}}}}})
            }
            "service_update" => {
                json!({"service_code":local,"changes":{"label":"Renamed fixture"},"expected_version":stamp})
            }
            _ => json!({"service_code":local,"expected_version":stamp}),
        };
        let request = response(call(name, args.clone(), json!({})), StatusCode::OK).await;
        let meta = &request["result"]["_meta"];
        assert_eq!(
            meta["galaris.authorization/v1"]["status"], "pending",
            "{name} {request}"
        );
        let id: Uuid =
            serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone()).unwrap();
        assert_eq!(
            response(
                client
                    .post(format!("{approvals}/{id}/answer"))
                    .bearer_auth(session)
                    .json(&json!({"approved":true})),
                StatusCode::OK
            )
            .await["accepted"],
            true
        );
        let done = response(call(name, args.clone(), meta.clone()), StatusCode::OK).await;
        assert_eq!(done["result"]["isError"], false, "{name} {done}");
        let outcome: Value = serde_json::from_str(
            done["result"]["structuredContent"]["result"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(outcome["persisted"], true);
        stamp = outcome["version"].clone();
        assert_eq!(
            response(call(name, args, meta.clone()), StatusCode::OK).await["result"],
            done["result"]
        );
        let label: Option<String> =
            sqlx::query_scalar("SELECT label FROM public.services WHERE code=$1")
                .bind(&local)
                .fetch_optional(pool)
                .await?;
        assert_eq!(
            label.as_deref(),
            match name {
                "service_create" => Some("Local fixture"),
                "service_update" => Some("Renamed fixture"),
                _ => None,
            }
        );
        sqlx::query("DELETE FROM public.service_action_authorizations WHERE id=$1")
            .bind(id)
            .execute(pool)
            .await?;
    }
    super::diagnostics::exercise(pool, client, url, token, agent, peer, session, approvals).await?;
    if added == 1 {
        sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id IN (SELECT id FROM public.privileges WHERE code='SERVICE_EDIT')").bind(role).execute(pool).await?;
    }
    sqlx::query("DELETE FROM public.service_function_state WHERE service_id=$1")
        .bind(service)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.connection_params WHERE connection_id=$1")
        .bind(delegation)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.connections WHERE id=$1")
        .bind(delegation)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id IN (SELECT id FROM public.privileges WHERE code IN ('CONNECTION_EDIT','PERMISSION_REVOKE'))").bind(role).execute(pool).await?;
    sqlx::query("DELETE FROM public.services WHERE id=$1")
        .bind(service)
        .execute(pool)
        .await?;
    Ok(())
}
