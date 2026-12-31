use super::*;

use sqlx::PgConnection;

#[path = "contact/carddav.rs"]
mod carddav;

async fn canonical_contact(
    db: &mut PgConnection,
    owner: i32,
    name: &str,
    email: &str,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.memory_items (
            id, owner_agent_id, resource_id, title, content_hash, content_type, metadata, search_text,
            source_managed, read_only, managed_source_kind, managed_source_ref
         ) VALUES ($1,$2,$3,$4,repeat('0',64),'application/json',$5,$6,true,true,'messenger_contact',$3)",
    )
    .bind(id)
    .bind(owner)
    .bind(id.to_string())
    .bind(format!("Contact — {name}"))
    .bind(json!({"display_name": name, "coordinates": {"phone_numbers": [{"number": "+1 202 555 0100"}]}}))
    .bind(format!("{name} {email}"))
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO public.memory_contact_identities
           (id,owner_agent_id,contact_item_id,identity_kind,namespace,external_id,display_name)
         VALUES ($1,$2,$3,'messenger','mail',$4,'')",
    )
    .bind(Uuid::new_v4())
    .bind(owner)
    .bind(id)
    .bind(email)
    .execute(db)
    .await?;
    Ok(id)
}

async fn set_scope(pool: &PgPool, connection: i32, scope: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.connection_params (connection_id,param_name,param_value)
         VALUES ($1,'services.management_scope',$2)
         ON CONFLICT (connection_id,param_name) DO UPDATE SET param_value=EXCLUDED.param_value",
    )
    .bind(connection)
    .bind(scope)
    .execute(pool)
    .await?;
    Ok(())
}

fn assert_no_data(result: &Value) {
    assert_eq!(result["isError"], true, "{result}");
    assert!(result.get("structuredContent").is_none(), "{result}");
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL via GALARIS_INFERENCE_TEST_DATABASE_URL"]
async fn postgres_mcp_contact_lists_and_reads_only_with_live_service_and_address_book_rights()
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

    let tag = Uuid::new_v4().simple().to_string();
    let mut db = pool.begin().await?;
    sqlx::query(
        "INSERT INTO public.services (code,label,description,connection_schema)
         VALUES ('contact','Contact','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *db)
    .await?;
    let service: i32 = sqlx::query_scalar("SELECT id FROM public.services WHERE code='contact'")
        .fetch_one(&mut *db)
        .await?;
    let globals: Option<Value> =
        sqlx::query_scalar("SELECT global_params FROM public.services WHERE id=$1")
            .bind(service)
            .fetch_one(&mut *db)
            .await?;
    sqlx::query("UPDATE public.services SET global_params=$2 WHERE id=$1")
        .bind(service)
        .bind(json!({"services.management_scope": {"value": "all", "forced": true}}))
        .execute(&mut *db)
        .await?;
    let team: i32 = sqlx::query_scalar(
        "INSERT INTO public.agent_groups(name,description) VALUES ($1,'Synthetic Contact team') RETURNING id",
    ).bind(format!("Contact test {tag}")).fetch_one(&mut *db).await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES ('Fixture','N') RETURNING id",
    )
    .fetch_one(&mut *db)
    .await?;

    let mut agents = Vec::new();
    let mut contacts = Vec::new();
    let mut users = Vec::new();
    let code = format!("contact-a-{tag}");
    let token = format!("synthetic-{}", Uuid::new_v4());
    for (index, label) in ['a', 'b', 'c'].into_iter().enumerate() {
        let user: i32 = sqlx::query_scalar(
            "INSERT INTO public.users (email,hashed_password,is_active) VALUES ($1,'synthetic',true) RETURNING id",
        ).bind(format!("fixture-{label}-{tag}@example.invalid")).fetch_one(&mut *db).await?;
        let owner: i32 = sqlx::query_scalar(
            "INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
             VALUES ($1,$2,$3,'Synthetic','Contact') RETURNING id",
        )
        .bind(format!("contact-{label}-{tag}"))
        .bind(user)
        .bind(title)
        .fetch_one(&mut *db)
        .await?;
        if index < 2 {
            sqlx::query("INSERT INTO public.agent_teams(team_id,agent_id) VALUES ($1,$2)")
                .bind(team)
                .bind(owner)
                .execute(&mut *db)
                .await?;
        }
        contacts.push(
            canonical_contact(
                &mut db,
                owner,
                &format!("Fixture {tag} {label}"),
                &format!("person-{label}-{tag}@example.invalid"),
            )
            .await?,
        );
        users.push(user);
        agents.push(owner);
    }
    let [caller, peer, outsider] = agents[..] else {
        unreachable!()
    };
    let [own_contact, peer_contact, outside_contact] = contacts[..] else {
        unreachable!()
    };
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,active) VALUES ($1,$2,true) RETURNING id",
    ).bind(service).bind(caller).fetch_one(&mut *db).await?;
    sqlx::query(
        "INSERT INTO public.agent_mcp_tokens (agent_id,token_encrypted,token_hash,enabled,hidden)
         VALUES ($1,'synthetic-unused-for-verification',$2,true,false)",
    )
    .bind(caller)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(&mut *db)
    .await?;
    db.commit().await?;

    let (client, base, server) = listener(pool.clone(), None).await;
    let url = format!("{base}/{code}");
    let discover = || modern(&client, &url, &token, "tools/list", json!({}));
    let list = |arguments| {
        modern(
            &client,
            &url,
            &token,
            "tools/call",
            json!({"name":"contact_list","arguments":arguments}),
        )
    };
    let get = |id| {
        modern(
            &client,
            &url,
            &token,
            "tools/call",
            json!({"name":"contact_get","arguments":{"contact_id":id}}),
        )
    };
    async fn result(request: RequestBuilder) -> Value {
        response(request, StatusCode::OK).await["result"].clone()
    }
    fn contains(tools: &Value, name: &str) -> bool {
        tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == name)
    }

    let tools = result(discover()).await;
    assert!(contains(&tools, "contact_list") && contains(&tools, "contact_get"));
    assert!(contains(&tools, "contact_create"));
    assert!(!contains(&tools, "contact_update"));
    let invoke = |name: &str, arguments: Value| {
        modern(
            &client,
            &url,
            &token,
            "tools/call",
            json!({"name":name,"arguments":arguments}),
        )
    };
    let entry = json!({"display_name":"Synthetic Ada","email":"ada@example.org",
        "coordinates":{"phone_numbers":[{"number":"+1 202 555 0142"}]}});
    let mut delegated = entry.clone();
    delegated["owner_agent_id"] = json!(peer);
    assert_no_data(&result(invoke("contact_create", delegated.clone())).await);
    let created = result(invoke("contact_create", entry.clone())).await;
    let created = &created["structuredContent"];
    assert_eq!(created["owner_agent_id"], caller);
    let created_id: Uuid = serde_json::from_value(created["memory_item_id"].clone()).unwrap();
    contacts.push(created_id);
    assert_no_data(&result(invoke("contact_create", entry)).await);
    let search = json!({"query":"Synthetic Ada"});
    let observed = result(list(search.clone())).await["structuredContent"].clone();
    assert_eq!(observed["total"], 1);
    let rename = json!({"contact_id":created_id,"display_name":"Updated Ada"});
    assert_no_data(&result(invoke("contact_update", rename.clone())).await);
    assert_eq!(
        result(get(created_id)).await["structuredContent"]["display_name"],
        "Synthetic Ada"
    );
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
          VALUES ($1,'contact_update',true,'enabled')",
    )
    .bind(connection)
    .execute(&pool)
    .await?;
    assert!(contains(&result(discover()).await, "contact_update"));
    Box::pin(carddav::exercise(&pool, caller)).await?;
    let updated = result(invoke("contact_update", rename.clone())).await;
    assert_eq!(updated["structuredContent"]["display_name"], "Updated Ada");
    {
        use crate::app::contact::mcp::{Tool, authorize};
        use crate::app::inference::contracts::InferenceError;
        let mut tx = pool.begin().await?;
        let permit = authorize(&mut tx, caller, Tool::List).await.unwrap();
        let args = search.as_object().unwrap();
        // A rename displaces the matching row but keeps the original card accessible.
        permit.authorize_observation(&mut tx, args, &observed, None).await.unwrap();
        let mut unrelated = observed.clone();
        unrelated["items"][0]["owner_agent_id"] = json!(peer);
        assert_eq!(
            permit.authorize_observation(&mut tx, args, &unrelated, None).await,
            Err(InferenceError::Forbidden)
        );
        sqlx::query("UPDATE memory_items SET deleted_at=clock_timestamp() WHERE id=$1")
            .bind(created_id).execute(&mut *tx).await?;
        assert_eq!(
            permit.authorize_observation(&mut tx, args, &observed, None).await,
            Err(InferenceError::Forbidden)
        );
        tx.rollback().await?;
    }
    assert_eq!(
        updated["structuredContent"]["coordinates"],
        created["coordinates"]
    );
    assert_eq!(
        updated["structuredContent"]["identities"],
        created["identities"]
    );
    let clear = result(invoke(
        "contact_update",
        json!({
            "contact_id":created_id,"display_name":"Updated Ada",
            "coordinates":{"phone_numbers":[],"postal_addresses":[]}
        }),
    ))
    .await;
    assert_eq!(
        clear["structuredContent"]["coordinates"]["phone_numbers"],
        json!([])
    );
    assert_eq!(
        clear["structuredContent"]["identities"],
        created["identities"]
    );
    assert_no_data(
        &result(invoke(
            "contact_update",
            json!({"contact_id":peer_contact,"display_name":"Forbidden"}),
        ))
        .await,
    );
    let page = result(list(json!({"query":tag,"limit":500}))).await;
    let own_page = &page["structuredContent"];
    assert_eq!(
        own_page["total"], 1,
        "global Service params must not grant addresses"
    );
    assert_eq!(own_page["items"][0]["memory_item_id"], json!(own_contact));
    let exact = result(get(own_contact)).await;
    let structured = &exact["structuredContent"];
    assert_eq!(structured, &own_page["items"][0]);
    assert_eq!(structured["owner_agent_id"], caller);
    assert_eq!(
        structured["identities"][0]["external_id"],
        format!("person-a-{tag}@example.invalid")
    );
    assert_eq!(
        structured["coordinates"]["phone_numbers"][0]["number"],
        "+1 202 555 0100"
    );
    assert_eq!(
        serde_json::from_str::<Value>(exact["content"][0]["text"].as_str().unwrap())?,
        *structured
    );
    let denied = result(get(peer_contact)).await;
    assert_no_data(&denied);
    assert_eq!(denied, result(get(Uuid::new_v4())).await);
    assert_no_data(&result(list(json!({"owner_agent_id":peer}))).await);
    let wide = result(list(json!({"limit":501,"query":tag}))).await;
    assert_eq!(wide["structuredContent"]["limit"], 501);
    assert_eq!(wide["structuredContent"]["items"], own_page["items"]);

    set_scope(&pool, connection, "team").await?;
    for (offset, id, has_more) in [(0, own_contact, true), (1, peer_contact, false)] {
        let page = result(list(json!({"query":tag,"limit":1,"offset":offset}))).await;
        assert_eq!(page["structuredContent"]["total"], 2);
        assert_eq!(
            page["structuredContent"]["items"][0]["memory_item_id"],
            json!(id)
        );
        assert_eq!(page["structuredContent"]["has_more"], has_more);
    }
    assert_eq!(
        result(get(peer_contact)).await["structuredContent"]["owner_agent_id"],
        peer
    );
    assert_no_data(&result(get(outside_contact)).await);

    for state in ["ask", "disabled"] {
        sqlx::query(
            "INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
             VALUES ($1,'contact_get',true,$2)
             ON CONFLICT(connection_id,capability_kind,function_name) DO UPDATE SET state=EXCLUDED.state",
        ).bind(connection).bind(state).execute(&pool).await?;
        let tools = result(discover()).await;
        assert!(!contains(&tools, "contact_get") && contains(&tools, "contact_list"));
        assert_no_data(&result(get(peer_contact)).await);
        assert_eq!(
            result(list(json!({"owner_agent_id":peer}))).await["structuredContent"]["total"],
            1
        );
    }
    sqlx::query("DELETE FROM public.connection_function_state WHERE connection_id=$1 AND function_name='contact_get'")
        .bind(connection).execute(&pool).await?;
    sqlx::query("DELETE FROM public.agent_teams WHERE team_id=$1 AND agent_id=$2")
        .bind(team)
        .bind(peer)
        .execute(&pool)
        .await?;
    assert!(contains(&result(discover()).await, "contact_get"));
    assert_no_data(&result(get(peer_contact)).await);
    assert_no_data(&result(list(json!({"owner_agent_id":peer}))).await);
    assert_eq!(
        result(list(json!({"query":tag}))).await["structuredContent"]["total"],
        1
    );

    set_scope(&pool, connection, "all").await?;
    let delegated = result(invoke("contact_create", delegated)).await;
    assert_eq!(delegated["structuredContent"]["owner_agent_id"], peer);
    contacts.push(
        serde_json::from_value(delegated["structuredContent"]["memory_item_id"].clone()).unwrap(),
    );
    assert_eq!(
        result(list(json!({"query":tag}))).await["structuredContent"]["total"],
        3
    );
    assert_eq!(
        result(get(outside_contact)).await["structuredContent"]["owner_agent_id"],
        outsider
    );
    set_scope(&pool, connection, "usage").await?;
    assert!(!contains(&result(discover()).await, "contact_get"));
    assert_no_data(&result(invoke("contact_update", rename)).await);
    assert_no_data(&result(get(own_contact)).await);
    set_scope(&pool, connection, "personal").await?;
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await?;
    assert_no_data(&result(get(own_contact)).await);

    server.abort();
    sqlx::query("UPDATE public.services SET global_params=$2 WHERE id=$1")
        .bind(service)
        .bind(globals)
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM public.memory_items WHERE id=ANY($1)")
        .bind(&contacts)
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM public.agent_groups WHERE id=$1")
        .bind(team)
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM public.connections WHERE agent_id=ANY($1)")
        .bind(&agents)
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM public.agents WHERE id=ANY($1)")
        .bind(&agents)
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM public.users WHERE id=ANY($1)")
        .bind(&users)
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM public.titles WHERE id=$1")
        .bind(title)
        .execute(&pool)
        .await?;
    Ok(())
}
