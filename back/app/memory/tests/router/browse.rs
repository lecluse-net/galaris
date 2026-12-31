use super::{library_state::seed_reader, *};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_browse_libraries_use_live_sources_and_point_calendar()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let expected_degradation = if crate::app::inference::configured_embeddings::current(&mut tx).await?.is_some() {
        "embedding_index_empty"
    } else {
        "embedding_not_configured"
    };
    let (agent, owner, email) = seed_agent(&mut tx).await?;
    let (foreign, _, _) = seed_agent(&mut tx).await?;
    let role = seed_reader(&mut tx, owner, &["MEMORY_ACCESS", "DOCUMENT_EDIT"]).await?;
    let plain = seed_memory(&mut tx, agent).await?;
    let calendar = seed_memory(&mut tx, agent).await?;
    let expired = seed_memory(&mut tx, agent).await?;
    let foreign_note = seed_memory(&mut tx, foreign).await?;
    // Topics and shared Documents created by other suites can legitimately
    // appear in this library. Keep page counts local to this scenario.
    let scope = format!("library-{}", Uuid::new_v4().simple());
    sqlx::query("UPDATE public.memory_items SET keywords=$2 WHERE id=ANY($1)")
        .bind(&[plain, calendar, expired, foreign_note][..]).bind(json!([scope])).execute(&mut *tx).await?;
    sqlx::query("UPDATE public.memory_items SET title='B regular',keywords=$2,
                 last_accessed_at='2025-01-03T12:00:00Z',access_count=7 WHERE id=$1")
        .bind(plain).bind(json!(["fixture",scope])).execute(&mut *tx).await?;
    sqlx::query(r#"UPDATE public.memory_items SET title='C calendar',
        temporal='{"year":2026,"month":2,"day":2}' WHERE id=$1"#)
        .bind(calendar).execute(&mut *tx).await?;
    sqlx::query("UPDATE public.memory_items SET valid_until='2020-01-01T00:00:00Z' WHERE id=$1")
        .bind(expired).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.memory_sources(id,item_id,source_kind,source_ref)
         VALUES(gen_random_uuid(),$1,'synthetic','synthetic:observation')",
    ).bind(plain).execute(&mut *tx).await?;
    tx.commit().await?;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")?;
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await?;
    let token = encode(
        &Header::default(),
        &json!({"sub":email,"user_id":owner,"role_id":role,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
    )?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/api", listener.local_addr()?);
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        let routes = crate::app::memory::routes().merge(crate::app::document::routes());
        axum::serve(listener, routes.with_state(state)).await
    });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let documents = format!("{endpoint}/documents");
    let browse = format!("{endpoint}/memory/browse");
    let send = |body: Value| client.post(&browse).bearer_auth(&token).json(&body).send();
    let lexical = json!({"agent_id":agent,"query":"  REGULAR  ","node_kinds":["memory"]});
    let found: Value = send(lexical).await?.error_for_status()?.json().await?;
    assert_eq!(found["query"], "REGULAR");
    assert_eq!(found["total"], 1);
    assert_eq!(found["hits"][0]["item"]["id"], json!(plain));
    assert!(found["hits"][0]["score"].as_f64().unwrap() > 0.0);
    let recalled: Value = send(json!({"agent_id":agent,"query":"unmatched",
        "recall_query":"Regul","keyword":scope})).await?.error_for_status()?.json().await?;
    assert_eq!(recalled["query"], "unmatched");
    assert_eq!(recalled["total"], 1);
    assert_eq!(recalled["hits"][0]["item"]["id"], json!(plain));
    assert!(recalled["hits"][0]["score"].as_f64().unwrap() >= 1.0);
    let recalled: Value = send(json!({"agent_id":agent,"query":"regular",
        "recall_query":"my invoices"})).await?.error_for_status()?.json().await?;
    assert_eq!(recalled["total"], 0);
    for (query, total) in [
        ("confirmee".to_owned(), 2), // folded body, excluding expired and foreign notes
        ("fixture".to_owned(), 1), // indexed keyword
        ("egul".to_owned(), 1), // literal substring
        ("reg%lar".to_owned(), 0),
        (format!("memory://{plain}"), 1),
        (format!("memory://{expired}"), 0),
        (format!("see memory://{foreign_note}"), 0),
        ("my invoices OR regular".to_owned(), 0),
    ] {
        let results: Value = send(json!({"agent_id":agent,"query":query}))
            .await?.error_for_status()?.json().await?;
        assert_eq!(results["total"], total, "{query}");
    }
    let ranked: Value = send(json!({"agent_id":agent,"query":format!("observation memory://{calendar}"),
        "limit":1})).await?.error_for_status()?.json().await?;
    assert_eq!(ranked["hits"][0]["item"]["id"], json!(calendar));
    assert_eq!(ranked["hits"][0]["score"].as_f64(), Some(100.0));
    sqlx::query("UPDATE public.memory_items SET search_text=repeat('étoile ',160) || 'Café boréal' WHERE id=$1")
        .bind(plain).execute(&pool).await?;
    let long: Value = send(json!({"agent_id":agent,"query":"boreal"}))
        .await?.error_for_status()?.json().await?;
    assert!(long["hits"][0]["excerpt"].as_str().unwrap().ends_with("Café boréal"));
    let direct: Value = send(json!({"agent_id":agent,"query":format!("memory://{plain}"),"hybrid":true}))
        .await?.error_for_status()?.json().await?;
    assert_eq!(direct["hits"][0]["item"]["id"], json!(plain));
    assert!(direct["degradation_reason"].is_null());
    let target = "2026-02-02T09:30:15Z";
    let request = json!({
        "agent_id":agent,"hybrid":true,"query":"","temporal":{"target_at":target,"lookahead_hours":0},
        "limit":2,"offset":0,"sort_by":"title","sort_desc":false,
        "node_kinds":[],"keyword":scope,"filter_topic_item_id":null,"filter_contact_item_id":null,
    });
    assert_eq!(client.post(&browse).json(&request).send().await?.status(), StatusCode::UNAUTHORIZED);
    let doc: Value = client.post(&documents).bearer_auth(&token)
        .json(&json!({"owner_kind":"user","owner_id":owner,"title":"A new document"}))
        .send().await?.error_for_status()?.json().await?;
    let doc_id: Uuid = serde_json::from_value(doc["id"].clone())?;
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,agent_id,can_write)
         SELECT gen_random_uuid(),share_id,$2,false FROM public.documents WHERE id=$1",
    ).bind(doc_id).bind(agent).execute(&pool).await?;
    sqlx::query(
        "UPDATE public.documents SET keywords=$2,metadata=jsonb_build_object('document_only','not a Memory field')
         WHERE id=$1",
    ).bind(doc_id).bind(json!([scope])).execute(&pool).await?;

    let response = send(request.clone()).await?;
    let status = response.status();
    let first: Value = response.json().await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["total"], 3);
    assert_eq!(first["has_more"], true);
    assert_eq!(first["hits"][0]["item"]["id"], json!(doc_id));
    assert_eq!(first["hits"][0]["item"]["access"], json!({"can_read":true,"can_write":false}));
    assert!(first["hits"][0]["item"].get("payload").is_none());
    let mut union = request.clone();
    union["hybrid"] = json!(false);
    union["query"] = json!("document");
    let union: Value = send(union).await?.error_for_status()?.json().await?;
    assert_eq!(union["total"], 2);
    assert_eq!(union["hits"][0]["item"]["id"], json!(doc_id));
    assert_eq!(union["hits"][1]["item"]["id"], json!(calendar));
    let mut personal = request.clone();
    personal["query"] = json!("my invoices OR regular");
    let personal: Value = send(personal).await?.error_for_status()?.json().await?;
    assert_eq!(personal["total"], 1);
    assert_eq!(personal["hits"][0]["item"]["id"], json!(calendar));
    assert!(personal["degradation_reason"].is_null());
    let mut hybrid = request.clone();
    hybrid["query"] = json!("boreal unrelated");
    hybrid["limit"] = json!(1);
    let results: Value = send(hybrid.clone()).await?.error_for_status()?.json().await?;
    assert_eq!(results["degradation_reason"], expected_degradation);
    assert_eq!(results["total"], 2);
    assert_eq!(results["has_more"], true);
    assert_eq!(results["hits"][0]["item"]["id"], json!(plain));
    hybrid["offset"] = json!(1);
    let second: Value = send(hybrid.clone()).await?.error_for_status()?.json().await?;
    assert_eq!(second["has_more"], false);
    assert_eq!(second["hits"][0]["item"]["id"], json!(calendar));
    hybrid["offset"] = json!(0);
    hybrid["query"] = json!("nonexistent");
    hybrid["filter_topic_item_id"] = json!(Uuid::new_v4());
    let forced: Value = send(hybrid).await?.error_for_status()?.json().await?;
    assert_eq!(forced["total"], 1);
    assert_eq!(forced["hits"][0]["item"]["id"], json!(calendar));
    assert!(first["hits"][0]["item"]["metadata"].get("document_only").is_none());
    assert_eq!(first["hits"][1]["item"]["id"], json!(plain));
    assert_eq!(first["hits"][1]["source_refs"], json!(["synthetic:observation"]));
    let mut next = request.clone();
    next["offset"] = json!(2);
    let next: Value = send(next).await?.error_for_status()?.json().await?;
    assert_eq!(next["total"], 3);
    assert_eq!(next["has_more"], false);
    assert_eq!(next["hits"][0]["item"]["id"], json!(calendar));
    assert_eq!(next["hits"][0]["item"]["temporal"], json!({
        "year":2026,"month":2,"day":2,"weekday":null,"hour":null,"minute":null
    }));
    let matched: chrono::DateTime<Utc> = serde_json::from_value(next["hits"][0]["temporal_match_at"].clone())?;
    assert_eq!(matched.to_rfc3339_opts(chrono::SecondsFormat::Secs, true), target);

    // The initial list prioritizes calendar hits, then recent reads. Pagination
    // must preserve the complete hit, including live access and source references.
    let mut list = request.clone();
    list["sort_by"] = Value::Null;
    let recent: Value = send(list.clone()).await?.error_for_status()?.json().await?;
    assert_eq!(recent["total"], 3);
    assert_eq!(recent["hits"], json!([next["hits"][0], first["hits"][1]]));
    list["offset"] = json!(2);
    for sort in [Value::Null, json!("owner")] {
        list["sort_by"] = sort;
        let last: Value = send(list.clone()).await?.error_for_status()?.json().await?;
        assert_eq!(last["hits"], json!([first["hits"][0]]));
        assert_eq!(last["has_more"], false);
    }
    list["offset"] = json!(3);
    let empty: Value = send(list).await?.error_for_status()?.json().await?;
    assert_eq!(empty["total"], 3);
    assert_eq!(empty["hits"], json!([]));

    let mut keyword = request.clone();
    keyword["keyword"] = json!("fixture");
    let keyword: Value = send(keyword).await?.error_for_status()?.json().await?;
    assert_eq!(keyword["total"], 2);
    assert_eq!(keyword["hits"][0]["item"]["id"], json!(plain));
    assert_eq!(keyword["hits"][1]["item"]["id"], json!(calendar));
    let mut foreign_scope = request.clone();
    foreign_scope["agent_id"] = json!(foreign);
    assert_eq!(send(foreign_scope).await?.status(), StatusCode::NOT_FOUND);

    // Both edit and ownership are live even if a historical index row remains.
    sqlx::query(
        "INSERT INTO public.memory_items(id,owner_agent_id,node_kind,resource_id,title,content_hash)
         VALUES($1,$2,'document','legacy-document','Old copy',repeat('0',64))",
    ).bind(doc_id).bind(agent).execute(&pool).await?;
    let updated = client.patch(format!("{documents}/{doc_id}")).bearer_auth(&token)
        .header("x-editorial-profile-version", "1")
        .json(&json!({"title":"A updated document École","expected_revision":1,"expected_lock_version":1,
                      "payload":{"text":"<p>Synthetic revised document</p>"}}))
        .send().await?;
    let status = updated.status();
    assert_eq!(status, StatusCode::OK, "{}", updated.text().await?);
    let edited: Value = send(request.clone()).await?.error_for_status()?.json().await?;
    assert_eq!(edited["hits"][0]["item"]["title"], "A updated document École");
    assert_eq!(edited["hits"][0]["item"]["document_revision"], 2);

    // The current Document is authoritative, even with a stale graph companion.
    let mut accented = request.clone();
    accented["query"] = json!("budget école");
    let found: Value = send(accented.clone()).await?.error_for_status()?.json().await?;
    assert_eq!(found["total"], 2);
    assert_eq!(found["hits"][0]["item"]["id"], json!(doc_id));
    assert_eq!(found["hits"][1]["item"]["id"], json!(calendar));
    for (query, expected) in [("ecole", 1), ("Old copy", 0)] {
        let page: Value = send(json!({"agent_id":agent,"query":query,"node_kinds":["document"]}))
            .await?.error_for_status()?.json().await?;
        assert_eq!(page["total"], expected, "{query}");
    }

    let mut topic_nodes = Vec::new();
    for label in ["Old fixture topic", "Current fixture topic"] {
        let topic = Uuid::new_v4();
        let node: Uuid = sqlx::query_scalar(
            "WITH t AS (INSERT INTO public.topics(id,title) VALUES($1,$2) RETURNING id,title)
             INSERT INTO public.memory_items
               (id,topic_id,title,resource_id,source_managed,read_only,managed_source_kind,managed_source_ref,content_hash,keywords)
             SELECT gen_random_uuid(),id,title,id::text,true,true,'topic','topic:'||id::text,repeat('0',64),$3
             FROM t RETURNING id",
        ).bind(topic).bind(label).bind(json!([scope])).fetch_one(&pool).await?;
        sqlx::query("UPDATE public.topics SET memory_item_id=$1 WHERE id=$2")
            .bind(node).bind(topic).execute(&pool).await?;
        topic_nodes.push((topic, node));
    }
    sqlx::query("UPDATE public.documents SET topic_id=$2 WHERE id=$1")
        .bind(doc_id).bind(topic_nodes[1].0).execute(&pool).await?;
    sqlx::query(
        "INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,projection_key,projection_version)
         VALUES(gen_random_uuid(),$1,$2,'topic_contains','memory.topic_membership',1)",
    ).bind(topic_nodes[0].1).bind(doc_id).execute(&pool).await?;
    for (node, expected) in [(topic_nodes[0].1, 0), (topic_nodes[1].1, 1)] {
        let page: Value = send(json!({"agent_id":agent,"node_kinds":["document"],"filter_topic_item_id":node}))
            .await?.error_for_status()?.json().await?;
        assert_eq!(page["total"], expected);
        let scoped: Value = send(json!({"agent_id":agent,"node_kinds":["document"],"topic_item_id":node,
            "keyword":scope,"hybrid":true,"query":"école"})).await?.error_for_status()?.json().await?;
        assert_eq!(scoped["total"], expected, "{scoped}");
        if expected != 0 {
            assert_eq!(scoped["hits"][0]["item"]["id"], json!(doc_id));
        }
    }

    sqlx::query(
        "DELETE FROM public.share_grants
         WHERE agent_id=$1 AND share_id=(SELECT share_id FROM public.documents WHERE id=$2)",
    ).bind(agent).bind(doc_id).execute(&pool).await?;
    let revoked: Value = send(request.clone()).await?.error_for_status()?.json().await?;
    // The two public Topic projections are also ordinary browse candidates.
    assert_eq!(revoked["total"], 4);
    assert_eq!(revoked["hits"][0]["item"]["id"], json!(plain));
    let revoked_search: Value = send(accented).await?.error_for_status()?.json().await?;
    assert_eq!(revoked_search["total"], 1);
    assert_eq!(revoked_search["hits"][0]["item"]["id"], json!(calendar));

    // Filtering the parent out must not permit reading its attached reference.
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,agent_id,can_write)
         SELECT gen_random_uuid(),share_id,$2,false FROM public.documents WHERE id=$1",
    ).bind(doc_id).bind(agent).execute(&pool).await?;
    sqlx::query(r#"UPDATE public.documents
        SET metadata=metadata || '{"evidence_validator":"conversation"}'::jsonb WHERE id=$1"#)
        .bind(doc_id).execute(&pool).await?;
    let mut evidence_tx = pool.begin().await?;
    let proof = super::dream_sources::seed_external_analysis_evidence(&mut evidence_tx, agent).await?;
    let external_service = proof["source_evidence"][0]["uri"].as_str().unwrap()
        .split_once("://").unwrap().0.to_owned();
    sqlx::query(
        "INSERT INTO public.document_sources(id,document_id,source_kind,source_ref,metadata)
         VALUES(gen_random_uuid(),$1,'synthetic','synthetic:provider-analysis',$2)",
    )
    .bind(doc_id)
    .bind(proof)
    .execute(&mut *evidence_tx)
    .await?;
    evidence_tx.commit().await?;
    let attachment: Uuid = sqlx::query_scalar(
        "INSERT INTO public.memory_items(id,owner_agent_id,node_kind,resource_id,title,source_managed,
           managed_source_kind,managed_source_ref,read_only,content_hash)
         VALUES(gen_random_uuid(),$1,'attachment','fixture-attachment','Fixture attachment',true,
           'attachment','synthetic:attachment',true,repeat('0',64)) RETURNING id",
    ).bind(agent).fetch_one(&pool).await?;
    let attach = async |parent| {
        sqlx::query("INSERT INTO public.document_attachments(id,document_id,memory_item_id)
                     VALUES(gen_random_uuid(),$1,$2)")
            .bind(parent).bind(attachment).execute(&pool).await
    };
    attach(doc_id).await?;
    let attachments = json!({"agent_id":agent,"node_kinds":["attachment"]});
    let unresolved: Value = send(attachments.clone()).await?.error_for_status()?.json().await?;
    assert_eq!(unresolved["total"], 0);
    assert_eq!(unresolved["hits"], json!([]));
    let mixed: Value = send(request.clone()).await?.error_for_status()?.json().await?;
    assert_eq!(mixed["total"], 4);
    assert_eq!(mixed["hits"][0]["item"]["id"], json!(plain));
    sqlx::query("UPDATE public.services SET messenger_config=NULL WHERE code=$1")
        .bind(&external_service).execute(&pool).await?;
    let retired_source: Value = send(attachments.clone()).await?.error_for_status()?.json().await?;
    assert_eq!(retired_source["total"], 0);
    assert_eq!(retired_source["hits"], json!([]));
    sqlx::query(r#"UPDATE public.services SET messenger_config='{"service":"telegram","settings":{},"param_map":{}}'
         WHERE code=$1"#).bind(&external_service).execute(&pool).await?;

    let supporting: Value = client.post(&documents).bearer_auth(&token)
        .json(&json!({"owner_kind":"agent","owner_id":agent,"actor_agent_id":agent,
                     "title":"Independent parent"}))
        .send().await?.error_for_status()?.json().await?;
    attach(serde_json::from_value::<Uuid>(supporting["id"].clone())?).await?;
    let shared_attachment: Value = send(attachments).await?.error_for_status()?.json().await?;
    assert_eq!(shared_attachment["hits"][0]["item"]["id"], json!(attachment));
    assert_eq!(shared_attachment["hits"][0]["item"]["access"], json!({"can_read":true,"can_write":false}));

    sqlx::query(
        "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,source_managed,
          managed_source_kind,managed_source_ref,read_only,content_hash,keywords,metadata)
         VALUES(gen_random_uuid(),$1,'fixture-provider','Z needs live evidence',true,
          'media_analysis',$3,true,repeat('0',64),$4,
          jsonb_build_object('runtime','internal','sources',
            jsonb_build_object($2::text,repeat('0',64))))",
    ).bind(agent).bind(format!("{external_service}://fixture.mp3")).bind(&scope).bind(json!([scope])).execute(&pool).await?;
    let mut first_only = request.clone();
    first_only["limit"] = json!(1);
    first_only["node_kinds"] = json!(["memory"]);
    assert_eq!(send(first_only).await?.status(), StatusCode::OK);
    let only_managed = json!({"agent_id":agent,"query":"","node_kinds":["memory"],"keyword":scope,
        "sort_by":"title","sort_desc":true,"limit":1});
    // A Messenger-only Service provides no checksum for external attachments.
    let unchecked: Value = send(only_managed.clone()).await?.error_for_status()?.json().await?;
    assert_eq!(unchecked["hits"], json!([]));
    sqlx::query(r#"UPDATE public.services SET file_share_config='{"service":"affine","settings":{},"param_map":{}}'
         WHERE code=$1"#).bind(&external_service).execute(&pool).await?;
    let unchecked: Value = send(only_managed.clone()).await?.error_for_status()?.json().await?;
    assert_eq!(unchecked["hits"], json!([]));
    sqlx::query("UPDATE public.services SET file_share_config=$2 WHERE code=$1")
        .bind(&external_service).bind(json!({"service":option_env!("WEB_DAV_PROTOCOL"),"settings":{},"param_map":{}})).execute(&pool).await?;
    let unavailable: Value = send(only_managed.clone()).await?.error_for_status()?.json().await?;
    assert_eq!(unavailable["hits"], json!([]));
    let mut mixed = only_managed.clone();
    mixed["limit"] = json!(50);
    let admitted: Value = send(mixed).await?.error_for_status()?.json().await?;
    assert!(admitted["hits"].as_array().unwrap().iter().any(|hit| hit["item"]["id"] == json!(plain)));
    assert!(!admitted.to_string().contains("Z needs live evidence"));
    sqlx::query("UPDATE public.connections SET active=false
                 WHERE agent_id=$1 AND service_id=(SELECT id FROM public.services WHERE code=$2)")
        .bind(agent).bind(&external_service).execute(&pool).await?;
    let disconnected: Value = send(only_managed).await?.error_for_status()?.json().await?;
    assert_eq!(disconnected["hits"], json!([]));
    let mut explicit_plain = request;
    explicit_plain["node_kinds"] = json!(["memory"]);
    explicit_plain["exclude_source_managed"] = json!(true);
    assert_eq!(send(explicit_plain).await?.status(), StatusCode::OK);
    // The scoped contact is eligible for a possessive request only. An
    // unrelated note and another contact's note must stay outside strict scope.
    let mut tx = pool.begin().await?;
    let contact = seed_memory(&mut tx, agent).await?;
    let other = seed_memory(&mut tx, agent).await?;
    let owned = seed_memory(&mut tx, agent).await?;
    let unrelated = seed_memory(&mut tx, agent).await?;
    let tag = format!("context-{}", Uuid::new_v4().simple());
    sqlx::query("UPDATE public.memory_items SET keywords=$2 WHERE id=ANY($1)")
        .bind(&[contact, other, owned, unrelated][..]).bind(json!([tag])).execute(&mut *tx).await?;
    sqlx::query("UPDATE public.memory_items SET title='Personne',search_text='Personne',
            source_managed=true,managed_source_kind='messenger_contact',managed_source_ref=id::text,
            read_only=true WHERE id=ANY($1)")
        .bind(&[contact, other][..]).execute(&mut *tx).await?;
    for (who, note) in [(contact, owned), (other, unrelated)] {
        sqlx::query("INSERT INTO public.memory_contact_items
            (id,owner_agent_id,contact_item_id,item_id,source_kind,source_ref)
            VALUES(gen_random_uuid(),$1,$2,$3,'manual',$4)")
            .bind(agent).bind(who).bind(note).bind(note.to_string()).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    for (query, expected) in [
        ("observation", Some(owned)), ("mes coordonnées", Some(contact)),
        ("my address book", None), ("mon numéro de dossier", None),
    ] {
        let page: Value = send(json!({"agent_id":agent,"keyword":tag,"query":query,"hybrid":true,
            "contact_item_id":contact,"strict_contact_scope":true}))
            .await?.error_for_status()?.json().await?;
        assert_eq!(page["total"], usize::from(expected.is_some()), "{page}");
        if expected == Some(contact) {
            assert!(page["degradation_reason"].is_null());
        }
        if let Some(id) = expected {
            assert_eq!(page["hits"][0]["item"]["id"], json!(id));
        }
    }
    let forged: Value = send(json!({"agent_id":agent,"keyword":tag,"query":"my email","hybrid":true,
        "contact_item_id":owned})).await?.error_for_status()?.json().await?;
    assert_eq!(forged["total"], 0);
    server.abort();
    Ok(())
}
