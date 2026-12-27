use super::*;
use crate::core::params::crypto::Encryption;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL and a loopback MCP peer"]
async fn postgres_mcp_timeout_after_dispatch_preserves_unknown_outcome_without_replay()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?)
        .await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let code = format!("mcp-ack-{}", Uuid::new_v4().simple());
    let key = Arc::new(Encryption::from_master_key(
        Some("synthetic acknowledgement test key"),
        false,
    )?);
    let agent: i32 = sqlx::query_scalar(
        "WITH owner AS (
            INSERT INTO public.users(email,hashed_password,is_active)
            VALUES($1,'synthetic',true) RETURNING id
        ), title AS (INSERT INTO public.titles(label,gender) VALUES('Fixture','N') RETURNING id)
        INSERT INTO public.agents(code,user_id,title_id,first_name,last_name,agent_driver)
        SELECT $2,owner.id,title.id,'External','Agent','internal' FROM owner,title RETURNING id",
    )
    .bind(format!("{code}@example.invalid"))
    .bind(&code)
    .fetch_one(&pool)
    .await?;
    let token = format!("synthetic-{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO public.agent_mcp_tokens(agent_id,token_encrypted,token_hash,enabled,hidden)
        VALUES($1,$2,$3,true,false)",
    )
    .bind(agent)
    .bind(key.encrypt(&token))
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(&pool)
    .await?;

    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let (service, _, connection) = connector(&pool, agent, socket.local_addr()?).await?;
    let calls = Arc::new(AtomicUsize::new(0));
    let release = CancellationToken::new();
    let app = Router::new()
        .route("/rpc", post(upstream))
        .with_state(Upstream {
            calls: calls.clone(),
            pool: pool.clone(),
            connection,
            hold_ack: Some(release.clone()),
        });
    let peer = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let operation = Uuid::new_v4();
    let mut original = None;
    for restart in [false, true] {
        let (client, base, server) =
            listener_with_encryption(pool.clone(), None, Some(key.clone())).await;
        let invoke = |id: Uuid, label: Value| {
            legacy(
                &client,
                &format!("{base}/{code}"),
                &token,
                "tools/call",
                json!({"name":format!("{service}_write"),"arguments":{"label":label},
                       "_meta":{"galaris.execution/v1":{"operation_id":id}}}),
            )
            // Only the synthetic gateway times out. The caller must not replay the effect.
            .timeout(Duration::from_secs(30))
        };
        if !restart {
            let invalid = response(invoke(operation, json!(42)), StatusCode::OK).await;
            assert_eq!(invalid["result"]["isError"], true, "{invalid}");
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        }
        let reply = response(invoke(operation, json!("write once")), StatusCode::OK).await;
        release.cancel();
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let rows: Vec<(Uuid, String, bool)> = sqlx::query_as(
            "SELECT id,status,dispatch_expected AND dispatch_claimed_at IS NOT NULL
                    AND encrypted_receipt IS NULL
             FROM public.service_action_authorizations WHERE connection_id=$1",
        )
        .bind(connection)
        .fetch_all(&pool)
        .await?;
        assert_eq!(rows.len(), 1);
        let id = *original.get_or_insert(rows[0].0);
        assert_eq!(rows[0], (id, "outcome_unknown".to_owned(), true));
        if restart {
            // A new operation still works, ruling out a blanket access denial.
            let fresh = response(invoke(Uuid::new_v4(), json!("write once")), StatusCode::OK).await;
            assert_eq!(fresh["result"]["isError"], false, "{fresh}");
            assert_eq!(calls.load(Ordering::SeqCst), 2);
        }
        server.abort();
    }
    peer.abort();
    Ok(())
}
