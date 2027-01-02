use super::*;

#[test]
fn browser_tool_validation_stays_scoped_to_the_registered_operation() {
    let name = "browser_type";
    let schema = browser::schema(name);
    let mut args = json!({"session_id":Uuid::new_v4(),"ref":"e4","text":"synthetic"});
    assert!(validate(name, &json!({}), &args).is_err());
    assert!(validate(name, &schema, &args).is_ok());
    args["text"] = json!("a".repeat(20_001));
    assert!(validate(name, &schema, &args).is_ok());
    for (name, args) in [
        (
            "browser_open",
            json!({"url": format!("https://example.invalid/{}", "u".repeat(4097)),
                                "viewport_width":4096,"viewport_height":128}),
        ),
        (
            "browser_press",
            json!({"session_id":Uuid::new_v4(),"key":"."}),
        ),
    ] {
        assert!(validate(name, &browser::schema(name), &args).is_ok());
    }
    assert!(validate("browser_click", &schema, &args).is_err());
    args["ref"] = json!("invalid");
    assert!(validate(name, &schema, &args).is_err());
}

#[test]
fn full_browser_observation_binds_the_target_beyond_old_envelope_limits() {
    let id = Uuid::new_v4();
    let plan = Plan {
        agent: 1,
        work: Uuid::new_v4(),
        run: Uuid::new_v4(),
        connection: 2,
        expected: None,
        operation: "action",
        body: json!({"session_id":id, "ref":"e4", "settings":{"executor_timeout_seconds":65.5}}),
    };
    let mut observed = json!({"session_id":id, "revision":1, "url":"https://example.invalid",
        "ref":"e4", "target":"x".repeat(2_000_001), "settings":{}});
    let parsed = plan
        .observation(&serde_json::to_vec(&observed).unwrap())
        .unwrap();
    let digest = Plan::digest(&parsed).unwrap();
    assert_eq!(parsed, observed);
    observed["target"] = json!(format!("{}y", "x".repeat(2_000_000)));
    assert_ne!(Plan::digest(&observed).unwrap(), digest);
    observed["session_id"] = json!(Uuid::new_v4());
    assert!(
        plan.observation(&serde_json::to_vec(&observed).unwrap())
            .is_err()
    );
}

// The server journey uses the real File Share responder. Exercise the contract
// separately here so the crate can verify transaction scope on its own.
#[cfg(all(not(galaris_server), target_os = "linux"))]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_capture_keeps_the_receipt_transaction_and_stable_part_ids() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("CREATE TEMP TABLE captures (id uuid, name text) ON COMMIT DROP")
        .execute(&mut *tx).await.unwrap();
    ports::STORE_CAPTURE.subscribe(|(tx, part)| Box::pin(async move {
        assert_eq!(part.agent_id, 17);
        assert_eq!(part.media_type, "image/png");
        assert_eq!(part.content, b"\x89PNG\r\n\x1a\n");
        sqlx::query("INSERT INTO captures VALUES ($1, $2)")
            .bind(part.id).bind(part.name).execute(&mut **tx).await.unwrap();
        Ok(format!("file://{}", part.id))
    })).unwrap();
    let operation = Uuid::new_v4();
    let plan = Plan {
        agent: 17,
        work: Uuid::new_v4(),
        run: Uuid::new_v4(),
        connection: 2,
        expected: None,
        operation: "action",
        body: json!({"output":"screenshot","settings":{
            "screenshot_max_total_bytes":16,"screenshot_max_tiles":2
        }}),
    };
    let result = json!({"parts":[
        {"index":0,"mime_type":"image/png","data":"iVBORw0KGgo="},
        {"index":1,"mime_type":"image/png","data":"iVBORw0KGgo="}
    ]});
    let receipt = plan.publish(&mut tx, operation, result).await.unwrap();
    let rows: Vec<(Uuid, String)> = sqlx::query_as("SELECT id, name FROM captures ORDER BY name")
        .fetch_all(&mut *tx).await.unwrap();
    assert_eq!(rows.len(), 2);
    for (index, (id, name)) in rows.into_iter().enumerate() {
        assert_eq!(id, Uuid::new_v5(&operation, format!("browser:{index}").as_bytes()));
        assert_eq!(name, format!("browser-{operation}-{:03}.png", index + 1));
        let part = &receipt["parts"][index];
        assert_eq!(part["path"], format!("file://{id}"));
        assert_eq!(part["bytes"], 8);
        assert!(part.get("data").is_none());
    }
    tx.rollback().await.unwrap();
}
