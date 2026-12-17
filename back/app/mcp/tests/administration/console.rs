use super::*;
use crate::core::params::crypto::Encryption;

use tokio::time::{Duration, timeout};

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    key: &Encryption,
) -> Result<(), sqlx::Error> {
    let fixture = crate::app::console::fixture::Fixture::open(pool, key, agent).await?;
    let account = fixture.account;
    let invoke = |args: Value| {
        modern(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"console_status","arguments":args}),
        )
    };
    let list = || modern(client, url, token, "tools/list", json!({}));
    let listed = |reply: Value| {
        reply["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "console_status")
    };
    let catalogue = response(list(), StatusCode::OK).await;
    for (name, args) in [
        ("console_exec", json!({"command":"printf synthetic"})),
        ("console_start", json!({"command":"printf synthetic"})),
        ("console_poll", json!({"run_id":Uuid::new_v4()})),
        ("console_write", json!({"run_id":Uuid::new_v4(),"data":"hello"})),
        ("console_stop", json!({"run_id":Uuid::new_v4()})),
    ] {
        assert!(!catalogue["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == name));
        let call = modern(client, url, token, "tools/call", json!({"name":name,"arguments":args}));
        let denied = tokio::select! {
            reply = response(call, StatusCode::OK) => reply,
            _ = fixture.server.accept() => panic!("Public MCP token opened an SSH channel for {name}"),
        };
        assert_eq!(denied["result"]["isError"], true, "{denied}");
    }
    assert!(listed(catalogue));
    let wrong = response(invoke(json!({"host":"other.example.test"})), StatusCode::OK).await;
    assert_eq!(wrong["result"]["isError"], true);
    let advice: Value = serde_json::from_str(wrong["result"]["content"][0]["text"].as_str().unwrap())
        .expect("console_status must reach the native argument validator");
    assert_eq!(advice["available_parameters"], json!([]));
    for revoke in [false, true] {
        let mut pending = tokio::spawn(response(invoke(json!({})), StatusCode::OK));
        let (stream, _) = tokio::select! {
            reply = &mut pending => panic!("console_status returned before contacting the fixture: {reply:?}"),
            accepted = timeout(Duration::from_secs(5), fixture.server.accept()) => accepted.unwrap().unwrap(),
        };
        if revoke {
            timeout(
                Duration::from_secs(2),
                sqlx::query("UPDATE connections SET active=false WHERE id=$1")
                    .bind(account)
                    .execute(pool),
            )
            .await
            .unwrap()?;
        }
        drop(stream);
        let reply = pending.await.unwrap();
        assert_eq!(reply["result"]["isError"], revoke, "{reply}");
        assert!(!reply.to_string().contains("synthetic-key"));
        if revoke {
            assert!(!reply.to_string().contains("authenticated"))
        } else {
            assert_eq!(reply["result"]["structuredContent"]["authenticated"], false)
        }
    }
    assert!(!listed(response(list(), StatusCode::OK).await));
    fixture.close(pool).await
}
