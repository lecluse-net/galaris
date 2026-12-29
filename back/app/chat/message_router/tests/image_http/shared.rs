//! A picker selection can reference several previously published Chat files.
use super::*;
use crate::app::{
    file_share::managed,
    llm::rig::scripted::{Exchange, Reply, ScriptedRig},
};

pub(super) async fn reattach(
    pool: &PgPool,
    client: &reqwest::Client,
    web: &str,
    browser: &draft_http::Fixture<'_>,
    other_agent: i32,
) {
    let owner = browser.owner;
    let room = Uuid::new_v4();
    let (agent, connection, _, _) = create_room(pool, room, owner, "https://example.invalid").await;
    // The native worker mounts file_info and file_read through the source registry.
    let _sources = crate::app::mcp::native::install_test_documentation(
        agent,
        crate::app::documentation::Snapshots::fixture(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("app/mcp/fixtures/documentation"),
            false,
        ),
    );
    sqlx::query("UPDATE messenger_rooms SET external_id=$2 WHERE id=$1")
        .bind(room)
        .bind(format!("chat:direct:{agent}:{owner}:{room}"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO connections(agent_id,service_id,active)
                 SELECT $1,id,true FROM services WHERE code='file_sharing'")
        .bind(agent)
        .execute(pool)
        .await
        .unwrap();
    let root = crate::core::storage::configured_file_root().unwrap();
    let mut aliases = Vec::new();
    let mut uris = Vec::new();
    for _ in 0..3 {
        let alias = publish_image(pool, &root, room, owner, connection).await;
        uris.push(format!("file://{}", alias.rsplit_once('/').unwrap().1));
        aliases.push(alias);
    }

    let steps = [
        ("info", "file_info", &uris[0]),
        ("first", "file_read", &uris[0]),
        ("second", "file_read", &uris[1]),
        ("third", "file_read", &uris[2]),
    ];
    let mut dialogue = Vec::new();
    for (id, name, uri) in steps {
        dialogue.push(Exchange::new(
            move |body| body["tools"].as_array().is_some_and(|tools| {
                tools.iter().any(|tool| tool["function"]["name"] == name)
            }),
            Reply::Tool { id, name, arguments: json!({"uri":uri}) },
        ));
    }
    dialogue.push(Exchange::new(|_| true, Reply::Text(&["Three images received."])));
    let model = ScriptedRig::start("chat-fixture-model", dialogue).await;
    sqlx::query("UPDATE llm_providers SET base_url=$2 WHERE id=(
        SELECT l.llm_provider_id FROM agents a JOIN llm_profiles p ON p.id=a.profile_id
        JOIN llms l ON l.id=p.text_low_llm_id WHERE a.id=$1)")
        .bind(agent)
        .bind(&model.base_url)
        .execute(pool)
        .await
        .unwrap();
    let body = json!({"client_message_id":Uuid::new_v4(),"text":"Inspect these images.","resource_uris":uris});
    let url = format!("{web}/api/chat/rooms/{room}/messages");
    let (status, receipt) = send(client, &url, Some(browser.legacy), &body).await;
    assert_eq!(status, StatusCode::CREATED, "{receipt}");
    assert_eq!(receipt["resource_uris"], json!(uris));
    let (round, _) = private_files::delivery_ids(pool, &receipt).await;
    wait_round(pool, round, "SUCCEEDED").await;
    let requests = model.finish().await.unwrap();
    let input = requests[0]["messages"].as_array().unwrap().last().unwrap()["content"].to_string();
    assert!(uris.iter().all(|uri| input.contains(uri)));
    let mut pages = Vec::new();
    for ((id, tool, uri), request) in steps.into_iter().zip(&requests[1..]) {
        let result = request["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(result["role"], "tool");
        assert_eq!(result["tool_call_id"], id);
        let page: Value = serde_json::from_str(result["content"].as_str().unwrap()).unwrap();
        assert_eq!(page["uri"], uri.as_str());
        assert_eq!(page["media_type"], "image/png");
        if tool == "file_info" {
            assert_eq!(page["metadata"]["can_rename"], false);
            assert_eq!(page["capabilities"], json!(["info", "read", "copy"]));
        } else {
            assert_eq!(page["encoding"], "base64");
            assert_eq!(page["content"], PNG);
        }
        pages.push(page);
    }

    // Sharing never transfers ownership. A copied URI cannot grant access,
    // and revocation also applies to delivery of previously sealed results.
    let mut tx = pool.begin().await.unwrap();
    let uri = &uris[0];
    let id = managed::file_id(uri).unwrap();
    assert!(managed::owned_digest(&mut tx, agent, id).await.unwrap().is_none());
    for reader in [other_agent, agent] {
        if reader == agent {
            sqlx::query("DELETE FROM file_aliases WHERE uri=$1")
                .bind(&aliases[0])
                .execute(&mut *tx)
                .await
                .unwrap();
        }
        for (tool, page) in [("file_info", &pages[0]), ("file_read", &pages[1])] {
            let args = json!({"uri":uri}).as_object().unwrap().clone();
            assert!(matches!(
                managed::read(&mut tx, reader, Some(owner), tool, args).await,
                Err(InferenceError::Forbidden)
            ));
            assert!(matches!(
                managed::authorize_observation(&mut tx, reader, owner, uri, page).await,
                Err(InferenceError::Forbidden)
            ));
        }
    }
    tx.rollback().await.unwrap();
}
