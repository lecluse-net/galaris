use super::*;
use crate::app::image::generation::fixture::Portrait;
pub(super) async fn run(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    peer: i32,
    manager: i32,
    session: &str,
    approvals: &str,
) -> Result<(), sqlx::Error> {
    let fixture = Portrait::start(pool, agent, manager, None).await?;
    let (model, provider) = (fixture.model, fixture.provider);
    let call = |meta: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"agent_avatar_generate","arguments":{"agent_id":peer,"instructions":"Natural light"},"_meta":meta}),
        )
    };
    let list = || modern(client, url, token, "tools/list", json!({}));
    sqlx::query("UPDATE llm_providers SET api_key='' WHERE id=$1")
        .bind(provider)
        .execute(pool)
        .await?;
    for (enabled, active) in [(true, true), (false, true), (true, false), (true, true)] {
        sqlx::query("UPDATE llms SET output_image=$2 WHERE id=$1")
            .bind(model)
            .bind(enabled)
            .execute(pool)
            .await?;
        sqlx::query("UPDATE llm_providers SET is_active=$2 WHERE id=$1")
            .bind(provider)
            .bind(active)
            .execute(pool)
            .await?;
        let listing = response(list(), StatusCode::OK).await;
        let tools = listing["result"]["tools"].as_array().unwrap();
        assert!(
            tools
                .iter()
                .any(|tool| tool["name"] == "agent_avatar_delete")
        );
        assert_eq!(
            tools
                .iter()
                .any(|tool| tool["name"] == "agent_avatar_generate"),
            enabled && active
        );
        if !(enabled && active) {
            let denied = response(call(json!({})), StatusCode::OK).await;
            assert_eq!(denied["result"]["isError"], true, "{denied}");
            assert!(denied["result"]["_meta"]["galaris.authorization/v1"].is_null());
        }
    }
    sqlx::query("UPDATE llm_providers SET api_key='synthetic-avatar-key' WHERE id=$1")
        .bind(provider)
        .execute(pool)
        .await?;
    let original: Option<Vec<u8>> = sqlx::query_scalar("SELECT avatar FROM agents WHERE id=$1")
        .bind(peer)
        .fetch_one(pool)
        .await?;
    let pending = response(call(json!({})), StatusCode::OK).await;
    assert!(!pending.to_string().contains("synthetic-avatar-key"));
    let meta = &pending["result"]["_meta"];
    let control = &meta["galaris.authorization/v1"];
    assert_eq!(control["status"], "pending", "{pending}");
    let request: Uuid = serde_json::from_value(control["request_id"].clone()).unwrap();
    let approve = || {
        client
            .post(format!("{approvals}/{request}/answer"))
            .bearer_auth(session)
            .json(&json!({"approved":true}))
    };
    sqlx::query("UPDATE llms SET cost_per_input_token=4 WHERE id=$1")
        .bind(model)
        .execute(pool)
        .await?;
    assert!(!approve().send().await.unwrap().status().is_success());
    sqlx::query("UPDATE llms SET cost_per_input_token=1 WHERE id=$1")
        .bind(model)
        .execute(pool)
        .await?;
    assert_eq!(response(approve(), StatusCode::OK).await["accepted"], true);
    assert_eq!(fixture.calls(), 0);
    assert_eq!(
        sqlx::query_scalar::<_, Option<Vec<u8>>>("SELECT avatar FROM agents WHERE id=$1")
            .bind(peer)
            .fetch_one(pool)
            .await?,
        original
    );
    // Warm the shared Team directory after approval. The first read after
    // generation must see the committed portrait without waiting for replay.
    crate::signal_integration::test_catalogues(pool).await;
    let (api, _) = url.rsplit_once("/mcp/").unwrap();
    let directory = format!("{api}/agents/selection?scope=teams");
    let has_avatar = async || {
        let rows = response(client.get(&directory).bearer_auth(session), StatusCode::OK).await;
        rows.as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == peer)
            .expect("portrait target in the Team directory")["has_avatar"]
            .as_bool()
            .unwrap()
    };
    assert!(!has_avatar().await);
    let completed = response(call(meta.clone()), StatusCode::OK).await;
    assert_eq!(completed["result"]["isError"], false, "{completed}");
    assert!(has_avatar().await);
    let crate::core::websocket::Wakeup::Observer(_, connected) = crate::core::websocket::store_wakeup()
        else { unreachable!() };
    connected(pool, false);
    let output = &completed["result"]["structuredContent"];
    assert_eq!(output["agent_id"], peer);
    assert_eq!(output["registered"], true);
    assert_eq!(output["status"], "success");
    assert_eq!(output["resource_uri"], format!("galaris://agent/{peer}"));
    let replay = response(call(meta.clone()), StatusCode::OK).await;
    assert_eq!(replay["result"], completed["result"]);

    fixture.verify(pool, peer).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM service_action_authorizations WHERE id=$1 AND status='completed'")
        .bind(request)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE agents SET avatar=$2 WHERE id=$1")
        .bind(peer)
        .bind(original)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    fixture.cleanup(pool).await
}
