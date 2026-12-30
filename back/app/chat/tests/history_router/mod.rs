use std::time::Duration;
use reqwest::Client;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::*;

pub(in crate::app::chat) async fn assert_history(
    pool: &PgPool,
    client: &Client,
    endpoint: &str,
    owner: &str,
    no_access_role: &str,
    outsider: &str,
    outsider_user_id: i32,
    submitted_text: &str,
) {
    let room_endpoint = endpoint.strip_suffix("/messages").unwrap();
    let room_id: Uuid = room_endpoint.rsplit('/').next().unwrap().parse().unwrap();
    let (agent_id, owner_user_id): (i32, i32) = sqlx::query_as(
        "SELECT a.id, a.user_id FROM messenger_rooms r
         JOIN connections c ON c.id = r.connection_id
         JOIN agents a ON a.id = c.agent_id WHERE r.id = $1",
    )
    .bind(room_id)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO messenger_messages (
             id, connection_id, service_id, platform, remote_message_id, direction, messenger_room_id,
             text, metadata, created_at, deleted_at
         )
         SELECT gen_random_uuid(), c.id, c.service_id, 'internal', sample.remote, 'outbound', r.id,
                sample.text, sample.metadata, clock_timestamp(), sample.deleted
         FROM messenger_rooms r JOIN connections c ON c.id = r.connection_id CROSS JOIN (VALUES
              ('provisional','Never show provisional output','{\"conversation_output_pending\":true}'::jsonb,NULL::timestamptz),
              ('deleted','Never show removed text','{}'::jsonb,clock_timestamp())
         ) AS sample(remote, text, metadata, deleted)
         WHERE r.id = $1",
    )
    .bind(room_id)
    .execute(pool)
    .await
    .unwrap();

    assert_eq!(
        client.get(endpoint).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    for token in [no_access_role, outsider] {
        assert_eq!(get(client, endpoint, token).await.0, StatusCode::FORBIDDEN);
        assert_eq!(
            get(client, room_endpoint, token).await.0,
            StatusCode::FORBIDDEN
        );
    }

    // Directory tools hold this lock while verifying and invoking a tool.
    // The owner must still be able to read the committed journal.
    let mut tool = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM messenger_rooms WHERE id=$1 FOR UPDATE")
        .bind(room_id)
        .execute(&mut *tool)
        .await
        .unwrap();
    let (status, page) = tokio::time::timeout(Duration::from_secs(3), get(client, endpoint, owner))
        .await
        .expect("Chat history waited for a running tool");
    tool.rollback().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{page:?}");
    assert_eq!(page["total"], 4);
    assert_eq!(page["page_size"], 50);
    assert_eq!(page["provider_history"], false);
    assert_eq!(page["history_has_more"], false);
    assert!(page["history_next_cursor"].is_null());
    let messages = page["items"].as_array().unwrap();
    assert_eq!(
        messages
            .iter()
            .map(|message| message["text"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            submitted_text.trim(),
            "Réponse synthétique",
            "Précise.",
            "Réponse synthétique"
        ]
    );
    assert_eq!(messages[0]["direction"], "inbound");
    assert_eq!(messages[0]["is_mine"], true);
    assert_eq!(messages[1]["direction"], "outbound");
    assert_eq!(messages[1]["sender"]["agent_id"], agent_id);
    assert_eq!(messages[1]["is_mine"], false);
    assert_eq!(messages[2]["reply_to"], messages[1]["external_id"]);
    assert!(messages[3]["reply_to"].is_null());
    for message in messages {
        assert_eq!(message["room_id"], json!(room_id));
        assert_eq!(message["files"], json!([]));
        assert!(message["interaction"].is_null());
    }
    let (status, paged) = get(client, &format!("{endpoint}?page=2&page_size=2"), owner).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(paged["items"], json!(messages[..2]));
    assert_eq!(paged["total"], 4);
    assert_eq!(
        get(client, &format!("{endpoint}?page_size=501"), owner)
            .await
            .0,
        StatusCode::OK
    );
    let (status, empty) = get(client, &format!("{endpoint}?page=987&page_size=500"), owner).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty["items"], json!([]));
    assert_eq!(empty["total"], 4);
    assert_eq!(
        get(client, &format!("{endpoint}?page_size=0"), owner)
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        get(client, &format!("{endpoint}?agent_id={agent_id}"), owner)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (status, room) = get(client, room_endpoint, owner).await;
    assert_eq!(status, StatusCode::OK, "{room:?}");
    assert_eq!(room["last_message"]["id"], messages[3]["id"]);
    assert_eq!(room["writable"], true);
    assert_eq!(room["unread_count"], 2);

    sqlx::query("UPDATE agents SET user_id = $1 WHERE id = $2")
        .bind(outsider_user_id)
        .bind(agent_id)
        .execute(pool)
        .await
        .unwrap();
    let (status, revoked) = get(client, room_endpoint, owner).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(revoked["writable"], false);
    assert_eq!(revoked["members"].as_array().unwrap().len(), 1);
    let (status, retained) = get(client, endpoint, owner).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(retained["items"], page["items"]);
    sqlx::query("UPDATE agents SET user_id = $1 WHERE id = $2")
        .bind(owner_user_id)
        .bind(agent_id)
        .execute(pool)
        .await
        .unwrap();

    let message_ids =
        std::array::from_fn(|index| messages[index]["id"].as_str().unwrap().parse().unwrap());
    assert_published_metadata(
        pool,
        client,
        endpoint,
        owner,
        room_id,
        message_ids,
        owner_user_id,
        outsider_user_id,
    )
    .await;
}

async fn assert_published_metadata(
    pool: &PgPool,
    client: &Client,
    endpoint: &str,
    owner: &str,
    room_id: Uuid,
    messages: [Uuid; 4],
    owner_id: i32,
    outsider_id: i32,
) {
    let reference = room_id.simple().to_string()[..11].to_uppercase();
    let matches_reference = format!("A{reference}");
    let other_recipient = format!("B{reference}");
    let other_room = format!("C{reference}");
    for (reference, room_scope, recipient, message) in [
        (&matches_reference, room_id, owner_id, messages[1]),
        (&other_recipient, room_id, outsider_id, messages[3]),
        (&other_room, Uuid::new_v4(), owner_id, messages[3]),
    ] {
        sqlx::query("INSERT INTO messenger_interactions (
            id, reference, kind, status, agent_id, connection_id, service_id, room_id, user_id,
            title, body, options, metadata, prompt_message_id, resolution
        ) SELECT gen_random_uuid(), $1, 'tool_action_authorization', 'RESOLVED',
                 c.agent_id, c.id, c.service_id, $2, $3,
                 'Choose the synthetic outcome', 'Two known choices.',
                 '[{\"id\":\"approved\",\"label\":\"Allowed\",\"aliases\":[\"private fixture alias\"]},{\"id\":\"declined\",\"label\":\"Declined\"}]'::jsonb,
                 '{\"_body_html\":\"<p>Restricted fixture body</p>\",\"_authorization_process_diagram\":{\"fixture\":true}}'::jsonb,
                 $4, '{\"option_id\":\"approved\",\"capture_key\":\"private-fixture-key\"}'::jsonb
            FROM messenger_rooms r JOIN connections c ON c.id = r.connection_id WHERE r.id = $5")
            .bind(reference)
            .bind(room_scope.to_string())
            .bind(format!("user:{recipient}"))
            .bind(message.to_string())
            .bind(room_id)
            .execute(pool).await.unwrap();
    }

    let published_table = json!({
        "id": Uuid::new_v4(), "source": "Warehouse fixture", "connection_id": 41, "service_id": 17,
        "tool_name": "read_inventory", "resource_uri": "ui://fixture/inventory", "opaque_runtime_key":"private-fixture",
        "table": {"title": "Inventory", "columns": ["Site", "Count", "OK"], "rows": [["A", 8, true], ["B", null, false]]},
    });
    let mut invalid_table = published_table.clone();
    invalid_table["table"]["rows"] = json!([["missing cells"]]);
    for (id, metadata) in [
        (
            messages[0],
            json!({"interaction_reference": other_recipient, "selected_option_id": "approved",
                            "galaris.mcp-presentations/v1": [published_table.clone()]}),
        ),
        (
            messages[1],
            json!({"galaris.mcp-presentations/v1": [published_table.clone()]}),
        ),
        (
            messages[2],
            json!({"interaction_reference": matches_reference, "selected_option_id": "approved"}),
        ),
        (
            messages[3],
            json!({"galaris.mcp-presentations/v1": [published_table.clone(), invalid_table]}),
        ),
    ] {
        sqlx::query("UPDATE messenger_messages SET metadata = metadata || $2 WHERE id = $1")
            .bind(id)
            .bind(metadata)
            .execute(pool)
            .await
            .unwrap();
    }

    let (status, page) = get(client, endpoint, owner).await;
    assert_eq!(status, StatusCode::OK, "{page:?}");
    let items = page["items"].as_array().unwrap();
    assert_eq!(
        items[2]["interaction_answer"],
        json!({
            "title": "Choose the synthetic outcome", "reference": matches_reference, "answer": "Allowed",
        })
    );
    assert_eq!(items[0]["mcp_presentations"], json!([]));
    let prompt = &items[1]["interaction"];
    assert_eq!(prompt["reference"], matches_reference);
    assert_eq!(prompt["status"], "RESOLVED");
    assert_eq!(prompt["selected_option_id"], "approved");
    assert_eq!(prompt["is_authorization"], true);
    assert_eq!(prompt["can_answer"], false);
    assert_eq!(
        prompt["options"][0],
        json!({"id":"approved","label":"Allowed"})
    );
    assert!(prompt["body_html"].is_null());
    assert!(prompt["process_diagram"].is_null());
    let mut safe_table = published_table;
    safe_table
        .as_object_mut()
        .unwrap()
        .remove("opaque_runtime_key");
    assert_eq!(items[1]["mcp_presentations"], json!([safe_table]));
    assert!(items[0]["interaction_answer"].is_null());
    assert!(items[3]["interaction"].is_null());
    assert_eq!(items[3]["mcp_presentations"], json!([safe_table]));
}

async fn get(client: &Client, url: &str, bearer: &str) -> (StatusCode, Value) {
    let response = client.get(url).bearer_auth(bearer).send().await.unwrap();
    let status = response.status();
    let body = response.json().await.unwrap();
    (status, body)
}

pub(in crate::app::chat) async fn get_during_write(
    pool: &PgPool,
    mut write: Transaction<'_, Postgres>,
    get: impl Future<Output = (StatusCode, Value)>,
) -> (StatusCode, Value) {
    let writer_pid = sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
        .fetch_one(&mut *write)
        .await
        .unwrap();
    let commit = async {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let waiting = sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS (SELECT FROM pg_stat_activity
                       WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)))",
                )
                .bind(writer_pid)
                .fetch_one(pool)
                .await
                .unwrap();
                if waiting {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("HTTP read must wait for the concurrent transaction");
        write.commit().await.unwrap();
    };
    let (response, ()) = tokio::join!(get, commit);
    response
}
