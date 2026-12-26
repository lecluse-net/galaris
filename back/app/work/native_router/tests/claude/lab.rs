//! Change the Lab catalogue after Claude has received a sealed page.
use super::*;
use std::sync::Mutex;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and the pinned Claude Agent executable"]
async fn postgres_work_official_claude_lab_dataset_list_rechecks_visible_rows_and_rights() {
    crate::core::tls::install_default();
    run_forced_claude_work("standard", Journey::Lab).await;
}

pub(super) async fn serve(
    State((pool, calls, slot)): State<(PgPool, Arc<AtomicUsize>, Arc<Mutex<String>>)>,
    Json(request): Json<Value>,
) -> impl IntoResponse {
    let turn = calls.fetch_add(1, Ordering::SeqCst);
    let (connection, offset, first): (i32, i64, Uuid) =
        serde_json::from_str(&slot.lock().unwrap()).unwrap();
    let results = request["messages"].as_array().unwrap().iter()
        .filter_map(|m| m["content"].as_array()).flatten()
        .filter(|b| b["type"] == "tool_result").collect::<Vec<_>>();
    let page = |index: usize| {
        let block = results[index];
        assert_ne!(block["is_error"], true);
        let body = &block["content"];
        serde_json::from_str::<Value>(body.as_str().or_else(|| body[0]["text"].as_str()).unwrap()).unwrap()
    };
    let list = || tool_response(&request, turn as u64, "lab_dataset_list",
        json!({"mechanism":"dispatcher","pagination":{"offset":offset.to_string(),"summary_only":"true"}}));
    if matches!(turn, 0 | 3 | 5 | 7) {
        assert!(results.is_empty());
        return list();
    }
    if turn != 8 { assert_eq!(page(0)["items"][0]["id"], json!(first)); }
    match turn {
        1 => {
            assert_eq!(page(0)["items"].as_array().unwrap().len(), 1);
            sqlx::query("INSERT INTO lab_evaluation_datasets(id,mechanism,name)
                VALUES(gen_random_uuid(),'dispatcher','New sample')")
                .execute(&pool).await.unwrap();
            return list();
        }
        2 => {
            // An explicit refresh sees the addition. History keeps the original response.
            assert_eq!(page(0)["items"].as_array().unwrap().len(), 1);
            assert_eq!(page(1)["items"][1]["name"], "New sample");
        }
        4 => {
            sqlx::query("UPDATE lab_evaluation_datasets SET name='Revised sample',
                revision=revision+1 WHERE id=$1")
                .bind(first).execute(&pool).await.unwrap();
        }
        6 => {
            assert_eq!(page(0)["items"][0]["name"], "Revised sample");
            sqlx::query("UPDATE lab_evaluation_datasets SET deleted_at=clock_timestamp() WHERE id=$1")
                .bind(first).execute(&pool).await.unwrap();
        }
        8 => {
            assert_eq!(page(0)["items"][0]["name"], "New sample");
            sqlx::query("UPDATE connection_function_state SET enabled=false,state='disabled'
                WHERE connection_id=$1 AND function_name='lab_dataset_list'")
                .bind(connection).execute(&pool).await.unwrap();
        }
        _ => panic!("Unexpected Lab generation"),
    }
    tool_response(&request, turn as u64, "", json!({}))
}

pub(super) async fn journey(
    pool: &PgPool, client: &reqwest::Client, base: &str, agent: i32,
    token: &str, slot: Arc<Mutex<String>>, calls: &AtomicUsize,
) {
    let connection: i32 = sqlx::query_scalar("WITH account AS (
        INSERT INTO connections(service_id,agent_id,active)
        SELECT id,$1,true FROM services WHERE code='lab' RETURNING id)
        INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
        SELECT id,'lab_dataset_list',true,'enabled' FROM account RETURNING connection_id")
        .bind(agent).fetch_one(pool).await.unwrap();
    let offset: i64 = sqlx::query_scalar("SELECT count(*) FROM lab_evaluation_datasets
        WHERE mechanism='dispatcher' AND deleted_at IS NULL")
        .fetch_one(pool).await.unwrap();
    let first = Uuid::new_v4();
    sqlx::query("INSERT INTO lab_evaluation_datasets(id,mechanism,name)
        VALUES($1,'dispatcher','First sample')")
        .bind(first).execute(pool).await.unwrap();
    *slot.lock().unwrap() = json!([connection,offset,first]).to_string();
    // Additions and a rename do not change who can read the original page.
    // The third and fourth turns lose the row and the tool grant respectively.
    for (expected, count) in [("SUCCESS", 3), ("SUCCESS", 5), ("ERROR", 7), ("ERROR", 9)] {
        let work = launch(client, base, agent, token, PROMPT).await;
        tokio::time::timeout(Duration::from_secs(40), async {
            loop {
                let (status, error): (String, Option<String>) = sqlx::query_as(
                    "SELECT status::text,last_error FROM work WHERE id=$1")
                    .bind(work).fetch_one(pool).await.unwrap();
                if matches!(status.as_str(), "SUCCESS" | "ERROR") {
                    assert_eq!(status, expected, "{error:?}");
                    assert_eq!(calls.load(Ordering::SeqCst), count);
                    if expected == "ERROR" {
                        assert_eq!(error.as_deref(), Some("This inference is not authorized."));
                    }
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await.unwrap();
    }
}
