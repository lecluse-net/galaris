use super::*;

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    endpoint: &str,
    bearer: &str,
    denied: &str,
    owner: i32,
    stranger: i32,
) {
    let code = format!("messenger-{}", Uuid::new_v4().simple());
    let service = sqlx::query_scalar::<_,i32>(
        r#"INSERT INTO services(code,label,description,connection_schema,messenger_config)
           VALUES ($1,'External fixture','','{}','{"service":" Matrix ","secret":"fixture-only"}') RETURNING id"#,
    ).bind(&code).fetch_one(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO messenger_users(id,service_id,galaris_user_id,external_id,display_name)
         VALUES(gen_random_uuid(),$1,$2,'local','Visitor'),(gen_random_uuid(),$1,$3,'other','Other user')",
    ).bind(service).bind(owner).bind(stranger).execute(pool).await.unwrap();
    let url = format!("{endpoint}/identities");
    let unlink = |id: i32, token: &str| {
        client
            .delete(format!("{url}/{id}"))
            .bearer_auth(token)
            .send()
    };
    assert_eq!(get(client, &url, denied).await.0, StatusCode::FORBIDDEN);
    assert_eq!(
        unlink(service, denied).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let (status, items) = get(client, &url, bearer).await;
    assert_eq!(status, StatusCode::OK);
    let rows = items.as_array().unwrap();
    assert!(rows.iter().all(|row| row["service_code"] != "chat"));
    assert_eq!(
        rows.iter()
            .find(|row| row["service_id"] == service)
            .unwrap(),
        &json!({"service_id":service,"service_code":code,"service_label":"External fixture",
                "source":"matrix","external_id":"local","display_name":"Visitor"})
    );
    let chat = sqlx::query_scalar::<_, i32>("SELECT id FROM services WHERE code='chat'")
        .fetch_one(pool)
        .await
        .unwrap();
    for id in [service, service, chat] {
        assert_eq!(
            unlink(id, bearer)
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap(),
            json!({"ok":true})
        );
    }
    let (_, items) = get(client, &url, bearer).await;
    let item = items
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["service_id"] == service)
        .unwrap();
    assert!(item["external_id"].is_null() && item["display_name"].is_null());
    let remaining = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM messenger_users WHERE
         (service_id=$1 AND galaris_user_id=$2 AND external_id='other')
         OR (service_id=$3 AND galaris_user_id=$4)",
    )
    .bind(service)
    .bind(stranger)
    .bind(chat)
    .bind(owner)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(remaining, 2);
}
