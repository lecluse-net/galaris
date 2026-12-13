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
         ) INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
           SELECT $2,manager.id,title.id,'Synthetic','Navigator' FROM manager CROSS JOIN title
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
    for name in ["file_list", "file_info"] {
        let definition = tools.iter().find(|tool| tool["name"] == name).unwrap();
        assert_eq!(definition["annotations"]["readOnlyHint"], true);
    }
    let root = output(call("file_info", json!({"uri": ROOT})).await);
    assert_eq!(root["uri"], ROOT);
    assert_eq!(root["entry_name"], "galaris");
    assert_eq!(root["capabilities"], json!(["info", "list"]));
    assert_eq!(
        output(call("file_list", json!({"uri": ROOT})).await)["entries"][0]["uri"],
        "galaris://agent/"
    );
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
    assert_eq!(serde_json::from_str::<Value>(body)?["id"], agent);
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
        assert_eq!(serde_json::from_str::<Value>(body)?["resource_uri"], uri.as_str());
    }
    policy(&pool, files, "file_read", "disabled").await?;
    failed(
        call("file_read", json!({"uri":cycle_uri})).await,
        "Tool not available",
    );
    assert_eq!(
        call("file_read", json!({"uri":profile_uri})).await["isError"],
        true
    );
    policy(&pool, files, "file_read", "enabled").await?;
    policy(&pool, catalogue, "documentation_catalog", "enabled").await?;
    let discover = output(call("file_list", json!({"uri": ROOT})).await);
    assert_eq!(discover["entries"].as_array().unwrap().len(), 3);
    assert_eq!(discover["entries"][0]["uri"], "galaris://agent/");
    assert_eq!(discover["entries"][1]["uri"], DOCS);
    assert_eq!(discover["entries"][2]["uri"], "galaris://goal/");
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
    assert_eq!(
        output(call("file_list", json!({"uri": ROOT})).await)["entries"][0]["uri"],
        "galaris://agent/"
    );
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
