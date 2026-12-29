use std::{fs, path::PathBuf};

use super::*;

const ROOT: &str = "galaris://";
const DOCS: &str = "galaris://documentation/";
const FRENCH_DOCS: &str = "galaris://documentation/docs/fr/";
const SOURCE: &str = "galaris://documentation/docs/fr/%C3%89toile%20%232.md";
const FIRST_SOURCE: &str = "# Étoile\n\nUne source documentaire synthétique.";

struct CorpusFixture(PathBuf);

impl CorpusFixture {
    fn new() -> Self {
        let parent = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target"));
        let root = parent.join(format!("mcp-doc-navigation-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(root.join("docs/fr")).unwrap();
        fs::write(root.join("docs/fr/Étoile #2.md"), FIRST_SOURCE).unwrap();
        fs::write(
            root.join("docs/fr/Comète.md"),
            "# Comète\n\nDeuxième source.",
        )
        .unwrap();
        Self(root)
    }

    fn sources(&self) -> Sources {
        Sources::fixture(self.0.clone())
    }
}

impl Drop for CorpusFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL initialized by Rust DbAdmin"]
async fn postgres_mcp_documentation_navigation_checks_both_grants_and_refreshes_stale_cursors()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await?;
    assert_eq!(database, "rust_test");
    let tag = Uuid::new_v4().simple();
    let agent_code = format!("doc-nav-{tag}");
    let token = format!("synthetic-{}", Uuid::new_v4().simple());
    let mut tx = pool.begin().await?;
    let agent: i32 = sqlx::query_scalar(
        "WITH manager AS (
             INSERT INTO public.users (email,hashed_password,is_active)
             VALUES ($1,'synthetic',true) RETURNING id
         ), title AS (
             INSERT INTO public.titles (label,gender) VALUES ('Synthetic Navigator','N') RETURNING id
         ) INSERT INTO public.agents (code,user_id,title_id,first_name,last_name,avatar)
           SELECT $2,manager.id,title.id,'Synthetic','Navigator',decode('474946383961','hex')
           FROM manager CROSS JOIN title
           RETURNING id",
    )
    .bind(format!("doc-nav-{tag}@example.invalid"))
    .bind(&agent_code)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.agent_mcp_tokens (agent_id,token_encrypted,token_hash,enabled,hidden)
         VALUES ($1,'synthetic',$2,true,false)",
    )
    .bind(agent)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(&mut *tx)
    .await?;
    let connect = "INSERT INTO public.connections (service_id,agent_id,active)
                   SELECT id,$1,true FROM public.services WHERE code=$2 RETURNING id";
    let files: i32 = sqlx::query_scalar(connect)
        .bind(agent)
        .bind("file_sharing")
        .fetch_one(&mut *tx)
        .await?;
    let catalogue: i32 = sqlx::query_scalar(connect)
        .bind(agent)
        .bind("galaris")
        .fetch_one(&mut *tx)
        .await?;
    let (goal, cycle) = crate::app::mcp::seed_goal(&mut tx, agent).await?;
    let topic_account: i32 = sqlx::query_scalar(connect)
        .bind(agent)
        .bind("topic")
        .fetch_one(&mut *tx)
        .await?;
    let topic = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.topics(id,title,description) VALUES ($1,$2,'A synthetic topic')",
    )
    .bind(topic)
    .bind(format!("Topic {tag}"))
    .execute(&mut *tx)
    .await?;
    let work = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.work (id,agent_id,label,status,ai,cost)
         VALUES ($1,$2,'Synthetic inventory report','SUCCESS',true,0)",
    )
    .bind(work)
    .bind(agent)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    policy(&pool, catalogue, "documentation_catalog", "disabled").await?;

    let source = CorpusFixture::new();
    let (client, base, server) = listener(pool.clone(), Some(source.sources())).await;
    let url = format!("{base}/{agent_code}");
    let call = |name, args| invoke(&client, &url, &token, name, args);
    let registry = response(
        legacy(&client, &url, &token, "tools/list", json!({})),
        StatusCode::OK,
    )
    .await;
    let tools = registry["result"]["tools"].as_array().unwrap();
    for name in ["file_list", "file_info", "file_schemes", "file_search"] {
        let definition = tools.iter().find(|tool| tool["name"] == name).unwrap();
        assert_eq!(definition["annotations"]["readOnlyHint"], true);
    }
    let root = output(call("file_info", json!({"uri": ROOT})).await);
    assert_eq!(root["uri"], ROOT);
    assert_eq!(root["entry_name"], "galaris");
    assert_eq!(root["capabilities"], json!(["info", "list"]));
    let public_root = output(call("file_list", json!({"uri": ROOT})).await);
    assert_eq!(call("file_list", json!({})).await["isError"], true);
    assert_eq!(call("file_list", json!({"cursor":"foreign"})).await["isError"], true);
    assert_eq!(public_root["entries"][0]["uri"], "galaris://agent/");
    assert_eq!(public_root["entries"][2]["uri"], "galaris://work/");
    for uri in ["galaris://skill/", "galaris://processes/"] {
        assert!(
            public_root["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["uri"] == uri)
        );
    }
    process_navigation(&pool, &client, &url, &token, agent, files).await?;
    let topic_uri = format!("galaris://topic/{topic}");
    // This manager has no Document privileges. Resource discovery follows
    // the live File Sharing grant and the target provider's own authority.
    let catalogue_page = output(call("file_schemes", json!({})).await);
    let schemes = catalogue_page["schemes"].as_array().unwrap();
    assert!(schemes.iter().any(|entry| entry["scheme"] == "galaris"));
    assert!(
        !schemes
            .iter()
            .any(|entry| matches!(entry["scheme"].as_str(), Some("document" | "data")))
    );
    for uri in ["document://", "data://", "memory://"] {
        failed(
            call("file_search", json!({"uri":uri,"query":tag.to_string()})).await,
            "Tool not available",
        );
    }
    let role: i32 = sqlx::query_scalar(
        "WITH role AS (INSERT INTO public.roles(code) VALUES($1) RETURNING id),
         assigned AS (INSERT INTO public.assignments(user_id,role_id,is_default)
         SELECT user_id,role.id,true FROM public.agents,role WHERE agents.id=$2)
         INSERT INTO public.role_privileges(role_id,privilege_id)
         SELECT role.id,p.id FROM role,public.privileges p WHERE p.code='MEMORY_ACCESS'
         RETURNING role_id",
    )
    .bind(format!("memory-{tag}"))
    .bind(agent)
    .fetch_one(&pool)
    .await?;
    let page = output(call("file_schemes", json!({})).await);
    assert!(
        page["schemes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["scheme"] == "memory")
    );
    let recall = json!({"uri":"memory://","query":"Synthetic recall"});
    let page = output(call("file_search", recall.clone()).await);
    assert_eq!(page["hits"], json!([]));
    let html = "<p>Quartzpetal</p><p>Été</p>";
    let memory =
        crate::app::memory::seed_private_text(&mut *pool.acquire().await?, agent, html).await?;
    let hits = output(
        call(
            "file_search",
            json!({"uri":"memory://","query":"quartzpetal"}),
        )
        .await,
    );
    let found = &hits["hits"][0]["resource"];
    let memory_uri = format!("memory://{memory}");
    assert_eq!(found["uri"], memory_uri);
    let info = output(
        call(
            "file_info",
            json!({"uri":memory_uri,"include_checksum":true}),
        )
        .await,
    );
    assert_eq!(
        info["checksum"],
        hex::encode(Sha256::digest(html.as_bytes()))
    );
    assert_eq!(info["size"], html.len());
    let args = json!({"uri":memory_uri,"offset":1});
    let text = output(call("file_read", args.clone()).await);
    assert_eq!(text["content"], "<p>Été</p>");
    assert_eq!(text["offset_unit"], "block");
    assert_eq!(text["total"], 2);
    policy(&pool, files, "file_read", "disabled").await?;
    failed(call("file_read", args.clone()).await, "Tool not available");
    let info = output(call("file_info", json!({"uri":memory_uri})).await);
    assert_eq!(info["capabilities"], json!(["info"]));
    policy(&pool, files, "file_read", "enabled").await?;
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
        .bind(role)
        .execute(&pool)
        .await?;
    failed(call("file_search", recall).await, "Tool not available");
    failed(call("file_read", args).await, "Tool not available");
    failed(
        call("file_info", json!({"uri":memory_uri})).await,
        "Tool not available",
    );
    let search = json!({"uri":"galaris://topic/","query":tag.to_string()});
    let matches = output(call("file_search", search.clone()).await);
    assert_eq!(matches["hits"][0]["resource"]["uri"], topic_uri);
    policy(&pool, files, "file_search", "disabled").await?;
    failed(
        call("file_search", search.clone()).await,
        "Tool not available",
    );
    policy(&pool, files, "file_search", "enabled").await?;
    let topics = output(call("file_list", json!({"uri":"galaris://topic/"})).await);
    assert!(
        topics["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["uri"] == topic_uri)
    );
    let info = output(call("file_info", json!({"uri":topic_uri})).await);
    let page = output(call("file_read", json!({"uri":topic_uri})).await);
    let topic_source = page["content"].as_str().unwrap();
    assert_eq!(info["revision"], page["revision"]);
    assert_eq!(info["size"], topic_source.len());
    assert_eq!(
        serde_json::from_str::<Value>(topic_source)?["id"],
        json!(topic)
    );
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(topic_account)
        .execute(&pool)
        .await?;
    failed(
        call("file_read", json!({"uri":topic_uri})).await,
        "Tool not available",
    );
    let empty = output(call("file_list", json!({"uri":"galaris://topic/"})).await);
    assert_eq!(empty["entries"], json!([]));
    let empty = output(call("file_search", search).await);
    assert_eq!(empty["hits"], json!([]));
    failed(
        call("file_info", json!({"uri": SOURCE})).await,
        "documentation_catalog",
    );
    failed(
        call("file_list", json!({"uri": DOCS})).await,
        "documentation_catalog",
    );

    let profile_uri = format!("galaris://agent/{agent}");
    let info = output(call("file_info", json!({"uri":profile_uri})).await);
    let read = output(call("file_read", json!({"uri":profile_uri})).await);
    let body = read["content"].as_str().unwrap();
    assert_eq!(info["size"], body.len());
    let profile = serde_json::from_str::<Value>(body)?;
    assert_eq!(profile["id"], agent);
    let avatar = &profile["avatar_uri"];
    assert_eq!(avatar, &json!(format!("{profile_uri}/avatar")));
    let image = output(call("file_info", json!({"uri":avatar})).await);
    assert_eq!(image["name"], format!("agent-{agent}-avatar.gif"));
    assert_eq!(image["media_type"], "image/gif");
    assert_eq!(image["size"], 6);
    assert_eq!(image["checksum"], hex::encode(Sha256::digest(b"GIF89a")));
    let bytes = output(call("file_read", json!({"uri":avatar})).await);
    assert_eq!(bytes["encoding"], "base64");
    assert_eq!(bytes["content"], "R0lGODlh");
    assert_eq!(bytes["total"], 6);
    let goal_uri = format!("galaris://goal/{goal}");
    let cycle_uri = format!("galaris://goal_cycle/{cycle}");
    let folder = format!("{goal_uri}/");
    let goals = output(call("file_list", json!({"uri":"galaris://goal/"})).await);
    assert_eq!(goals["entries"][0]["uri"], folder);
    let entries = output(call("file_list", json!({"uri":folder})).await);
    assert_eq!(entries["entries"][0]["uri"], goal_uri);
    assert_eq!(entries["entries"][1]["uri"], cycle_uri);
    for uri in [&goal_uri, &cycle_uri] {
        let info = output(call("file_info", json!({"uri":uri})).await);
        let read = output(call("file_read", json!({"uri":uri})).await);
        let body = read["content"].as_str().unwrap();
        assert_eq!(info["size"], body.len());
        assert_eq!(
            serde_json::from_str::<Value>(body)?["resource_uri"],
            uri.as_str()
        );
    }
    let work_uri = format!("galaris://work/{work}");
    let work_read = output(call("file_read", json!({"uri":work_uri})).await);
    assert_eq!(work_read["uri"], work_uri);
    let snapshot: Value = serde_json::from_str(work_read["content"].as_str().unwrap())?;
    assert_eq!(snapshot["label"], "Synthetic inventory report");
    assert_eq!(snapshot["resource_uri"], work_uri);
    policy(&pool, files, "file_read", "disabled").await?;
    failed(
        call("file_read", json!({"uri":avatar})).await,
        "Tool not available",
    );
    failed(
        call("file_read", json!({"uri":work_uri})).await,
        "Tool not available",
    );
    failed(
        call("file_read", json!({"uri":cycle_uri})).await,
        "Tool not available",
    );
    assert_eq!(
        call("file_read", json!({"uri":profile_uri})).await["isError"],
        true
    );
    policy(&pool, files, "file_read", "enabled").await?;
    sqlx::query("UPDATE public.agents SET avatar=repeat('x',1048577)::bytea WHERE id=$1")
        .bind(agent)
        .execute(&pool)
        .await?;
    let oversized = output(call("file_info", json!({"uri":avatar})).await);
    assert_eq!(oversized["size"], 1_048_577);
    let large = output(call("file_read", json!({"uri":avatar})).await);
    assert_eq!(large["total"], oversized["size"]);
    assert_eq!(large["end"], large["total"]);
    assert_eq!(large["content"], base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD, vec![b'x'; 1_048_577]
    ));
    sqlx::query("UPDATE public.agents SET avatar=NULL WHERE id=$1")
        .bind(agent)
        .execute(&pool)
        .await?;
    for tool in ["file_info", "file_read"] {
        assert_eq!(call(tool, json!({"uri":avatar})).await["isError"], true);
    }
    sqlx::query("UPDATE public.work SET deleted_at=now() WHERE id=$1")
        .bind(work)
        .execute(&pool)
        .await?;
    failed(
        call("file_read", json!({"uri":work_uri})).await,
        "Tool not available",
    );
    policy(&pool, catalogue, "documentation_catalog", "enabled").await?;
    let discover = output(call("file_list", json!({"uri": ROOT})).await);
    for kind in [
        "calendar", "contact", "code", "project", "task", "topic", "voice", "text",
    ] {
        let uri = format!("galaris://{kind}/");
        assert!(
            discover["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["uri"] == uri)
        );
        let info = output(call("file_info", json!({"uri":uri})).await);
        assert_eq!(info["is_collection"], true);
        assert_eq!(info["entry_name"], kind);
    }
    // Older links still resolve, while discovery advertises only the canonical URI.
    let legacy = "galaris://project_task/";
    assert!(
        discover["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["uri"] != legacy)
    );
    let resolved = output(call("file_info", json!({"uri":legacy})).await);
    assert_eq!(resolved["uri"], "galaris://task/");
    assert_eq!(resolved["is_collection"], true);
    assert_eq!(discover["entries"][0]["uri"], "galaris://agent/");
    assert_eq!(discover["entries"][1]["uri"], DOCS);
    assert_eq!(discover["entries"][2]["uri"], "galaris://goal/");
    assert_eq!(discover["entries"][3]["uri"], "galaris://work/");
    assert_eq!(
        discover["entries"][0]["capabilities"],
        json!(["info", "list"])
    );
    let collection = output(call("file_info", json!({"uri": FRENCH_DOCS})).await);
    assert_eq!(collection["uri"], FRENCH_DOCS);
    assert_eq!(collection["entry_name"], "fr");
    assert_eq!(
        collection["metadata"]["search_function"],
        "documentation_search"
    );

    let first = output(call("file_list", json!({"uri": FRENCH_DOCS, "max_entries": 1})).await);
    assert_eq!(first["entries"].as_array().unwrap().len(), 1);
    assert_eq!(first["truncated"], true);
    let continuation = first["next_cursor"].as_str().unwrap();
    assert!(continuation.starts_with(collection["metadata"]["corpus_revision"].as_str().unwrap()));
    let second = output(
        call(
            "file_list",
            json!({
                "uri": FRENCH_DOCS, "max_entries": 1, "cursor": continuation
            }),
        )
        .await,
    );
    assert_eq!(second["truncated"], false);
    assert!(second.get("next_cursor").is_none());
    assert_ne!(first["entries"][0]["uri"], second["entries"][0]["uri"]);
    assert_eq!(second["entries"][0]["uri"], SOURCE);
    let info = output(
        call(
            "file_info",
            json!({"uri": second["entries"][0]["uri"], "include_checksum": true}),
        )
        .await,
    );
    assert_eq!(info, second["entries"][0]);
    assert_eq!(info["entry_name"], "Étoile #2.md");
    assert_eq!(info["size"], FIRST_SOURCE.len());
    assert_eq!(
        info["checksum"],
        hex::encode(Sha256::digest(FIRST_SOURCE.as_bytes()))
    );
    assert_eq!(info["capabilities"], json!(["info", "read"]));
    failed(
        call("file_list", json!({"uri": SOURCE})).await,
        "collection URI",
    );

    // A restart replaces the immutable shipped-corpus snapshot. Previously
    // issued continuations now point at the old corpus and must be rejected.
    server.abort();
    fs::write(
        source.0.join("docs/fr/Transit.md"),
        "# Transit\n\nNouvelle source.",
    )?;
    let (client, base, server) = listener(pool.clone(), Some(source.sources())).await;
    let url = format!("{base}/{agent_code}");
    let call = |name, args| invoke(&client, &url, &token, name, args);
    failed(
        call(
            "file_list",
            json!({
                "uri": FRENCH_DOCS, "max_entries": 1, "cursor": continuation
            }),
        )
        .await,
        "Documentation changed or cursor is invalid",
    );
    let refreshed =
        output(call("file_list", json!({"uri": FRENCH_DOCS, "max_entries": 500})).await);
    assert_eq!(refreshed["entries"].as_array().unwrap().len(), 3);

    policy(&pool, files, "file_info", "ask").await?;
    failed(
        call("file_info", json!({"uri": SOURCE})).await,
        "Tool not available",
    );
    assert_eq!(
        output(call("file_list", json!({"uri": DOCS})).await)["uri"],
        DOCS
    );
    policy(&pool, files, "file_info", "enabled").await?;
    policy(&pool, files, "file_list", "disabled").await?;
    failed(
        call("file_list", json!({"uri": ROOT})).await,
        "Tool not available",
    );
    assert_eq!(
        output(call("file_info", json!({"uri": SOURCE})).await)["uri"],
        SOURCE
    );
    policy(&pool, files, "file_list", "enabled").await?;
    policy(&pool, catalogue, "documentation_catalog", "ask").await?;
    failed(
        call("file_info", json!({"uri": SOURCE})).await,
        "documentation_catalog",
    );
    failed(
        call("file_list", json!({"uri": DOCS})).await,
        "documentation_catalog",
    );
    let restricted_root = output(call("file_list", json!({"uri": ROOT})).await);
    assert_eq!(restricted_root, public_root);
    server.abort();
    Ok(())
}

async fn invoke(client: &Client, url: &str, token: &str, name: &str, args: Value) -> Value {
    response(
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name": name, "arguments": args}),
        ),
        StatusCode::OK,
    )
    .await["result"]
        .clone()
}

fn output(result: Value) -> Value {
    assert_eq!(result["isError"], false, "{result}");
    serde_json::from_str(result["structuredContent"]["result"].as_str().unwrap()).unwrap()
}

fn failed(result: Value, message: &str) {
    assert_eq!(result["isError"], true, "{result}");
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains(message),
        "{result}"
    );
    assert!(result.get("structuredContent").is_none(), "{result}");
}

async fn policy(
    pool: &PgPool,
    connection: i32,
    tool: &str,
    state: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
         VALUES ($1,$2,true,$3)
         ON CONFLICT (connection_id,capability_kind,function_name) DO UPDATE SET state=EXCLUDED.state",
    )
    .bind(connection).bind(tool).bind(state).execute(pool).await?;
    Ok(())
}

async fn process_navigation(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    files: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    let share = Uuid::new_v4();
    let run = Uuid::new_v4();
    let code = format!("garden_{}", share.simple());
    let xml = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:garden"><process id="garden" isExecutable="true"><startEvent id="start"/><endEvent id="end"/><sequenceFlow id="link" sourceRef="start" targetRef="end"/></process></definitions>"#;
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
        VALUES ('process','Process','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.connections(agent_id,service_id,active)
        SELECT $1,id,true FROM public.services WHERE code='process'",
    )
    .bind(agent)
    .execute(&mut *tx)
    .await?;
    let definition:i32=sqlx::query_scalar(
        "WITH config AS (INSERT INTO public.share_configs(id,resource_kind)
            VALUES($1,'process') RETURNING id)
         INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,code,bpmn_xml,share_id,share_kind)
         SELECT $2,s.id,$3,'Garden opening',$3,$4,config.id,'process'
         FROM config,public.services s WHERE s.code='galaris' RETURNING id")
         .bind(share).bind(agent).bind(&code).bind(xml).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO public.process_definition_revisions(id,process_id,revision,bpmn_xml,author_agent_id)
        VALUES(gen_random_uuid(),$1,1,$2,$3)")
        .bind(definition).bind(xml).bind(agent).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.process_runs(id,process_id,launcher_agent_id,engine_code,correlation_id,
            callback_token,status,launch_snapshot,raw_snapshot)
        VALUES($1,$2,$3,'galaris',$4,'private-synthetic-callback','success',$5,$6)")
        .bind(run).bind(definition).bind(agent).bind(run.to_string())
        .bind(json!({"process_label":"Garden opening","definition":{"revision":1,"graph":{
            "nodes":[{"id":"start","kind":"start"},{"id":"end","kind":"end"}],
            "flows":[{"id":"link","source":"start","target":"end"}]}}}))
        .bind(json!({"private":"private-synthetic-engine"}))
        .execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.process_node_runs(id,run_id,node_key,occurrence,status)
        VALUES(gen_random_uuid(),$1,'start','one','success')",
    )
    .bind(run)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.process_run_events(run_id,source,event_type,payload)
        VALUES($1,'native','run.inputs.provenance',$2),($1,'native','finished','{}')",
    )
    .bind(run)
    .bind(json!({"hidden":"private-synthetic-evidence"}))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let call = |name, args| invoke(client, url, token, name, args);
    let definition_uri = format!("galaris://processes/{code}");
    let first = output(
        call(
            "file_list",
            json!({"uri":"galaris://processes/","max_entries":1}),
        )
        .await,
    );
    assert_eq!(first["entries"][0]["uri"], "galaris://processes/runs/");
    let next = output(
        call(
            "file_list",
            json!({"uri":"galaris://processes/","cursor":first["next_cursor"]}),
        )
        .await,
    );
    assert!(
        next["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["uri"] == definition_uri)
    );
    let run_uri = format!("galaris://processes/runs/{run}");
    for (folder, uri) in [
        ("galaris://processes/", &definition_uri),
        ("galaris://processes/runs/", &run_uri),
    ] {
        let listing = output(call("file_list", json!({"uri":folder})).await);
        assert!(
            listing["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["uri"] == uri.as_str()),
            "{listing}"
        );
        let info = output(call("file_info", json!({"uri":uri})).await);
        assert_eq!(info["uri"], uri.as_str());
        assert_eq!(info["is_collection"], false);
    }
    let read = |args| call("file_read", args);
    let content = |page: Value| {
        let page = output(page);
        let text = page["content"].as_str().unwrap();
        assert!(!text.contains("private-synthetic"));
        serde_json::from_str::<Value>(text).unwrap()
    };
    let detail = content(read(json!({"uri":definition_uri})).await);
    assert_eq!(detail["native_code"], code);
    assert_eq!(detail["definition_id"], definition);
    let snapshot = content(read(json!({"uri":run_uri})).await);
    let data = output(read(json!({"uri":format!("{run_uri}/data")})).await);
    assert_eq!(data["revision"], snapshot["data_revision"]);
    assert_eq!(
        serde_json::from_str::<Value>(data["content"].as_str().unwrap())?,
        json!({})
    );
    assert_eq!(
        read(json!({"uri":run_uri,"selector":"/nodes/0"})).await["isError"],
        true
    );
    assert_eq!(snapshot["id"], json!(run));
    let nodes = content(read(json!({"uri":run_uri,"selector":"/nodes/1"})).await);
    assert_eq!(nodes["nodes"], snapshot["nodes"]);
    assert_eq!(nodes["nodes"][0]["node_key"], "start");
    assert!(nodes.get("events").is_none());
    let events = content(read(json!({"uri":run_uri,"selector":"/events/0"})).await);
    assert_eq!(events["events"], snapshot["events"]);
    assert_eq!(events["events"][0]["type"], "finished");
    assert!(events.get("nodes").is_none());
    policy(pool, files, "file_read", "disabled").await?;
    failed(
        read(json!({"uri":run_uri,"selector":"/nodes/1"})).await,
        "Tool not available",
    );
    policy(pool, files, "file_read", "enabled").await?;

    // Once transferred, even the original launcher needs a current grant.
    sqlx::query("WITH peer AS (
        INSERT INTO public.agents(user_id,title_id,code,first_name,last_name)
        SELECT user_id,title_id,$1,'Synthetic','Gardener' FROM public.agents WHERE id=$2 RETURNING id)
        UPDATE public.process_definitions SET agent_id=peer.id FROM peer WHERE process_definitions.id=$3")
        .bind(format!("peer-{}",share.simple())).bind(agent).bind(definition).execute(pool).await?;
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,agent_id) VALUES(gen_random_uuid(),$1,$2)",
    )
    .bind(share)
    .bind(agent)
    .execute(pool)
    .await?;
    assert_eq!(
        content(read(json!({"uri":run_uri})).await)["id"],
        json!(run)
    );
    sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1 AND agent_id=$2")
        .bind(share)
        .bind(agent)
        .execute(pool)
        .await?;
    for args in [
        json!({"uri":definition_uri}),
        json!({"uri":run_uri,"selector":"/nodes/1"}),
        json!({"uri":run_uri,"selector":"/events/0"}),
    ] {
        let denied = read(args).await;
        assert_eq!(denied["isError"], true, "{denied}");
        assert!(denied.get("structuredContent").is_none());
    }
    Ok(())
}
