//! Exercise receipt replay after the agent changes its own live context.
use super::*;
use std::sync::Mutex;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_work_official_claude_continues_after_committed_writes() {
    let _ = rustls::crypto::ring::default_provider().install_default();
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
        0 => ("project_create", json!({"project_id":project,"title":"Synthetic draft"})),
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
            ("", json!({}))
        }
        _ => panic!("unexpected additional tool result"),
    };
    tool_response(&request, step, name, args)
}

pub(super) async fn journey(
    pool: &sqlx::PgPool, client: &reqwest::Client, base: &str, agent: i32,
    token: &str, slot: Arc<Mutex<String>>, owner: i32, role: i32,
) {
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code IN ('PROJECT_ACCESS','PROJECT_EDIT','GOAL_EDIT','LLM_CALL_ACCESS')")
        .bind(role).execute(pool).await.unwrap();
    sqlx::query("WITH account AS (
        INSERT INTO connections(service_id,agent_id,active)
        SELECT id,$1,true FROM services WHERE code IN ('work','project','goal','browser','galaris','service','contact','file_sharing') RETURNING id,service_id)
        INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
        SELECT a.id,t.name,true,'enabled' FROM account a JOIN services s ON s.id=a.service_id
        JOIN (VALUES ('work','work_get'),('work','work_update'),('work','work_run'),('project','project_list'),('project','project_create'),
            ('project','project_edit'),('goal','goal_delete'),('browser','browser_click'),
            ('contact','contact_list'),('contact','contact_create'),('contact','contact_get'),('file_sharing','file_list'),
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
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("app/mcp/fixtures/documentation"),
            false,
        ),
    );
    let work = launch(client,base,agent,token,PROMPT).await;
    for _ in 0..400 {
        let (status, revision): (String,Option<String>) = sqlx::query_as(
            "SELECT status::text,data->>'work_plan_revision' FROM work WHERE id=$1")
            .bind(work).fetch_one(pool).await.unwrap();
        assert_ne!(status, "ERROR");
        if status == "SUCCESS" {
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
