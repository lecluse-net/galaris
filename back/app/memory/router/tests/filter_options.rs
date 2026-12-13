use sqlx::PgPool;

use super::{library_state::seed_reader, *};

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

async fn projection(
    db: &mut PgConnection,
    owner: Option<i32>,
    node_kind: &str,
    source_kind: &str,
    title: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.memory_items
         (id, owner_agent_id, node_kind, resource_id, title, source_managed, read_only,
          managed_source_kind, managed_source_ref, content_hash)
         VALUES ($1, $2, $3, $1::uuid::text, $4, true, true, $5, $1::uuid::text, repeat('0',64))",
    )
    .bind(id)
    .bind(owner)
    .bind(node_kind)
    .bind(title)
    .bind(source_kind)
    .execute(db)
    .await?;
    Ok(id)
}

async fn document(
    db: &mut PgConnection,
    owner: i32,
    group_access: i32,
    projected: bool,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    if projected {
        sqlx::query(
            "INSERT INTO public.memory_items (id,owner_agent_id,node_kind,resource_id,title,content_hash)
             VALUES ($1,$2,'document',$1::uuid::text,'Fixture document',repeat('0',64))",
        )
        .bind(id)
        .bind(owner)
        .execute(&mut *db)
        .await?;
    }
    sqlx::query(
        "WITH config AS (
             INSERT INTO public.share_configs(id,resource_kind,group_access)
             VALUES(gen_random_uuid(),'document',$3) RETURNING id
         )
         INSERT INTO public.documents(id,share_id,share_kind,title,owner_agent_id,
             document_format,provider_code,resource_id,content,media_type,content_hash,visibility)
         SELECT $1,id,'document','Fixture document',$2,'text','native',$1::uuid::text,
                '<p>Fixture</p>','text/html',
                encode(sha256(convert_to('<p>Fixture</p>','UTF8')),'hex'),'shared' FROM config",
    )
    .bind(id)
    .bind(owner)
    .bind(group_access)
    .execute(db)
    .await?;
    Ok(id)
}

async fn folder(
    db: &mut PgConnection,
    owner: i32,
    item: Uuid,
    parent: Option<Uuid>,
) -> TestResult<Uuid> {
    Ok(sqlx::query_scalar(
        "WITH config AS (
             INSERT INTO public.share_configs(id,resource_kind)
             VALUES(gen_random_uuid(),'document') RETURNING id
         )
         INSERT INTO public.document_tags(id,share_id,share_kind,user_id,name,parent_id,memory_item_id)
         SELECT gen_random_uuid(),id,'document',$1,'Fixture folder',$2,$3 FROM config
         RETURNING id",
    )
    .bind(owner)
    .bind(parent)
    .bind(item)
    .fetch_one(db)
    .await?)
}

async fn references(
    db: &PgPool,
    agent: i32,
    ids: &[Uuid],
) -> TestResult<std::collections::BTreeMap<Uuid, (String, bool)>> {
    let acl = crate::app::document::agent_graph_references_sql();
    let rows = sqlx::query_as::<_, (Uuid, String, bool)>(&format!(
        "SELECT id, node_kind, can_write FROM ({acl}) r WHERE id = ANY($2)"
    ))
    .bind(agent)
    .bind(ids)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|(id, kind, write)| (id, (kind, write))).collect())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_filter_options_http_uses_only_exact_live_agent_access() -> TestResult<()> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, owner, email) = seed_agent(&mut tx).await?;
    let (sibling, _, _) = seed_agent(&mut tx).await?;
    let (foreign, foreign_owner, _) = seed_agent(&mut tx).await?;
    sqlx::query("UPDATE public.agents SET user_id=$1 WHERE id=$2")
        .bind(owner)
        .bind(sibling)
        .execute(&mut *tx)
        .await?;
    let role = seed_reader(&mut tx, owner, &["MEMORY_ACCESS", "DOCUMENT_EDIT", "TOPIC_EDIT"]).await?;

    let manual = seed_memory(&mut tx, agent).await?;
    let deleted = seed_memory(&mut tx, agent).await?;
    sqlx::query("UPDATE public.memory_items SET deleted_at=now() WHERE id=$1")
        .bind(deleted)
        .execute(&mut *tx)
        .await?;
    let direct = document(&mut tx, foreign, 0, true).await?;
    let inherited = document(&mut tx, foreign, 2, true).await?;
    let native_document = document(&mut tx, agent, 0, false).await?;
    let native_topic = Uuid::new_v4();
    let native_topic_node: Uuid = sqlx::query_scalar(
        "WITH t AS (
             INSERT INTO public.topics(id,title) VALUES($1,'Native classification') RETURNING id,title
         )
         INSERT INTO public.memory_items
           (id,topic_id,title,resource_id,source_managed,read_only,managed_source_kind,managed_source_ref,content_hash)
         SELECT gen_random_uuid(),id,title,id::text,true,true,'topic','topic:'||id::text,repeat('0',64)
         FROM t RETURNING id",
    )
    .bind(native_topic)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("UPDATE public.topics SET memory_item_id=$1 WHERE id=$2")
        .bind(native_topic_node)
        .bind(native_topic)
        .execute(&mut *tx)
        .await?;
    let team: i32 = sqlx::query_scalar(
        "INSERT INTO public.agent_groups(name) VALUES ('Fixture team') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO public.agent_teams(agent_id,team_id) VALUES ($1,$3),($2,$3)")
        .bind(agent)
        .bind(foreign)
        .bind(team)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,agent_id,user_id,can_write)
         SELECT gen_random_uuid(),share_id,$2::integer,NULL::integer,true FROM public.documents WHERE id=$1
         UNION ALL
         SELECT gen_random_uuid(),share_id,NULL::integer,$3::integer,true FROM public.documents WHERE id=$1",
    )
    .bind(direct)
    .bind(sibling)
    .bind(owner)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.share_effective_access(share_id,agent_id,can_write)
         SELECT share_id,$2,true FROM public.documents WHERE id=$1",
    )
    .bind(direct)
    .bind(agent)
    .execute(&mut *tx)
    .await?;

    let root_item = projection(&mut tx, Some(agent), "folder", "folder", "Root").await?;
    let child_item = projection(&mut tx, Some(foreign), "folder", "folder", "Child").await?;
    let root = folder(&mut tx, foreign_owner, root_item, None).await?;
    let child = folder(&mut tx, foreign_owner, child_item, Some(root)).await?;
    sqlx::query(
        "INSERT INTO public.document_tag_assignments(id,tag_id,document_id)
         VALUES (gen_random_uuid(),$1,$2)",
    )
    .bind(child)
    .bind(direct)
    .execute(&mut *tx)
    .await?;
    let attached = projection(&mut tx, Some(agent), "attachment", "attachment", "Present").await?;
    let inactive = projection(&mut tx, Some(agent), "attachment", "attachment", "Removed").await?;
    sqlx::query(
        "INSERT INTO public.document_attachments(id,document_id,memory_item_id,active)
         VALUES (gen_random_uuid(),$1,$2,true),(gen_random_uuid(),$1,$3,false)",
    )
    .bind(direct)
    .bind(attached)
    .bind(inactive)
    .execute(&mut *tx)
    .await?;
    let mut topics = Vec::new();
    for (title, target, suggested, removed) in [
        ("Alpha", manual, false, false),
        ("beta", direct, false, false),
        ("Gamma", inherited, false, false),
        ("Source attachment", attached, false, false),
        ("Source folder", root_item, false, false),
        ("Inactive attachment", inactive, false, false),
        ("Suggested", manual, true, false),
        ("Removed link", manual, false, true),
        ("Forgotten note", deleted, false, false),
    ] {
        let id = projection(&mut tx, None, "memory", "topic", title).await?;
        sqlx::query(
            "INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,suggested,deleted_at)
             VALUES (gen_random_uuid(),$1,$2,'topic_contains',$3,CASE WHEN $4 THEN now() END)",
        )
        .bind(id)
        .bind(target)
        .bind(suggested)
        .bind(removed)
        .execute(&mut *tx)
        .await?;
        topics.push(json!({"id": id, "label": title}));
    }
    let contact = projection(&mut tx, Some(agent), "memory", "messenger_contact", "Contact").await?;
    let other_contact = projection(&mut tx, Some(sibling), "memory", "messenger_contact", "Peer").await?;
    let private = projection(&mut tx, Some(foreign), "memory", "messenger_contact", "Private").await?;
    tx.commit().await?;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")?;
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await?;
    let token = encode(
        &Header::default(),
        &json!({"sub":email,"user_id":owner,"role_id":role,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(key.as_bytes()),
    )?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/api", listener.local_addr()?);
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let actor = Actor::authenticate(&state, &HeaderMap::new(), &token).await.unwrap();
    let allow = crate::app::memory::realtime::EVENTS.allow;
    let notice = json!({"id": contact});
    let event = allow(&pool, &actor, "update", None, &notice).await?.unwrap();
    assert_eq!(event["id"], json!(contact));
    assert_eq!(event["owner_agent_id"], agent);
    assert!(event.get("title").is_none() && event.get("metadata").is_none());
    for rejected in [json!({"id": private}), json!({"id": contact,"title":"forged"}), json!({"id": direct})] {
        assert!(allow(&pool, &actor, "update", None, &rejected).await?.is_none());
    }
    let server = tokio::spawn(async move {
        let routes = crate::app::memory::routes()
            .merge(crate::app::document::routes())
            .merge(crate::app::topic::routes(false));
        axum::serve(listener, routes.with_state(state)).await
    });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let options = |id| client.get(format!("{endpoint}/memory/filter-options?agent_id={id}"));
    let read = |id| options(id).bearer_auth(&token).send();
    let chosen_contacts = json!([{"id": contact, "label": "Contact"}]);
    let sibling_contacts = json!([{"id": other_contact, "label": "Peer"}]);
    let native_choice = json!({"id": native_topic_node, "label": "Native classification"});
    let ids = [direct, inherited, root_item, child_item, attached, inactive];

    assert_eq!(options(agent).send().await?.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(read(foreign).await?.status(), StatusCode::NOT_FOUND);
    assert_eq!(read(0).await?.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let current: Value = read(agent).await?.error_for_status()?.json().await?;
    assert_eq!(current, json!({"topics": [topics[0], topics[2]], "contacts": chosen_contacts}));
    let current: Value = read(sibling).await?.error_for_status()?.json().await?;
    assert_eq!(current, json!({"topics": [topics[1]], "contacts": sibling_contacts}));
    let scoped = references(&pool, agent, &ids).await?;
    assert_eq!(scoped, [(inherited, ("document".into(), true))].into());

    let human_view = client.get(format!("{endpoint}/documents/{direct}"))
        .bearer_auth(&token).send().await?;
    assert_eq!(human_view.status(), StatusCode::OK);
    let agent_view = client.get(format!("{endpoint}/documents/{direct}?agent_id={agent}"))
        .bearer_auth(&token).send().await?;
    assert_eq!(agent_view.status(), StatusCode::FORBIDDEN);
    let classified = client
        .put(format!("{endpoint}/topics/resources/document/{native_document}"))
        .bearer_auth(&token)
        .json(&json!({
            "topic_id": native_topic,
            "expected_topic_id": null,
            "expected_lock_version": 1,
        }))
        .send().await?;
    assert_eq!(classified.status(), StatusCode::OK);
    let refreshed: Value = read(agent).await?.error_for_status()?.json().await?;
    assert_eq!(refreshed["topics"], json!([topics[0], topics[2], native_choice]));

    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,agent_id,can_write)
         SELECT gen_random_uuid(),share_id,$2,false FROM public.documents WHERE id=$1",
    )
    .bind(direct)
    .bind(agent)
    .execute(&pool)
    .await?;
    let current: Value = read(agent).await?.error_for_status()?.json().await?;
    assert_eq!(current, json!({
        "topics": [topics[0], topics[1], topics[2], native_choice, topics[3], topics[4]],
        "contacts": chosen_contacts,
    }));
    let scoped = references(&pool, agent, &ids).await?;
    assert_eq!(scoped, [
        (direct, ("document".into(), false)),
        (inherited, ("document".into(), true)),
        (root_item, ("folder".into(), false)),
        (child_item, ("folder".into(), false)),
        (attached, ("attachment".into(), false)),
    ].into());

    let mut revoke = pool.begin().await?;
    sqlx::query(
        "DELETE FROM public.share_grants WHERE agent_id=$1
           AND share_id=(SELECT share_id FROM public.documents WHERE id=$2)",
    )
    .bind(agent)
    .bind(direct)
    .execute(&mut *revoke)
    .await?;
    // Historical document projection ownership is not a current grant.
    sqlx::query("UPDATE public.memory_items SET owner_agent_id=$1 WHERE id=$2")
        .bind(agent)
        .bind(direct)
        .execute(&mut *revoke)
        .await?;
    sqlx::query("DELETE FROM public.agent_teams WHERE agent_id=$1 AND team_id=$2")
        .bind(agent)
        .bind(team)
        .execute(&mut *revoke)
        .await?;
    revoke.commit().await?;
    let current: Value = read(agent).await?.error_for_status()?.json().await?;
    assert_eq!(current, json!({"topics": [topics[0], native_choice], "contacts": chosen_contacts}));
    assert!(references(&pool, agent, &ids).await?.is_empty());
    let current: Value = read(sibling).await?.error_for_status()?.json().await?;
    assert_eq!(current["topics"], json!([topics[1]]));
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
        .bind(role)
        .execute(&pool)
        .await?;
    assert_eq!(read(agent).await?.status(), StatusCode::FORBIDDEN);
    assert!(allow(&pool, &actor, "update", None, &notice).await?.is_none());
    server.abort();
    Ok(())
}
