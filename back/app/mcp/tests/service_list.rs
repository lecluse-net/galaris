use super::*;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL via GALARIS_INFERENCE_TEST_DATABASE_URL"]
async fn postgres_mcp_service_list_rechecks_exact_grant_and_returns_only_catalogue_metadata()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let marker = Uuid::new_v4().simple().to_string();
    let agent_code = format!("svc-mcp-{marker}");
    let token = format!("synthetic-{}", Uuid::new_v4().simple());
    let mut tx = pool.begin().await?;
    crate::app::services::service_catalogue::synchronize_definition(&mut tx).await?;
    let (service, globals, can_disable, schema): (i32, Option<Value>, bool, Value) =
        sqlx::query_as("SELECT id,global_params,can_disable,connection_schema FROM public.services WHERE code='service'")
            .fetch_one(&mut *tx)
            .await?;
    assert!(can_disable);
    assert_eq!(
        schema["params"]["services.management_scope"]["default"],
        "usage"
    );
    sqlx::query("UPDATE public.services SET global_params=$2 WHERE id=$1")
        .bind(service)
        .bind(json!({"services.management_scope":{"value":"all","forced":true}}))
        .execute(&mut *tx)
        .await?;
    let (agent, owner, title): (i32, i32, i32) = sqlx::query_as(
        "WITH owner AS (
            INSERT INTO public.users (email,hashed_password,is_active) VALUES ($1,'synthetic',true) RETURNING id
        ), title AS (
            INSERT INTO public.titles (label,gender) VALUES ('Fixture','N') RETURNING id
        )
        INSERT INTO public.agents (code,user_id,title_id,first_name,last_name,agent_driver)
        SELECT $2,owner.id,title.id,'Fixture','Services','internal' FROM owner,title
        RETURNING id,user_id,title_id",
    ).bind(format!("{agent_code}@example.invalid")).bind(&agent_code).fetch_one(&mut *tx).await?;
    crate::app::services::service_catalogue::synchronize_definition(&mut tx).await?;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.connections WHERE service_id=$1 AND agent_id=$2)",
        )
        .bind(service)
        .bind(agent)
        .fetch_one(&mut *tx)
        .await?
    );
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,active) VALUES ($1,$2,true) RETURNING id",
    ).bind(service).bind(agent).fetch_one(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.agent_mcp_tokens(agent_id,token_encrypted,token_hash,enabled,hidden)
                 VALUES ($1,'unused-synthetic',$2,true,false)",
    )
    .bind(agent)
    .bind(format!("{:x}", Sha256::digest(&token)))
    .execute(&mut *tx)
    .await?;
    let custom_a = format!("synthetic_{marker}_a");
    let custom_b = format!("synthetic_{marker}_b");
    sqlx::query("INSERT INTO public.services (code,label,description,connection_schema,mcp_config,global_params)
                 VALUES ($1,'Example Alpha','SYNTHETIC_HIDDEN_DESCRIPTION','{}',$3,$4),
                        ($2,'Example Beta','SYNTHETIC_HIDDEN_DESCRIPTION','{}',NULL,NULL)")
        .bind(&custom_a).bind(&custom_b)
        .bind(json!({"type":"http","url":"https://synthetic.example.invalid/mcp?token=SYNTHETIC_HIDDEN_URL", "headers":{"Authorization":"SYNTHETIC_HIDDEN_AUTH"}}))
        .bind(json!({"secret":{"value":"SYNTHETIC_HIDDEN_GLOBAL","forced":true}}))
        .execute(&mut *tx).await?;
    tx.commit().await?;

    let (client, base, server) = listener(pool.clone(), None).await;
    let url = format!("{base}/{agent_code}");
    let list = || modern(&client, &url, &token, "tools/list", json!({}));
    let call = |arguments: Value| {
        modern(
            &client,
            &url,
            &token,
            "tools/call",
            json!({"name":"service_list","arguments":arguments}),
        )
    };
    assert!(!has_catalogue(&response(list(), StatusCode::OK).await));
    assert_unavailable(&response(call(json!({})), StatusCode::OK).await);

    set_scope(&pool, connection, "personal").await?;
    assert!(has_catalogue(&response(list(), StatusCode::OK).await));
    let page = response(
        call(json!({"kind":"custom","search":marker,"limit":1})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        catalogue(&page),
        json!({"success":true,"total":2,"offset":0,"limit":1,"items":[
            {"service_code":custom_a,"label":"Example Alpha","integrated":false,"system":false},
        ]})
    );
    assert!(!page.to_string().contains("SYNTHETIC_HIDDEN"));
    let screen = response(
        call(json!({"capability":"mcp","search":marker,"offset":1})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        catalogue(&screen),
        json!({"success":true,"total":1,"offset":1,"limit":50,"items":[]})
    );
    let screen = response(
        call(json!({"kind":"integrated","search":"Services","capability":"mcp"})),
        StatusCode::OK,
    )
    .await;
    assert!(
        catalogue(&screen)["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["service_code"] == "service")
    );
    let large_page = catalogue(&response(call(json!({"limit":501})), StatusCode::OK).await);
    assert_eq!(large_page["limit"], 501);
    assert_eq!(
        large_page["items"].as_array().unwrap().len(),
        large_page["total"].as_u64().unwrap() as usize
    );
    assert_unavailable(&response(call(json!({"limit":0})), StatusCode::OK).await);

    for (scope, allowed) in [
        ("team", true),
        ("all", true),
        ("usage", false),
        ("not-a-scope", false),
    ] {
        set_scope(&pool, connection, scope).await?;
        assert_eq!(
            has_catalogue(&response(list(), StatusCode::OK).await),
            allowed
        );
        let result = response(call(json!({"search":marker})), StatusCode::OK).await;
        if allowed {
            assert_eq!(catalogue(&result)["total"], 2);
        } else {
            assert_unavailable(&result);
        }
    }

    set_scope(&pool, connection, "personal").await?;
    sqlx::query(
        "INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
                 VALUES ($1,'service_get',true,'enabled')",
    )
    .bind(connection)
    .execute(&pool)
    .await?;
    for (state, allowed) in [("ask", false), ("disabled", false), ("enabled", true)] {
        sqlx::query("INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
                     VALUES ($1,'service_list',$2,$3) ON CONFLICT(connection_id,capability_kind,function_name)
                     DO UPDATE SET state=excluded.state,enabled=excluded.enabled")
            .bind(connection).bind(allowed).bind(state).execute(&pool).await?;
        assert_eq!(
            has_catalogue(&response(list(), StatusCode::OK).await),
            allowed
        );
        let result = response(call(json!({"search":marker})), StatusCode::OK).await;
        if allowed {
            assert_eq!(catalogue(&result)["total"], 2);
        } else {
            assert_unavailable(&result);
        }
    }
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await?;
    assert!(!has_catalogue(&response(list(), StatusCode::OK).await));
    assert_unavailable(&response(call(json!({})), StatusCode::OK).await);

    server.abort();
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM public.connections WHERE id=$1")
        .bind(connection)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM public.agents WHERE id=$1")
        .bind(agent)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM public.users WHERE id=$1")
        .bind(owner)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM public.titles WHERE id=$1")
        .bind(title)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM public.services WHERE code IN ($1,$2)")
        .bind(custom_a)
        .bind(custom_b)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE public.services SET global_params=$2 WHERE id=$1")
        .bind(service)
        .bind(globals)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

async fn set_scope(pool: &PgPool, connection: i32, value: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.connection_params (connection_id,param_name,param_value)
                 VALUES ($1,'services.management_scope',$2) ON CONFLICT(connection_id,param_name)
                 DO UPDATE SET param_value=excluded.param_value",
    )
    .bind(connection)
    .bind(value)
    .execute(pool)
    .await?;
    Ok(())
}

fn has_catalogue(reply: &Value) -> bool {
    reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "service_list")
}

fn assert_unavailable(reply: &Value) {
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(
        reply["result"].get("structuredContent").is_none(),
        "{reply}"
    );
}

fn catalogue(reply: &Value) -> Value {
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    serde_json::from_str(
        reply["result"]["structuredContent"]["result"]
            .as_str()
            .unwrap(),
    )
    .unwrap()
}
