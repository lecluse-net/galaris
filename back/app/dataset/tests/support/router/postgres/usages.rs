use super::*;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after Rust DbAdmin synchronization"]
async fn postgres_dataset_usage_http() {
    crate::core::tls::install_default();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let (owner, token) = user(
        &pool,
        &[
            "DATASET_READ",
            "MEMORY_ACCESS",
            "AGENT_ACCESS",
            "PROCESS_READ",
        ],
    )
    .await;
    let (other, stranger) = user(&pool, &["DATASET_READ"]).await;
    let id = Uuid::new_v4();
    let legacy = Uuid::new_v4();
    let source = Uuid::new_v4();
    let uri = format!("data://{id}");
    let alias = format!("document://{legacy}");
    for (doc, human, format, text) in [
        (id, owner, "data", "[]"),
        (legacy, owner, "dataset", "[]"),
        (source, owner, "text", alias.as_str()),
        (Uuid::new_v4(), other, "text", uri.as_str()),
    ] {
        sqlx::query(
            "WITH cfg AS (INSERT INTO public.share_configs(id,resource_kind)
             VALUES(gen_random_uuid(),'document') RETURNING id)
             INSERT INTO public.documents(id,owner_user_id,share_id,share_kind,title,document_format,
                provider_code,resource_id,content,media_type,content_hash)
             SELECT $1,$2,cfg.id,'document','Synthetic reference',$3,'native',$4,$5,$6,'fixture' FROM cfg",
        )
        .bind(doc).bind(human).bind(format).bind(doc.to_string()).bind(text)
        .bind(if format == "text" { "text/html" } else { "application/json" })
        .execute(&pool).await.unwrap();
    }
    sqlx::query("INSERT INTO public.dataset_aliases(id,dataset_id,legacy_document_id,source_revision,source_hash)
        VALUES(gen_random_uuid(),$1,$2,1,'synthetic')")
        .bind(id).bind(legacy).execute(&pool).await.unwrap();
    let mut visible_agent = 0;
    for human in [owner, other] {
        let marker = Uuid::new_v4().simple().to_string();
        let agent: i32 = sqlx::query_scalar(
            "WITH t AS (INSERT INTO public.titles(label,gender) VALUES($1,'X') RETURNING id),
             p AS (INSERT INTO public.llm_profiles(code,label,created_at,updated_at)
                   VALUES($1,'Synthetic usage',now(),now()) RETURNING id)
             INSERT INTO public.agents(user_id,title_id,first_name,last_name,code,profile_id)
             SELECT $2,t.id,'Synthetic','Usage',$1,p.id FROM t,p RETURNING id",
        )
        .bind(&marker)
        .bind(human)
        .fetch_one(&pool)
        .await
        .unwrap();
        if human == owner {
            visible_agent = agent;
        }
        sqlx::query(
            "INSERT INTO public.llm_calls(id,agent_id,started_at,created_at,updated_at,status,
                provider_name,effective_model,requested_model,stream,request_messages,prompt,
                system_prompt,response_text,reasoning,tool_calls,usage,input_tokens,output_tokens,
                total_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,duration)
             SELECT gen_random_uuid(),$1,now(),now(),now(),'success','Synthetic','test','test',
                false,'[]','','','','',$2,'{}',0,0,0,0,0,0,0 FROM generate_series(1,2)",
        )
        .bind(agent)
        .bind(json!([{"uri":uri}]))
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "WITH cfg AS (INSERT INTO public.share_configs(id,resource_kind)
                VALUES(gen_random_uuid(),'process') RETURNING id),
             svc AS (INSERT INTO public.services(code,label,description,connection_schema)
                VALUES($1,'Synthetic','','{}') RETURNING id),
             def AS (INSERT INTO public.process_definitions(service_id,engine_process_id,label,code,
                bpmn_xml,owner_user_id,share_id,share_kind)
                SELECT svc.id,$1,$1,$1,$2,$3,cfg.id,'process' FROM svc,cfg RETURNING id),
             run AS (INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,
                correlation_id,callback_token)
                SELECT gen_random_uuid(),id,$4,'galaris',$1,'synthetic' FROM def RETURNING id)
             INSERT INTO public.process_run_files(id,run_id,uri)
                SELECT gen_random_uuid(),id,$5 FROM run",
        )
        .bind(&marker)
        .bind(format!("<fixture>{uri}</fixture>"))
        .bind(human)
        .bind(agent)
        .bind(&alias)
        .execute(&pool)
        .await
        .unwrap();
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/datasets/{id}/usages",
        listener.local_addr().unwrap()
    );
    let app = routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let get = |query: &str| {
        client
            .get(format!("{url}{query}"))
            .bearer_auth(&token)
            .send()
    };
    assert_eq!(
        client
            .get(&url)
            .bearer_auth(&stranger)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get("?kind=other").await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        get("?page_size=0").await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let docs = value(get("").await.unwrap(), StatusCode::OK).await;
    assert_eq!(
        value(get("?page_size=501").await.unwrap(), StatusCode::OK).await["items"],
        docs["items"]
    );
    assert_eq!(docs["total"], 1);
    assert_eq!(docs["items"][0]["id"], format!("document:{source}"));
    let agents = value(get("?kind=agents").await.unwrap(), StatusCode::OK).await;
    assert_eq!(agents["total"], 1);
    assert_eq!(agents["items"][0]["id"], format!("agent:{visible_agent}"));
    for (page, relation) in [(1, "process_definition"), (2, "process_run")] {
        let response = value(
            get(&format!("?kind=processes&page_size=1&page={page}"))
                .await
                .unwrap(),
            StatusCode::OK,
        )
        .await;
        assert_eq!(response["total"], 2);
        assert_eq!(response["items"][0]["relation"], relation);
    }
    sqlx::query("DELETE FROM public.role_privileges rp USING public.assignments a, public.privileges p
        WHERE a.user_id=$1 AND rp.role_id=a.role_id AND rp.privilege_id=p.id AND p.code<>'DATASET_READ'")
        .bind(owner).execute(&pool).await.unwrap();
    for kind in ["documents", "agents", "processes"] {
        let response = value(get(&format!("?kind={kind}")).await.unwrap(), StatusCode::OK).await;
        assert_eq!(response, json!({"total":0,"items":[],"kind":kind}));
    }
    server.abort();
}
