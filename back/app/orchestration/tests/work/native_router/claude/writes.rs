//! Exercise receipt replay after the agent changes its own live context.
use super::*;
use std::sync::Mutex;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_work_official_claude_continues_after_committed_writes() {
    crate::core::tls::install_default();
    run_forced_claude_work("standard", Journey::Writes).await;
}

pub(super) async fn serve(
    State(slot): State<Arc<Mutex<String>>>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let project = slot.lock().unwrap().parse::<i32>().unwrap();
    let results = request["messages"].as_array().unwrap().iter()
        .filter_map(|m| m["content"].as_array()).flatten()
        .filter(|b| b["type"] == "tool_result").collect::<Vec<_>>();
    let step = results.len() as u64;
    let previous = || {
        let block = results.last().unwrap();
        assert_eq!(block["tool_use_id"], format!("toolu_cmd_{}", step - 1));
        assert_ne!(block["is_error"], true, "{block}");
        let body = &block["content"];
        serde_json::from_str::<Value>(body.as_str().or_else(|| body[0]["text"].as_str()).unwrap()).unwrap()
    };
    let (name, args) = match step {
        0 => ("project_create", json!({"project_id":project.to_string(),"title":"Synthetic draft"})),
        1 => {
            let task = previous();
            assert!(task["id"].is_number());
            ("project_edit", json!({"id":task["id"],"expected_lock_version":1,
                "fields":{"title":"Synthetic revision"}}))
        }
        2 => {
            assert!(previous()["id"].is_number());
            ("work_update", json!({"plan":{"key":"draft","label":"Draft","state":"doing"}}))
        }
        3 => {
            assert_eq!(previous()["work_plan_revision"], 1);
            ("work_get", json!({"work_id":"invalid"}))
        }
        4 => {
            let result = results.last().unwrap();
            assert_eq!(result["is_error"], true);
            assert!(result["content"].to_string().contains("galaris://work/"));
            ("work_get", json!({}))
        }
        5 => {
            let row = previous();
            assert_eq!(row["work_plan_revision"], 1);
            assert_eq!(row["resource_uri"], format!("galaris://work/{}", row["id"].as_str().unwrap()));
            ("goal_delete", json!({"goal_id":"00000000-0000-4000-8000-000000000123"}))
        }
        6 => {
            let result = results.last().unwrap();
            assert_eq!(result["is_error"], true);
            assert!(result["content"].to_string().contains("rejected before execution"));
            ("browser_click", json!({"session_id":"00000000-0000-4000-8000-000000000123","ref":"invalid"}))
        }
        7 => {
            let result = results.last().unwrap();
            assert_eq!(result["is_error"], true);
            assert!(result["content"].to_string().contains("element ref"));
            ("llm_call", json!({"llm_call_id":"00000000-0000-4000-8000-000000000123"}))
        }
        8 => {
            let result = results.last().unwrap();
            assert_eq!(result["is_error"], true);
            assert!(result["content"].to_string().contains("authorized listing"));
            ("llm_calls", json!({"date_debut":"2000-02-29","date_fin":"2099-12-31"}))
        }
        9 => {
            assert!(previous().is_array());
            ("work_get", json!({}))
        }
        10 => {
            assert_eq!(previous()["work_plan_revision"], 1);
            ("contact_list", json!({"query":"Synthetic Person"}))
        }
        11 => {
            assert_eq!(previous()["total"], 0);
            ("contact_create", json!({"display_name":"Synthetic Person"}))
        }
        12 => {
            let result = results.last().unwrap();
            assert_eq!(result["is_error"], true);
            assert!(result["content"].to_string().contains("email"));
            ("contact_create", json!({"display_name":"Synthetic Person","email":"fresh@example.org"}))
        }
        13 => {
            let card = previous();
            assert_eq!(card["display_name"], "Synthetic Person");
            assert!(card["memory_item_id"].is_string());
            ("file_list", json!({}))
        }
        14 => {
            let root = previous();
            assert_eq!(root["uri"], "galaris://");
            assert!(root["entries"].as_array().unwrap().iter().any(|e| e["uri"] == "galaris://work/"));
            ("file_schemes", json!({}))
        }
        15 => {
            let catalogue = previous();
            let root = catalogue["schemes"].as_array().unwrap().iter()
                .find(|root| root["scheme"] == "document").unwrap();
            assert_eq!(root["list_uri"], "document://folders/");
            assert_eq!(root["create_path"], "document://");
            ("file_create", json!({"path":root["create_path"],"name":"Schedule","content":"<p>Tuesday</p>"}))
        }
        16 => {
            let created = previous();
            assert_eq!(created["revision"], 1);
            ("file_read", json!({"uri":created["uri"]}))
        }
        17 => {
            let before = previous();
            assert_eq!(before["content"], "<p>Tuesday</p>");
            ("file_edit", json!({"uri":before["uri"],"expected_revision":before["revision"],
                "start_line":"1","end_line":1,"content":"<p>Thursday</p>"}))
        }
        18 => {
            let edited = previous();
            assert_eq!(edited["revision"], 2);
            ("file_read", json!({"uri":edited["uri"]}))
        }
        19 => {
            let before = previous();
            assert_eq!(before["content"], "<p>Thursday</p>");
            ("file_append", json!({"uri":before["uri"],"expected_revision":before["revision"],
                "content":"<p>Friday</p>"}))
        }
        20 => {
            let appended = previous();
            assert_eq!(appended["revision"], 3);
            ("file_append", json!({"uri":appended["uri"],"expected_revision":2,
                "content":"<p>Stale</p>"}))
        }
        21 => {
            assert_eq!(results.last().unwrap()["is_error"], true);
            let block = &results[19]["content"];
            let appended: Value = serde_json::from_str(
                block.as_str().or_else(|| block[0]["text"].as_str()).unwrap()
            ).unwrap();
            ("file_read", json!({"uri":appended["uri"]}))
        }
        22 => {
            let current = previous();
            assert_eq!(current["revision"], 3);
            assert_eq!(current["content"], "<p>Thursday</p><p>Friday</p>");
            ("file_schemes", json!({}))
        }
        23 => {
            let schemes = previous();
            let root = schemes["schemes"].as_array().unwrap().iter()
                .find(|root| root["scheme"] == "notes-box").unwrap();
            assert!(root["capabilities"].as_array().unwrap().contains(&json!("write")));
            ("file_create", json!({"path":root["create_path"],"name":"Schedule.txt","content":"Monday"}))
        }
        24 => {
            assert_eq!(previous()["uri"],"notes-box://Schedule.txt");
            ("file_list",json!({"uri":"notes-box://"}))
        }
        25 => {
            let listing=previous();
            let file=&listing["entries"][0];
            assert!(file["available_tools"].as_array().unwrap().contains(&json!("file_edit")));
            ("file_read",json!({"uri":file["uri"]}))
        }
        26 => {
            let before=previous();
            assert_eq!(before["content"],"Monday");
            ("file_edit",json!({"uri":before["uri"],"expected_etag":before["etag"],
                "start_line":1,"end_line":1,"content":"Friday"}))
        }
        27 => ("file_read", json!({"uri":previous()["uri"]})),
        28 => {
            assert_eq!(previous()["content"],"Friday");
            ("browser_open", json!({}))
        }
        29 => {
            let result = results.last().unwrap();
            assert_eq!(result["is_error"], true);
            let hint = result["content"].to_string();
            assert!(hint.contains("url") && !hint.contains("session_id"));
            ("work_pause", json!({"work_id":"00000000-0000-4000-8000-000000000123"}))
        }
        30 => {
            let result = results.last().unwrap();
            assert_eq!(result["is_error"], true);
            assert!(result["content"].to_string().contains("galaris://work/"));
            ("", json!({}))
        }
        _ => panic!("unexpected additional tool result"),
    };
    tool_response(&request, step, name, args)
}

pub(super) async fn journey(
    pool: &sqlx::PgPool, client: &reqwest::Client, base: &str, agent: i32,
    token: &str, slot: Arc<Mutex<String>>, owner: i32, role: i32, key: &Encryption,
) {
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code IN ('PROJECT_ACCESS','PROJECT_EDIT','GOAL_EDIT','LLM_CALL_ACCESS','DOCUMENT_EDIT','FILE_EDIT')")
        .bind(role).execute(pool).await.unwrap();
    sqlx::query("WITH account AS (
        INSERT INTO connections(service_id,agent_id,active)
        SELECT id,$1,true FROM services WHERE code IN ('work','project','goal','browser','galaris','service','contact','file_sharing') RETURNING id,service_id)
        INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
        SELECT a.id,t.name,true,'enabled' FROM account a JOIN services s ON s.id=a.service_id
        JOIN (VALUES ('work','work_get'),('work','work_update'),('work','work_run'),('project','project_list'),('project','project_create'),
            ('project','project_edit'),('goal','goal_delete'),('browser','browser_click'),
            ('browser','browser_open'),('work','work_pause'),
            ('contact','contact_list'),('contact','contact_create'),('contact','contact_get'),('file_sharing','file_list'),
            ('file_sharing','file_create'),('file_sharing','file_edit'),('file_sharing','file_read'),
            ('file_sharing','file_append'),
            ('galaris','llm_call'),('galaris','llm_calls')) t(service,name) ON t.service=s.code")
        .bind(agent).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO connection_params(connection_id,param_name,param_value)
        SELECT c.id,'services.management_scope','personal' FROM connections c
        JOIN services s ON s.id=c.service_id WHERE c.agent_id=$1 AND s.code IN ('goal','service')")
        .bind(agent).execute(pool).await.unwrap();
    let project: i32 = sqlx::query_scalar("WITH config AS (
        INSERT INTO share_configs(id,resource_kind) VALUES(gen_random_uuid(),'project') RETURNING id
        ), granted AS (INSERT INTO share_grants(id,share_id,agent_id,can_write)
        SELECT gen_random_uuid(),id,$1,true FROM config)
        INSERT INTO projects(label,owner_user_id,share_id) SELECT 'Synthetic trial',$2,id FROM config RETURNING id")
        .bind(agent).bind(owner).fetch_one(pool).await.unwrap();
    *slot.lock().unwrap() = project.to_string();
    let _sources = crate::app::mcp::native::install_test_documentation(
        agent, crate::app::documentation::Snapshots::fixture(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("app/mcp/tests/fixtures/documentation"),
            false,
        ),
    );
    let (server, changes) = mount(pool,agent,key).await;
    let work = launch(client,base,agent,token,PROMPT).await;
    for _ in 0..400 {
        let (status, revision): (String,Option<String>) = sqlx::query_as(
            "SELECT status::text,data->>'work_plan_revision' FROM work WHERE id=$1")
            .bind(work).fetch_one(pool).await.unwrap();
        assert_ne!(status, "ERROR");
        if status == "SUCCESS" {
            server.abort();
            assert_eq!(*changes.lock().unwrap(), vec!["Monday","Friday"]);
            let version: (i32, String) = sqlx::query_as(
                "SELECT revision,content FROM documents WHERE owner_agent_id=$1
                  AND starts_with(creation_key,$2)",
            ).bind(agent).bind(format!("work-file-create:v1:{agent}:{work}:"))
                .fetch_one(pool).await.unwrap();
            assert_eq!(version, (3, "<p>Thursday</p><p>Friday</p>".into()));
            assert_eq!(revision.as_deref(), Some("1"));
            let tasks: Vec<(String,i32)> = sqlx::query_as(
                "SELECT title,lock_version::int FROM project_tasks WHERE project_id=$1")
                .bind(project).fetch_all(pool).await.unwrap();
            assert_eq!(tasks, vec![("Synthetic revision".to_owned(), 2)]);
            assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM service_action_authorizations
                WHERE agent_id=$1 AND capability_name='goal_delete'")
                .bind(agent).fetch_one(pool).await.unwrap(), 0);
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("Work did not finish");
}

type Versions = Arc<Mutex<Vec<String>>>;

async fn files(
    State(versions): State<Versions>, method: axum::http::Method, uri: axum::http::Uri,
    headers: axum::http::HeaderMap, content: String,
) -> axum::response::Response {
    let path=uri.path();
    let mut versions=versions.lock().unwrap();
    let etag=format!("\"v{}\"",versions.len());
    let root=path.ends_with("/fixture");
    let file=path.ends_with("/fixture/Schedule.txt");
    assert!(root || file);
    match method.as_str() {
        "PROPFIND" => {
            let folder=if root {format!("<response><href>{path}</href><propstat><prop><resourcetype><collection/></resourcetype></prop><status>HTTP/1.1 200 OK</status></propstat></response>")}else{String::new()};
            let item=if !versions.is_empty() && (file || headers["depth"]=="1") {
                let resource=if file {path.to_owned()}else{format!("{path}/Schedule.txt")};
                format!("<response><href>{resource}</href><propstat><prop><resourcetype/><getetag>{etag}</getetag></prop><status>HTTP/1.1 200 OK</status></propstat></response>")
            }else{String::new()};
            (StatusCode::MULTI_STATUS,format!(r#"<multistatus xmlns="DAV:">{folder}{item}</multistatus>"#)).into_response()
        }
        "GET" if file => ([("etag",etag)],versions.last().unwrap().clone()).into_response(),
        "PUT" if file => {
            if versions.is_empty() { assert_eq!(headers["if-none-match"],"*"); }
            else { assert_eq!(headers["if-match"],etag); }
            versions.push(content);
            (StatusCode::CREATED,[("etag",format!("\"v{}\"",versions.len()))]).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn mount(pool:&sqlx::PgPool,agent:i32,key:&Encryption)->(tokio::task::JoinHandle<()>,Versions) {
    let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base=format!("http://{}",listener.local_addr().unwrap());
    let versions=Versions::default();
    let app=Router::new().fallback(files).with_state(versions.clone());
    let server=tokio::spawn(async move {axum::serve(listener,app).await.unwrap()});
    sqlx::query(r#"WITH service AS (
        INSERT INTO services(code,label,description,connection_schema,file_share_config)
        VALUES('notes-box','Shared notes','','{"params":{"login":{"type":"string"},"password":{"type":"password"}}}',$1)
        RETURNING id), account AS (
        INSERT INTO connections(service_id,agent_id,active) SELECT id,$2,true FROM service RETURNING id)
        INSERT INTO connection_params(connection_id,param_name,param_value)
        SELECT id,'login','fixture' FROM account UNION ALL SELECT id,'password',$3 FROM account"#)
        .bind(json!({"service":option_env!("WEB_DAV_PROTOCOL").expect("WebDAV fixture"),"base_url":base,"param_map":{"login":"login","password":"password"}}))
        .bind(agent).bind(key.encrypt("synthetic")).execute(pool).await.unwrap();
    (server,versions)
}
