use super::*;

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    endpoint: &str,
    bearer: &str,
    role: i32,
    room: Uuid,
    agent: i32,
) {
    let share = Uuid::new_v4();
    let document = Uuid::new_v4();
    sqlx::query(
        "WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'document') RETURNING id
         )
         INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,provider_code,
             resource_id,content_hash,media_type,content)
         SELECT $2,config.id,'document','Synthetic editor',$3,'native',
             $2::uuid::text,repeat('0',64),'text/html','' FROM config",
    )
    .bind(share)
    .bind(document)
    .bind(
        sqlx::query_scalar::<_, i32>("SELECT user_id FROM agents WHERE id=$1")
            .bind(agent)
            .fetch_one(pool)
            .await
            .unwrap(),
    )
    .execute(pool)
    .await
    .unwrap();
    let preference = format!("{endpoint}/documents/{document}/conversation");
    let object = format!("{endpoint}/objects/document%3A%2F%2F{document}/conversation");
    let rooms = format!("{endpoint}/rooms");
    let filters = format!("{rooms}?include_archived=true&document_id={document}&page_size=1");
    let catalogue = format!("{endpoint}/recipients?document_id={document}");
    let detail = format!("{rooms}/{room}?document_id={document}");
    let put = |body: Value| {
        client
            .put(&preference)
            .bearer_auth(bearer)
            .json(&body)
            .send()
    };
    let coexist = format!(
        "{}/coexist/api/chat/rooms",
        endpoint.trim_end_matches("/api/chat")
    );
    let create = || {
        client
            .post(&coexist)
            .bearer_auth(bearer)
            .json(&json!({
                "agent_id":agent,"document_id":document,"label":"New document conversation",
                "show_last_message":"off"
            }))
            .send()
    };
    assert_eq!(
        get(client, &preference, bearer).await.0,
        StatusCode::FORBIDDEN
    );
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code IN ('CHAT_MANAGE','DOCUMENT_ACCESS')",
    )
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
    let empty = json!({"room_id":null});
    let select = json!({"room_id":room});
    assert_eq!(
        get(client, &preference, bearer).await,
        (StatusCode::OK, empty.clone())
    );
    assert_eq!(get(client, &catalogue, bearer).await.1["total"], 0);
    assert_eq!(get(client, &filters, bearer).await.1["total"], 0);
    assert_eq!(get(client, &detail, bearer).await.0, StatusCode::FORBIDDEN);
    assert_eq!(create().await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(
        put(select.clone()).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    sqlx::query("INSERT INTO share_grants(id,share_id,agent_id) VALUES(gen_random_uuid(),$1,$2)")
        .bind(share)
        .bind(agent)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(ids(&get(client, &catalogue, bearer).await.1), vec![agent]);
    assert_eq!(get(client, &detail, bearer).await.0, StatusCode::OK);
    // A missing projection denies access even while the direct grant exists.
    sqlx::query("DELETE FROM share_effective_access WHERE share_id=$1 AND agent_id=$2")
        .bind(share).bind(agent).execute(pool).await.unwrap();
    assert_eq!(get(client, &catalogue, bearer).await.1["total"], 0);
    assert_eq!(get(client, &filters, bearer).await.1["total"], 0);
    assert_eq!(get(client, &detail, bearer).await.0, StatusCode::FORBIDDEN);
    sqlx::query("SELECT public.refresh_share_access(ARRAY[$1::uuid])")
        .bind(share).execute(pool).await.unwrap();
    assert_eq!(ids(&get(client, &catalogue, bearer).await.1), vec![agent]);
    // Both requests must reuse the identities while allocating distinct labels.
    let (response, concurrent) = tokio::try_join!(create(), create()).unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(concurrent.status(), StatusCode::CREATED);
    let created = response.json::<Value>().await.unwrap();
    let concurrent = concurrent.json::<Value>().await.unwrap();
    assert_ne!(created["label"], concurrent["label"]);
    assert_ne!(created["id"], concurrent["id"]);
    assert_eq!(created["members"].as_array().unwrap().len(), 2);
    for member in created["members"].as_array().unwrap() {
        assert!(concurrent["members"].as_array().unwrap().iter().any(|other|
            other["role"] == member["role"] && other["id"] == member["id"]
        ));
    }
    assert_eq!(created["show_last_message"], false);
    assert_eq!(created["writable"], true);
    let second = created["id"].clone();
    let reopened = get(
        client,
        &format!("{rooms}/{}?document_id={document}", second.as_str().unwrap()),
        bearer,
    )
    .await;
    assert_eq!(reopened.0, StatusCode::OK);
    assert_eq!(reopened.1["show_last_message"], false);
    assert_eq!(reopened.1["members"], created["members"]);
    let mut ids = Vec::new();
    for page in [1, 2, 3] {
        let (_, body) = get(client, &format!("{filters}&page={page}"), bearer).await;
        assert_eq!(body["total"], 3, "{body}");
        ids.push(body["items"][0]["id"].clone());
    }
    assert!(ids.contains(&json!(room)) && ids.contains(&second) && ids.contains(&concurrent["id"]));
    assert_eq!(
        put(select.clone())
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        select
    );
    assert_eq!(
        put(json!({})).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(get(client, &preference, bearer).await.1, select);
    assert_eq!(get(client, &object, bearer).await.1, select);
    sqlx::query("DELETE FROM share_grants WHERE share_id=$1")
        .bind(share)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(get(client, &preference, bearer).await.1, empty);
    assert_eq!(get(client, &object, bearer).await.1, empty);
    assert_eq!(create().await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(get(client, &filters, bearer).await.1["total"], 0);
    assert_eq!(
        put(empty.clone())
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        empty
    );
    let persisted = sqlx::query_scalar::<_, Option<Uuid>>(
        "SELECT room_id FROM chat_document_conversations WHERE document_id=$1",
    )
    .bind(document)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(persisted, None);
    panel(pool, client, endpoint, bearer, role, room, document).await;
    external_panel(pool, client, endpoint, bearer, agent).await;
}

async fn external_panel(
    pool: &PgPool,
    client: &Client,
    endpoint: &str,
    bearer: &str,
    personal: i32,
) {
    let (user, title): (i32, i32) = sqlx::query_as("SELECT user_id,title_id FROM agents WHERE id=$1")
        .bind(personal)
        .fetch_one(pool)
        .await
        .unwrap();
    let code = format!("ext-{}", Uuid::new_v4().simple());
    let (manager, _) = new_user(pool, &code).await;
    let service = sqlx::query_scalar(
        r#"INSERT INTO services(code,label,description,connection_schema,messenger_config)
           VALUES ($1,'External panel','','{}','{"service":"matrix"}') RETURNING id"#,
    ).bind(&code).fetch_one(pool).await.unwrap();
    let (recipient, connection) =
        candidate(pool, service, manager, title, "External", &code, true).await;
    let room = seed_room_label(pool, service, user, recipient, connection).await;
    let path = format!("{endpoint}/rooms/{room}/documents");
    let list = format!("{path}?from_message_id={}", Uuid::new_v4());
    let create = |url: &str| {
        client
            .post(url)
            .bearer_auth(bearer)
            .json(&json!({"title":"External draft"}))
            .send()
    };
    let impersonated = format!("{path}?agent_id={recipient}");
    assert_eq!(create(&impersonated).await.unwrap().status(), StatusCode::FORBIDDEN);
    let response = create(&path).await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let created = response.json::<Value>().await.unwrap();
    let document: Uuid = serde_json::from_value(created["id"].clone()).unwrap();

    // The room recipient owns the draft. The human needs separate Document rights.
    assert_eq!(get(client, &list, bearer).await.1["total"], 0);
    let grant = sqlx::query(
        "INSERT INTO share_grants(id,share_id,user_id)
         SELECT gen_random_uuid(),share_id,$2 FROM documents WHERE id=$1 AND owner_agent_id=$3",
    )
    .bind(document)
    .bind(user)
    .bind(recipient)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(grant.rows_affected(), 1);
    assert_eq!(get(client, &list, bearer).await.1["items"], json!([created]));
    let unlink = client
        .delete(format!("{endpoint}/identities/{service}"))
        .bearer_auth(bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(unlink.status(), StatusCode::OK);
    assert_eq!(get(client, &list, bearer).await.0, StatusCode::FORBIDDEN);
    assert_eq!(create(&path).await.unwrap().status(), StatusCode::FORBIDDEN);
}

async fn panel(
    pool: &PgPool,
    client: &Client,
    endpoint: &str,
    bearer: &str,
    role: i32,
    room: Uuid,
    mentioned: Uuid,
) {
    let path = format!("{endpoint}/rooms/{room}/documents");
    let create = || {
        client
            .post(&path)
            .bearer_auth(bearer)
            .json(&json!({"title":"  Durable draft  "}))
            .send()
    };
    assert_eq!(create().await.unwrap().status(), StatusCode::FORBIDDEN);
    sqlx::query(
        "INSERT INTO role_privileges (role_id,privilege_id)
                 SELECT $1,id FROM privileges WHERE code='DOCUMENT_EDIT'",
    )
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
    let response = create().await.unwrap();
    let status = response.status();
    let body = response.json::<Value>().await.unwrap();
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let created: Uuid = serde_json::from_value(body["id"].clone()).unwrap();
    assert_eq!(body["label"], "Durable draft");
    assert_eq!(body["revision"], 1);
    let linked = sqlx::query_scalar::<_,bool>(
        "SELECT d.metadata->>'conversation_room_id'=$2::uuid::text
           AND r.metadata->>'conversation_room_id'=$2::uuid::text
           AND d.owner_agent_id=c.agent_id AND d.owner_user_id IS NULL
           AND EXISTS (SELECT FROM memory_automation_jobs j WHERE j.kind='document_projection'
                       AND j.payload->>'identity'=d.id::text)
           AND d.content='' AND d.revision=r.revision
         FROM documents d JOIN document_revisions r ON r.document_id=d.id
         JOIN messenger_rooms m ON m.id=$2 JOIN connections c ON c.id=m.connection_id WHERE d.id=$1",
    ).bind(created).bind(room).fetch_one(pool).await.unwrap();
    assert!(linked);
    // The ninth link is the only Document reference in this message.
    let links = (1..=8)
        .map(|n| format!("https://example.invalid/{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    let anchor = sqlx::query_scalar::<_,Uuid>(
        "INSERT INTO messenger_messages (id,connection_id,messenger_room_id,platform,remote_message_id,direction,text)
         SELECT gen_random_uuid(), r.connection_id,r.id,'internal',gen_random_uuid()::text,'inbound',$2
         FROM messenger_rooms r WHERE r.id=$1 RETURNING id",
    ).bind(room).bind(format!("{links} See (document://{mentioned}).")).fetch_one(pool).await.unwrap();
    let link = format!("{path}?from_message_id={anchor}");
    let (status, items) = get(client, &link, bearer).await;
    assert_eq!(status, StatusCode::OK, "{items}");
    assert_eq!(items["total"], 2, "{items}");
    let page = items["items"].as_array().unwrap();
    assert!(page.contains(&body), "{items}");
    assert!(page.iter().any(|entry| entry["id"] == json!(mentioned)));
    for (index, item) in page.iter().enumerate() {
        let url = format!("{link}&page_size=1&page={}", index + 1);
        let (_, part) = get(client, &url, bearer).await;
        assert_eq!(part["total"], 2);
        assert_eq!(part["items"], json!([item]));
    }
    let invalid_anchor = format!("{path}?from_message_id={}", Uuid::new_v4());
    assert_eq!(
        get(client, &invalid_anchor, bearer).await.1["items"],
        json!([body])
    );
    linked_sources(pool, client, &link, bearer, room, anchor, mentioned).await;
    sqlx::query("UPDATE documents SET deleted_at=now() WHERE id=$1")
        .bind(mentioned)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(get(client, &link, bearer).await.1["items"], json!([body]));
}

async fn linked_sources(
    pool: &PgPool,
    client: &Client,
    url: &str,
    bearer: &str,
    room: Uuid,
    anchor: Uuid,
    mentioned: Uuid,
) {
    // Drop the textual reference. A successful nested tool result should
    // retain it, then only the active Work resource should keep it visible.
    sqlx::query("UPDATE messenger_messages SET text='Fixture' WHERE id=$1")
        .bind(anchor)
        .execute(pool)
        .await
        .unwrap();
    let result = json!({"messages":[{"tool_name":"file_read","success":true,
        "content":json!({"result":{"document_id":mentioned}}).to_string()}]});
    let round = Uuid::new_v4();
    sqlx::query(
        "WITH inserted AS (
            INSERT INTO conversation_rounds(id,room_id,status,delivery_state,execution_result,finished_at)
            VALUES($1,$2,'SUCCEEDED','SKIPPED',$3,now()) RETURNING id
         )
         INSERT INTO conversation_round_messages(round_id,message_id,role,sequence)
         SELECT id,$4,'input',1 FROM inserted",
    )
    .bind(round)
    .bind(room)
    .bind(result)
    .bind(anchor)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(get(client, url, bearer).await.1["total"], 1);
    sqlx::query("UPDATE conversation_rounds SET delivery_state='DELIVERED' WHERE id=$1")
        .bind(round)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(get(client, url, bearer).await.1["total"], 2);
    sqlx::query("UPDATE conversation_rounds SET execution_result=jsonb_set(execution_result,'{messages,0,success}','false') WHERE id=$1")
        .bind(round).execute(pool).await.unwrap();
    assert_eq!(get(client, url, bearer).await.1["total"], 1);
    let work = Uuid::new_v4();
    let data = json!({"working_set":{"resources":[{"reference":mentioned,"resource_type":"memory_document",
        "role":"source","state":"active"}]}});
    sqlx::query(
        "WITH inserted AS (
            INSERT INTO work(id,label,agent_id,status,ai,cost,data)
            SELECT $1,'Fixture',c.agent_id,'SUCCESS',true,0,$2 FROM messenger_rooms r
            JOIN connections c ON c.id=r.connection_id WHERE r.id=$3 RETURNING id
         )
         INSERT INTO conversation_work_links(id,round_id,work_id,action_key,notification_state)
         SELECT gen_random_uuid(),$4,id,'fixture','DELIVERED' FROM inserted",
    )
    .bind(work)
    .bind(data)
    .bind(room)
    .bind(round)
    .execute(pool)
    .await
    .unwrap();
    let (_, items) = get(client, url, bearer).await;
    assert_eq!(items["total"], 2);
    assert!(
        items["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == json!(mentioned) && entry["source_work_id"] == json!(work))
    );
}
