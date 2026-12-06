use reqwest::Client;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::*;

pub(in crate::app::chat) async fn assert_listing(
    pool: &PgPool,
    client: &Client,
    rooms: &str,
    owner: &str,
    denied_role: &str,
    outsider: &str,
    room_id: Uuid,
    second: Uuid,
    member: Uuid,
    agent: i32,
    viewer: i32,
    outsider_user_id: i32,
) {
    let legacy = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type,updated_at)
         SELECT $1,connection_id,$1::uuid::text,'Canonical historical label','direct','text',
                clock_timestamp()-interval '10 years' FROM messenger_rooms WHERE id=$2",
    )
    .bind(legacy)
    .bind(room_id)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO messenger_room_users(room_id,user_id,role,custom_label)
         SELECT $1,user_id,role,CASE WHEN user_id=$3 THEN 'Private legacy label' ELSE NULL END
         FROM messenger_room_users WHERE room_id=$2",
    )
    .bind(legacy)
    .bind(room_id)
    .bind(member)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE messenger_room_users SET archived=true,muted=true,read_through_position=0
         WHERE room_id=$1 AND user_id=$2",
    )
    .bind(second)
    .bind(member)
    .execute(pool)
    .await
    .unwrap();

    assert_eq!(
        client.get(rooms).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get(client, rooms, denied_role).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(client, rooms, outsider).await,
        (
            StatusCode::OK,
            json!({
                "items": [], "total": 0, "page": 1, "page_size": 50,
            })
        )
    );
    let browser = format!(
        "{rooms}?page=1&page_size=50&search=&include_external=false&include_archived=false"
    );
    let (status, page) = get(client, &browser, owner).await;
    assert_eq!(status, StatusCode::OK, "{page:?}");
    let entries = page["items"].as_array().unwrap();
    assert_eq!(page["total"], 2);
    assert_eq!(page["page_size"], 50);
    assert_eq!(entries[0]["id"], json!(room_id));
    assert_eq!(entries[0]["label"], "Projet synthétique");
    assert_eq!(entries[0]["writable"], true);
    assert_eq!(entries[0]["show_last_message"], false);
    assert_eq!(entries[0]["unread_count"], 2);
    assert_eq!(entries[0]["members"], json!([]));
    let (status, selected) = get(
        client,
        &format!("{rooms}/{}", entries[0]["id"].as_str().unwrap()),
        owner,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(entries[0]["last_message"], selected["last_message"]);
    assert_eq!(entries[1]["id"], json!(legacy));
    assert_eq!(entries[1]["label"], "Private legacy label");

    let (status, paged) = get(client, &format!("{rooms}?page=2&page_size=1"), owner).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(paged["total"], 2);
    assert_eq!(paged["items"], json!([entries[1]]));
    let (status, empty) = get(client, &format!("{rooms}?page=9&page_size=500"), owner).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty["total"], 2);
    assert_eq!(empty["items"], json!([]));
    assert_eq!(
        get(client, &format!("{rooms}?page_size=501"), owner)
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (_, found) = get(client, &format!("{rooms}?search=private%20legacy"), owner).await;
    assert_eq!(found["items"], json!([entries[1]]));
    let (_, archived) = get(client, &format!("{rooms}?include_archived=true"), owner).await;
    assert_eq!(archived["total"], 3);
    let archived_entry = archived["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == json!(second))
        .unwrap();
    assert_eq!(archived_entry["archived"], true);
    assert_eq!(archived_entry["muted"], true);
    assert_eq!(archived_entry["unread_count"], 0);
    let (_, recent) = get(client, &format!("{rooms}?recent_days=7"), owner).await;
    assert_eq!(recent["items"], json!([entries[0]]));
    let (_, unread) = get(
        client,
        &format!("{rooms}?unread_only=true&include_archived=true"),
        owner,
    )
    .await;
    assert_eq!(unread["items"], json!([entries[0]]));
    assert_eq!(
        get(client, &format!("{rooms}?include_external=true"), owner)
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        get(client, &format!("{rooms}?agent_id={agent}"), owner)
            .await
            .0,
        StatusCode::FORBIDDEN
    );

    sqlx::query("UPDATE agents SET user_id=$1 WHERE id=$2")
        .bind(outsider_user_id)
        .bind(agent)
        .execute(pool)
        .await
        .unwrap();
    let (_, retained) = get(client, &browser, owner).await;
    assert_eq!(retained["total"], 2);
    assert_eq!(retained["items"][0]["writable"], false);
    assert_eq!(
        retained["items"][0]["last_message"],
        selected["last_message"]
    );
    assert_eq!(get(client, rooms, outsider).await.1["total"], 0);
    sqlx::query("UPDATE agents SET user_id=$1 WHERE id=$2")
        .bind(viewer)
        .bind(agent)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM messenger_room_users WHERE room_id=$1 AND user_id=$2")
        .bind(legacy)
        .bind(member)
        .execute(pool)
        .await
        .unwrap();
    let (_, remaining) = get(client, &browser, owner).await;
    assert_eq!(remaining["items"], json!([entries[0]]));
}

async fn get(client: &Client, url: &str, bearer: &str) -> (StatusCode, Value) {
    let response = client.get(url).bearer_auth(bearer).send().await.unwrap();
    let status = response.status();
    (
        status,
        serde_json::from_slice(&response.bytes().await.unwrap()).unwrap(),
    )
}
