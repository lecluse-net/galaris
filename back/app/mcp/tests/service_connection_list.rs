use super::*;

const NAME: &str = "service_connection_list";

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL via GALARIS_INFERENCE_TEST_DATABASE_URL"]
async fn postgres_mcp_service_connection_list_enforces_live_scope_and_masks_credentials()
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
    let token = format!("synthetic-{}", Uuid::new_v4().simple());
    let mut tx = pool.begin().await?;
    crate::app::services::service_catalogue::synchronize_definition(&mut tx).await?;
    let (definition, globals): (i32, Option<Value>) =
        sqlx::query_as("SELECT id,global_params FROM public.services WHERE code='service'")
            .fetch_one(&mut *tx)
            .await?;
    sqlx::query("UPDATE public.services SET global_params=$2 WHERE id=$1")
        .bind(definition)
        .bind(json!({"services.management_scope":{"value":"all","forced":true}}))
        .execute(&mut *tx)
        .await?;
    let team: i32 =
        sqlx::query_scalar("INSERT INTO public.agent_groups(name) VALUES($1) RETURNING id")
            .bind(format!("Synthetic Connections {marker}"))
            .fetch_one(&mut *tx)
            .await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Fixture','N') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    let mut agents = Vec::new();
    let mut owners = Vec::new();
    let caller_code = format!("svc-c-{marker}");
    // The outsider's account is inserted first to detect scoping after pagination.
    for (label, archived) in [("o", false), ("c", false), ("p", false), ("a", true)] {
        let code = format!("svc-{label}-{marker}");
        let (agent, owner): (i32, i32) = sqlx::query_as(
            "WITH owner AS (INSERT INTO public.users (email,hashed_password,is_active)
               VALUES($1,'synthetic',true) RETURNING id)
             INSERT INTO public.agents(code,user_id,title_id,first_name,last_name,agent_driver,deleted_at)
             SELECT $2,owner.id,$3,'Fixture','Connections','internal',CASE WHEN $4 THEN now() END FROM owner
             RETURNING id,user_id",
        ).bind(format!("{code}@example.invalid")).bind(code).bind(title).bind(archived).fetch_one(&mut *tx).await?;
        if label != "o" {
            sqlx::query("INSERT INTO public.agent_teams(team_id,agent_id) VALUES($1,$2)")
                .bind(team)
                .bind(agent)
                .execute(&mut *tx)
                .await?;
        }
        agents.push(agent);
        owners.push(owner);
    }
    let [outsider, caller, peer, archived] = agents[..] else {
        unreachable!()
    };
    sqlx::query(
        "INSERT INTO public.agent_mcp_tokens(agent_id,token_encrypted,token_hash,enabled,hidden)
                 VALUES ($1,'unused-synthetic',$2,true,false)",
    )
    .bind(caller)
    .bind(format!("{:x}", Sha256::digest(token.as_bytes())))
    .execute(&mut *tx)
    .await?;
    let grant: i32 = sqlx::query_scalar("INSERT INTO public.connections (service_id,agent_id,active) VALUES ($1,$2,true) RETURNING id")
        .bind(definition).bind(caller).fetch_one(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
                 VALUES ($1,'service_list',false,'disabled')",
    )
    .bind(grant)
    .execute(&mut *tx)
    .await?;

    let mailbox = format!("synthetic_mail_{marker}");
    let hidden = format!("synthetic_sealed_{marker}");
    let mail: i32 = fixture_mail(&mut tx, &mailbox, "mail_alias").await?;
    let sealed: i32 = fixture_mail(&mut tx, &hidden, "password").await?;
    for (id, active, alias) in [
        (outsider, true, "outside@example.invalid"),
        (caller, false, "owner@example.invalid"),
        (peer, true, "peer@example.invalid"),
        (archived, true, "archived@example.invalid"),
    ] {
        let connection: i32 = sqlx::query_scalar("INSERT INTO public.connections (service_id,agent_id,active) VALUES ($1,$2,$3) RETURNING id")
            .bind(mail).bind(id).bind(active).fetch_one(&mut *tx).await?;
        sqlx::query("INSERT INTO public.connection_params (connection_id,param_name,param_value)
                    VALUES ($1,'mail_alias',$2),($1,'password','SYNTHETIC_HIDDEN_CONNECTION_SECRET')")
            .bind(connection).bind(alias).execute(&mut *tx).await?;
    }
    let sealed_connection: i32 = sqlx::query_scalar("INSERT INTO public.connections (service_id,agent_id,active) VALUES ($1,$2,true) RETURNING id")
        .bind(sealed).bind(caller).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'password','hidden@example.invalid')")
        .bind(sealed_connection).execute(&mut *tx).await?;
    tx.commit().await?;

    let key = crate::core::params::crypto::Encryption::from_master_key(
        Some("synthetic fixture master passphrase 01"),
        false,
    )?;
    let (client, base, server) =
        listener_with_encryption(pool.clone(), None, Some(std::sync::Arc::new(key))).await;

    let url = format!("{base}/{caller_code}");
    let read = |name: &str, args: Value| {
        modern(
            &client,
            &url,
            &token,
            "tools/call",
            json!({"name":name,"arguments":args}),
        )
    };
    let list = || modern(&client, &url, &token, "tools/list", json!({}));
    let call = |arguments: Value| {
        modern(
            &client,
            &url,
            &token,
            "tools/call",
            json!({"name":NAME,"arguments":arguments}),
        )
    };
    assert!(!offered(&response(list(), StatusCode::OK).await));
    assert_denied(&response(call(json!({"service_code":mailbox})), StatusCode::OK).await);

    set_scope(&pool, grant, "personal").await?;
    assert!(offered(&response(list(), StatusCode::OK).await));
    let personal = response(
        call(json!({"service_code":mailbox,"limit":1})),
        StatusCode::OK,
    )
    .await;
    let owner = json!({"service_code":mailbox,"agent_id":caller,"active":false,"account_email":"owner@example.invalid"});
    assert_eq!(
        page(&personal),
        json!({"success":true,"total":1,"offset":0,"limit":1,"items":[owner]})
    );
    assert!(!personal.to_string().contains("SYNTHETIC_HIDDEN"));
    assert_denied(
        &response(
            call(json!({"service_code":mailbox,"agent_id":peer})),
            StatusCode::OK,
        )
        .await,
    );
    let masked = response(call(json!({"service_code":hidden})), StatusCode::OK).await;
    assert_eq!(
        page(&masked)["items"],
        json!([{"service_code":hidden,"agent_id":caller,"active":true}])
    );
    assert!(!masked.to_string().contains("hidden@example.invalid"));

    let details = |agent: i32, email: &str| {
        read(
            "service_connection_get",
            json!({"service_code":mailbox,"agent_id":agent,"account_email":email}),
        )
    };
    let own = response(details(caller, "owner@example.invalid"), StatusCode::OK).await;
    assert!(!own.to_string().contains("SYNTHETIC_HIDDEN"));
    let detail = page(&own);
    assert_eq!(detail["connection"]["active"], false);
    assert_eq!(
        detail["connection"]["effective_params"]["password"]["secret"],
        true
    );
    assert_eq!(detail["version"].as_str().unwrap().len(), 64);
    assert_denied(&response(details(caller, "peer@example.invalid"), StatusCode::OK).await);
    assert_denied(&response(details(peer, "peer@example.invalid"), StatusCode::OK).await);
    let impact = || read("service_impact", json!({"service_code":mailbox,"limit":1}));
    assert_denied(&response(impact(), StatusCode::OK).await);
    let function = || {
        read(
            "service_function_get",
            json!({"service_code":"service","function_name":"service_get"}),
        )
    };
    assert_denied(&response(function(), StatusCode::OK).await);
    let local = page(
        &response(
            read(
                "service_connection_function_list",
                json!({"service_code":"service","agent_id":caller}),
            ),
            StatusCode::OK,
        )
        .await,
    );
    assert!(
        local["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["name"] == "service_get" && v["effective_state"] == "enabled")
    );
    set_scope(&pool, grant, "team").await?;
    let member = page(&response(details(peer, "peer@example.invalid"), StatusCode::OK).await);
    assert_eq!(member["connection"]["active"], true);
    let summary = response(
        call(json!({"service_code":mailbox,"limit":1})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(page(&summary)["total"], 2);
    assert_eq!(page(&summary)["items"], json!([owner]));
    let scoped_active = response(
        call(json!({"service_code":mailbox,"active":true})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        page(&scoped_active)["items"],
        json!([
            {"service_code":mailbox,"agent_id":peer,"active":true,"account_email":"peer@example.invalid"},
        ])
    );
    assert_denied(
        &response(
            call(json!({"service_code":mailbox,"agent_id":outsider})),
            StatusCode::OK,
        )
        .await,
    );
    sqlx::query("DELETE FROM public.agent_teams WHERE team_id=$1 AND agent_id=$2")
        .bind(team)
        .bind(peer)
        .execute(&pool)
        .await?;
    assert_eq!(
        page(&response(call(json!({"service_code":mailbox})), StatusCode::OK).await)["total"],
        1
    );
    assert_denied(
        &response(
            call(json!({"service_code":mailbox,"agent_id":peer})),
            StatusCode::OK,
        )
        .await,
    );

    assert_denied(&response(details(peer, "peer@example.invalid"), StatusCode::OK).await);
    set_scope(&pool, grant, "all").await?;
    let inventory = page(&response(impact(), StatusCode::OK).await);
    assert_eq!(inventory["connections"]["total"], 3);
    assert_eq!(inventory["agents"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(inventory["deletion_blocked"], true);
    let global = page(&response(function(), StatusCode::OK).await);
    assert_eq!(
        global["function"]["input_schema"]["properties"]["service_code"]["type"],
        "string"
    );
    let functions = page(
        &response(
            read(
                "service_function_list",
                json!({"service_code":"service","offset":1,"limit":1}),
            ),
            StatusCode::OK,
        )
        .await,
    );
    assert_eq!(functions["items"].as_array().unwrap().len(), 1);
    assert_eq!(functions["items"][0]["available"], false);
    let all = response(call(json!({"service_code":mailbox})), StatusCode::OK).await;
    assert_eq!(page(&all)["total"], 3);
    assert!(!all.to_string().contains("archived@example.invalid"));
    sqlx::query("UPDATE public.services SET global_params=$2 WHERE id=$1")
        .bind(mail)
        .bind(json!({"mail_alias":{"value":"forced@example.invalid","forced":true}}))
        .execute(&pool)
        .await?;
    let forced = response(
        call(json!({"service_code":mailbox,"agent_id":caller,"active":false})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        page(&forced)["items"][0]["account_email"],
        "forced@example.invalid"
    );
    assert_denied(
        &response(
            call(json!({"service_code":"unknown_synthetic_service"})),
            StatusCode::OK,
        )
        .await,
    );
    let large_page = page(&response(call(json!({"limit":501})), StatusCode::OK).await);
    assert_eq!(large_page["limit"], 501);
    assert_eq!(
        large_page["items"].as_array().unwrap().len(),
        large_page["total"].as_u64().unwrap() as usize
    );
    assert_denied(&response(call(json!({"limit":0})), StatusCode::OK).await);

    for state in ["ask", "disabled"] {
        sqlx::query("INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
            VALUES ($1,$2,false,$3) ON CONFLICT(connection_id,capability_kind,function_name)
            DO UPDATE SET state=excluded.state,enabled=excluded.enabled")
            .bind(grant).bind(NAME).bind(state).execute(&pool).await?;
        assert!(!offered(&response(list(), StatusCode::OK).await));
        assert_denied(&response(call(json!({"service_code":mailbox})), StatusCode::OK).await);
    }
    sqlx::query("UPDATE public.connection_function_state SET state='enabled',enabled=true WHERE connection_id=$1 AND function_name=$2")
        .bind(grant).bind(NAME).execute(&pool).await?;
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(grant)
        .execute(&pool)
        .await?;
    assert!(!offered(&response(list(), StatusCode::OK).await));
    assert_denied(&response(call(json!({"service_code":mailbox})), StatusCode::OK).await);

    server.abort();
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM public.connections WHERE agent_id=ANY($1)")
        .bind(&agents)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM public.agent_teams WHERE team_id=$1")
        .bind(team)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM public.agent_groups WHERE id=$1")
        .bind(team)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM public.agents WHERE id=ANY($1)")
        .bind(&agents)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM public.users WHERE id=ANY($1)")
        .bind(&owners)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM public.titles WHERE id=$1")
        .bind(title)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM public.services WHERE id IN ($1,$2)")
        .bind(mail)
        .bind(sealed)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE public.services SET global_params=$2 WHERE id=$1")
        .bind(definition)
        .bind(globals)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

async fn fixture_mail(
    db: &mut sqlx::PgConnection,
    code: &str,
    address_param: &str,
) -> Result<i32, sqlx::Error> {
    // A legacy declared string may still be a password because its Mail role
    // binds the same parameter to credentials. It must not be a public alias.
    let password_type = if address_param == "password" {
        "string"
    } else {
        "password"
    };
    sqlx::query_scalar(
        "INSERT INTO public.services (code,label,description,connection_schema,mail_config)
                       VALUES($1,'Fixture Mail','',$2,$3) RETURNING id",
    )
    .bind(code)
    .bind(json!({"params":{"mail_alias":{"type":"string"}, "password":{"type":password_type}}}))
    .bind(
        json!({"settings":{"imap_host":"synthetic.invalid","smtp_host":"synthetic.invalid"},"param_map":{
            "email_address":address_param,"imap_username":"mail_alias","imap_password":"password", "smtp_username":"mail_alias","smtp_password":"password",
        }}),
    )
    .fetch_one(db)
    .await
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

fn page(reply: &Value) -> Value {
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
