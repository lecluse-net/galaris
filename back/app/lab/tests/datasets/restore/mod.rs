use super::*;
use crate::app::{
    lab::routes::tests::{reader, serve},
    inference::transport::provider_transport,
};
use sqlx::PgPool;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_restore_source_checks_identity_and_reconfirms_changed_datasets() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPool::connect(&url).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let (editor, assignment) = reader(&pool, "GOAL_TRACKING_EVALUATION_EDIT").await;
    let (viewer, _) = reader(&pool, "GOAL_TRACKING_EVALUATION_ACCESS").await;
    let (dispatcher, _) = reader(&pool, "DISPATCHER_EVALUATION_EDIT").await;
    let dataset = Uuid::new_v4();
    let case = Uuid::new_v4();
    let empty = Uuid::new_v4();
    let routing = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO lab_evaluation_datasets(id,mechanism,name) VALUES
         ($1,'goal_tracking','Synthetic goal'), ($2,'dispatcher','Synthetic routing ' || $2::uuid::text)",
    )
    .bind(dataset)
    .bind(routing)
    .execute(&pool)
    .await
    .unwrap();
    let original = json!({
        "input_data":{"cycle_result":{"status":"completed","result":"Synthetic result"},"sequence":3},
        "output":{"action":"STOP"},"llm":{"code":"synthetic-model"}
    });
    let decision = json!({
        "input_data":{"objective":"Synthetic routing request"},
        "output":{"decision":{"route":"PLAN","effort":"standard"}}
    });
    let route = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO lab_evaluation_cases(id,dataset_id,name,source_capture,enabled) VALUES
         ($1,$2,'Edited goal',$3,false),($4,$2,'No capture','{}',true),($5,$6,'Edited route',$7,true)",
    ).bind(case).bind(dataset).bind(&original).bind(empty).bind(route).bind(routing).bind(decision)
        .execute(&pool).await.unwrap();

    let (endpoint, shutdown, task) = serve(&pool).await;
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();
    let restore = |mechanism: &str, id: Uuid, token: &str| {
        client
            .post(format!("{endpoint}/{mechanism}/cases/{id}/restore-source"))
            .bearer_auth(token)
    };
    let partial = Uuid::new_v4();
    let flat = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO lab_evaluation_cases(id,dataset_id,name,source_capture) VALUES
         ($1,$2,'Partial goal',$3), ($4,$5,'Missing decision',$6)",
    ).bind(partial).bind(dataset).bind(json!({"input_data":"legacy text","output":{"action":"STOP"}}))
        .bind(flat).bind(routing).bind(json!({"input_data":{"objective":"Synthetic"},"output":{"route":"PLAN","effort":"standard"}}))
        .execute(&pool).await.unwrap();
    for (mechanism, id, user, expected) in [
        ("goal_tracking", case, &viewer, StatusCode::FORBIDDEN),
        ("dispatcher", case, &dispatcher, StatusCode::NOT_FOUND),
        (
            "dispatcher",
            flat,
            &dispatcher,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "goal_tracking",
            partial,
            &editor,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "goal_tracking",
            empty,
            &editor,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        assert_eq!(
            restore(mechanism, id, user).send().await.unwrap().status(),
            expected
        );
    }
    let response = restore("dispatcher", route, &dispatcher)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let restored: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(
        restored["input_data"]["variable_value"],
        "Synthetic routing request"
    );
    assert_eq!(restored["expected_output"]["route"], "PLAN");
    assert_eq!(restored["readiness"], "ready");
    assert_eq!(restored["revision"], 2);
    let replay = restore("dispatcher", route, &dispatcher)
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&replay.text().await.unwrap()).unwrap(),
        restored
    );

    let confirm = |token: &Value| {
        restore("goal_tracking", case, &editor)
            .header("Content-Type", "application/json")
            .body(json!({"confirmation_token":token}).to_string())
            .send()
    };
    assert_eq!(
        confirm(&json!("short")).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut token = Value::Null;
    for revision in 1..=2 {
        if revision == 2 {
            sqlx::query("UPDATE lab_evaluation_datasets SET revision=revision+1 WHERE id=$1")
                .bind(dataset)
                .execute(&pool)
                .await
                .unwrap();
        }
        let response = confirm(&token).await.unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
        let detail = &body["detail"];
        assert_eq!(detail["code"], "dataset_parameters_mismatch");
        assert_eq!(detail["dataset_id"], json!(dataset));
        assert_eq!(detail["differences"][0]["name"], "sequence");
        assert_ne!(token, detail["confirmation_token"]);
        token = detail["confirmation_token"].clone();
    }
    let response = confirm(&token).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let restored: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(restored["revision"], 2);
    assert_eq!(restored["name"], "Edited goal");
    assert_eq!(restored["enabled"], false);
    assert_eq!(restored["readiness"], "draft");
    assert_eq!(
        restored["input_data"]["variable_value"],
        original["input_data"]["cycle_result"]
    );
    assert_eq!(restored["expected_output"], original["output"]);
    assert_eq!(restored["reference"], original["llm"]);
    assert_eq!(
        restored["source_capture"]["parameter_confirmation"]["dataset_revision"],
        2
    );
    let replay = confirm(&token).await.unwrap();
    assert_eq!(replay.status(), StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&replay.text().await.unwrap()).unwrap(),
        restored
    );
    let credited:bool = sqlx::query_scalar(
        "SELECT c.updated_by=a.user_id FROM lab_evaluation_cases c, assignments a WHERE c.id=$1 AND a.id=$2",
    ).bind(case).bind(assignment).fetch_one(&pool).await.unwrap();
    assert!(credited);

    // Frozen evidence from another source kind can be restored as a draft,
    // even if the current corpus and input contract cannot run it.
    let (memory_editor, _) = reader(&pool, "MEMORY_EXTRACTION_EVALUATION_EDIT").await;
    let memory:Uuid = sqlx::query_scalar(
        "WITH parent AS (
             INSERT INTO lab_evaluation_datasets(id,mechanism,name)
             VALUES(gen_random_uuid(),'memory_extraction','Synthetic conversation') RETURNING id
         )
         INSERT INTO lab_evaluation_cases(id,dataset_id,name,source_capture)
         SELECT gen_random_uuid(),id,'Captured work',$1 FROM parent RETURNING id",
    ).bind(json!({"input_data":{"source_kind":"work","work_trace":{"title":"Synthetic work"},"current":[]},
        "output":{"relevant_memory_ids":["prior-corpus"]}})).fetch_one(&pool).await.unwrap();
    let request = || restore("memory_extraction", memory, &memory_editor);
    let conflict = request().send().await.unwrap();
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let body: Value = serde_json::from_str(&conflict.text().await.unwrap()).unwrap();
    let detail = &body["detail"];
    assert_eq!(detail["differences"][0]["name"], "source_kind");
    let accepted = request()
        .header("Content-Type", "application/json")
        .body(json!({"confirmation_token":detail["confirmation_token"]}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::OK);
    let saved: Value = serde_json::from_str(&accepted.text().await.unwrap()).unwrap();
    assert_eq!(saved["revision"], 2);
    assert_eq!(saved["readiness"], "draft");
    assert_eq!(
        saved["expected_output"]["relevant_memory_ids"],
        json!(["prior-corpus"])
    );
    shutdown.cancel();
    task.await.unwrap();
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_restore_source_rejects_excessive_plans_without_revising_the_case() {
    let url = std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap();
    let pool = PgPool::connect(&url).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let (editor, _) = reader(&pool, "PLANNER_EVALUATION_EDIT").await;
    let dataset = Uuid::new_v4();
    sqlx::query("INSERT INTO lab_evaluation_datasets(id,mechanism,name) VALUES($1,'planner',$2)")
        .bind(dataset)
        .bind(format!("Synthetic plan limits {dataset}"))
        .execute(&pool)
        .await
        .unwrap();
    let (endpoint, shutdown, task) = serve(&pool).await;
    let transport = provider_transport().unwrap();
    let client = transport.inner().unwrap();

    // Exceed the maximum configurable depth (10) or leaf count (250)
    // independently, without changing global settings in the test database.
    let leaf = json!({"label":"Leaf","objective":"Check the sample"});
    let mut deep = leaf.clone();
    for _ in 0..10 {
        deep = json!({"label":"Group","objective":"Inspect the sample","steps":[deep]});
    }
    for (name, steps, status) in [
        ("Runnable", vec![leaf.clone()], StatusCode::OK),
        ("Deep", vec![deep], StatusCode::UNPROCESSABLE_ENTITY),
        ("Wide", vec![leaf; 251], StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let id = Uuid::new_v4();
        let capture =
            json!({"input_data":{"objective":"Inspect the sample"},"output":{"steps":steps}});
        let original = json!({"variable_value":"User edit","context":{}});
        sqlx::query(
            "INSERT INTO lab_evaluation_cases(id,dataset_id,name,source_capture,input_data)
             VALUES($1,$2,$3,$4,$5)",
        )
        .bind(id)
        .bind(dataset)
        .bind(name)
        .bind(capture)
        .bind(&original)
        .execute(&pool)
        .await
        .unwrap();
        let response = client
            .post(format!("{endpoint}/planner/cases/{id}/restore-source"))
            .bearer_auth(&editor)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{name}");
        let (revision, input): (i32, Value) =
            sqlx::query_as("SELECT revision,input_data FROM lab_evaluation_cases WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        if status == StatusCode::OK {
            assert_eq!(revision, 2);
            assert_eq!(input["variable_value"], "Inspect the sample");
        } else {
            assert_eq!(revision, 1);
            assert_eq!(input, original);
        }
    }
    shutdown.cancel();
    task.await.unwrap();
}
