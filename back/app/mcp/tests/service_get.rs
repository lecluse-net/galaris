use super::*;

const NAME: &str = "service_get";

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL via GALARIS_INFERENCE_TEST_DATABASE_URL"]
async fn postgres_mcp_service_get_redacts_definitions_and_rechecks_its_own_grant()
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
    let code = format!("service-get-{marker}");
    let http = format!("synthetic_http_{marker}");
    let stdio = format!("synthetic_stdio_{marker}");
    let token = format!("synthetic-{}", Uuid::new_v4().simple());
    let mut tx = pool.begin().await?;
    crate::app::services::service_catalogue::synchronize_definition(&mut tx).await?;
    let admin: i32 = sqlx::query_scalar("SELECT id FROM public.services WHERE code='service'")
        .fetch_one(&mut *tx)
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
    ).bind(format!("{code}@example.invalid")).bind(&code).fetch_one(&mut *tx).await?;
    let grant: i32 = sqlx::query_scalar("INSERT INTO public.connections (service_id,agent_id,active) VALUES ($1,$2,true) RETURNING id")
        .bind(admin).bind(agent).fetch_one(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.agent_mcp_tokens(agent_id,token_encrypted,token_hash,enabled,hidden)
                 VALUES ($1,'unused-synthetic',$2,true,false)",
    )
    .bind(agent)
    .bind(format!("{:x}", Sha256::digest(token.as_bytes())))
    .execute(&mut *tx)
    .await?;
    let http_id: i32 = sqlx::query_scalar(
        "INSERT INTO public.services (code,label,description,connection_schema,mcp_config,rest_config,file_share_config,listener_config,global_params)
         VALUES($1,'Read-only fixture','Synthetic settings',$2,$3,$4,$5,$6,$7) RETURNING id",
    ).bind(&http)
     .bind(json!({"params":{"region":{"type":"string","default":"north"},"token":{"type":"password","default":"PRIVATE_PASSWORD_DEFAULT"}}}))
     .bind(json!({"type":"http","url":"https://PRIVATE_USER:PRIVATE_PASSWORD@fixture.example.invalid/mcp?token=PRIVATE_QUERY#PRIVATE_FRAGMENT",
                  "headers":{"Authorization":"PRIVATE_HEADER","X-Region":"${connection:region}"},
                  "auth":{"type":"bearer","param":"token","token_static":"PRIVATE_STATIC"}}))
     .bind(json!({"base_url":"https://fixture.example.invalid/api?secret=PRIVATE_REST"}))
     .bind(json!({"service":option_env!("WEB_DAV_PROTOCOL").expect("WebDAV fixture"),"base_url":"https://fixture.example.invalid/files?secret=PRIVATE_FILES"}))
     .bind(json!({"url":"https://fixture.example.invalid/webhook?secret=PRIVATE_LISTENER","token":"PRIVATE_LISTENER_TOKEN"}))
     .bind(json!({"token":{"value":"PRIVATE_GLOBAL","forced":true},"region":{"value":"south","forced":false}}))
     .fetch_one(&mut *tx).await?;
    let target: i32 = sqlx::query_scalar("INSERT INTO public.connections (service_id,agent_id,active) VALUES ($1,$2,true) RETURNING id")
        .bind(http_id).bind(agent).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'token','PRIVATE_CONNECTION_ORIGINAL')")
        .bind(target).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.services(code,label,description,connection_schema,mcp_config,global_params)
                 VALUES($1,'Executable fixture','Synthetic legacy definition',$2,$3,$4)")
        .bind(&stdio)
        .bind(json!({"params":{"script":{"type":"string","default":"PRIVATE_SCRIPT_DEFAULT"}}}))
        .bind(json!({"type":"stdio","command":"PRIVATE_NOT_EXECUTED","args":["PRIVATE_ARG"],"env":{"VALUE":"PRIVATE_ENV"}}))
        .bind(json!({"script":{"value":"PRIVATE_SCRIPT_GLOBAL","forced":false}}))
        .execute(&mut *tx).await?;
    tx.commit().await?;

    let key = crate::core::crypto::Encryption::from_master_key(
        Some("synthetic fixture master passphrase 01"),
        false,
    )?;
    let (client, base, server) =
        listener_with_encryption(pool.clone(), None, Some(std::sync::Arc::new(key))).await;
    let url = format!("{base}/{code}");
    let list = || modern(&client, &url, &token, "tools/list", json!({}));
    let call = |service_code: &str| {
        modern(
            &client,
            &url,
            &token,
            "tools/call",
            json!({"name":NAME,"arguments":{"service_code":service_code}}),
        )
    };
    assert!(!offered(&response(list(), StatusCode::OK).await));
    assert_denied(&response(call(&http), StatusCode::OK).await);

    set_scope(&pool, grant, "personal").await?;
    assert!(offered(&response(list(), StatusCode::OK).await));
    let personal = detail(&response(call(&http), StatusCode::OK).await);
    assert_eq!(personal["success"], true);
    assert_eq!(personal["service_code"], http);
    assert_eq!(personal["tool"]["id"], http_id);
    assert_eq!(personal["allowed_actions"], json!([]));
    assert_eq!(
        personal["tool"]["global_params"]["region"]["value"],
        "south"
    );
    assert_eq!(
        personal["tool"]["global_params"]["token"]["value"],
        Value::Null
    );
    assert_eq!(
        personal["tool"]["mcp_config"]["url"],
        "https://fixture.example.invalid/mcp"
    );
    assert_eq!(
        personal["tool"]["mcp_config"]["headers"]["Authorization"],
        "********"
    );
    assert_eq!(
        personal["tool"]["mcp_config"]["headers"]["X-Region"],
        "${connection:region}"
    );
    assert_eq!(
        personal["tool"]["mcp_config"]["auth"]["token_static_configured"],
        true
    );
    assert_eq!(
        personal["tool"]["rest_config"]["base_url"],
        "https://fixture.example.invalid/api"
    );
    assert_eq!(
        personal["tool"]["file_share_config"]["base_url"],
        "https://fixture.example.invalid/files"
    );
    assert_eq!(
        personal["tool"]["listener_config"]["url"],
        "https://fixture.example.invalid/webhook"
    );
    assert!(!personal.to_string().contains("PRIVATE_"));
    let version = personal["version"].as_str().unwrap();
    assert_eq!(version.len(), 64);
    assert!(version.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(
        detail(&response(call(&http), StatusCode::OK).await)["version"],
        version
    );
    assert_denied(&response(call("unknown_synthetic_service"), StatusCode::OK).await);

    set_scope(&pool, grant, "all").await?;
    let executable = detail(&response(call(&stdio), StatusCode::OK).await);
    assert_eq!(executable["allowed_actions"], json!([]));
    assert_eq!(
        executable["tool"]["mcp_config"],
        json!({"type":"stdio","command_configured":true})
    );
    assert_eq!(
        executable["tool"]["connection_schema"]["params"]["script"]["default"],
        Value::Null
    );
    assert_eq!(
        executable["tool"]["global_params"]["script"]["value"],
        Value::Null
    );
    assert!(!executable.to_string().contains("PRIVATE_"));
    assert_eq!(
        detail(&response(call("service"), StatusCode::OK).await)["allowed_actions"],
        json!([])
    );
    let global = detail(&response(call(&http), StatusCode::OK).await);
    assert_eq!(global["allowed_actions"], json!(["settings", "definition"]));
    assert_eq!(global["version"], version);
    sqlx::query("UPDATE public.connection_params SET param_value='PRIVATE_CONNECTION_ROTATED' WHERE connection_id=$1 AND param_name='token'")
        .bind(target).execute(&pool).await?;
    let rotated = detail(&response(call(&http), StatusCode::OK).await);
    assert_ne!(rotated["version"], version);
    assert_eq!(rotated["tool"], global["tool"]);
    assert!(!rotated.to_string().contains("PRIVATE_"));

    set_scope(&pool, grant, "usage").await?;
    assert!(!offered(&response(list(), StatusCode::OK).await));
    assert_denied(&response(call(&http), StatusCode::OK).await);
    set_scope(&pool, grant, "team").await?;
    assert_eq!(
        detail(&response(call(&http), StatusCode::OK).await)["allowed_actions"],
        json!([])
    );
    for mode in ["ask", "disabled"] {
        sqlx::query("INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
            VALUES($1,$2,false,$3) ON CONFLICT(connection_id,capability_kind,function_name)
            DO UPDATE SET state=excluded.state,enabled=excluded.enabled")
            .bind(grant).bind(NAME).bind(mode).execute(&pool).await?;
        assert!(!offered(&response(list(), StatusCode::OK).await));
        assert_denied(&response(call(&http), StatusCode::OK).await);
    }
    sqlx::query(
        "DELETE FROM public.connection_function_state WHERE connection_id=$1 AND function_name=$2",
    )
    .bind(grant)
    .bind(NAME)
    .execute(&pool)
    .await?;
    let (unsigned_client, unsigned_base, unsigned_server) = listener(pool.clone(), None).await;
    let unsigned = format!("{unsigned_base}/{code}");
    assert!(!offered(
        &response(
            modern(&unsigned_client, &unsigned, &token, "tools/list", json!({})),
            StatusCode::OK
        )
        .await
    ));
    assert_denied(
        &response(
            modern(
                &unsigned_client,
                &unsigned,
                &token,
                "tools/call",
                json!({"name":NAME,"arguments":{"service_code":http}}),
            ),
            StatusCode::OK,
        )
        .await,
    );
    unsigned_server.abort();
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(grant)
        .execute(&pool)
        .await?;
    assert_denied(&response(call(&http), StatusCode::OK).await);

    server.abort();
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM public.connections WHERE agent_id=$1")
        .bind(agent)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM public.services WHERE code IN ($1,$2)")
        .bind(http)
        .bind(stdio)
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
    tx.commit().await?;
    Ok(())
}

async fn set_scope(pool: &PgPool, grant: i32, scope: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.connection_params (connection_id,param_name,param_value)
        VALUES ($1,'services.management_scope',$2) ON CONFLICT(connection_id,param_name)
        DO UPDATE SET param_value=excluded.param_value",
    )
    .bind(grant)
    .bind(scope)
    .execute(pool)
    .await?;
    Ok(())
}

fn detail(reply: &Value) -> Value {
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    serde_json::from_str(
        reply["result"]["structuredContent"]["result"]
            .as_str()
            .unwrap(),
    )
    .unwrap()
}

fn offered(reply: &Value) -> bool {
    reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == NAME)
}

fn assert_denied(reply: &Value) {
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(
        reply["result"].get("structuredContent").is_none(),
        "{reply}"
    );
}
