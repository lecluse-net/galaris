use super::*;

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    endpoint: &str,
    read: &str,
    wide: &str,
    denied: &str,
    other_user: i32,
) {
    let frequent = format!("{endpoint}/emojis/frequent");
    let usage = format!("{endpoint}/emojis/usage");
    let record = |token: &str, emoji: &str| {
        client
            .post(&usage)
            .bearer_auth(token)
            .json(&json!({"emoji": emoji}))
            .send()
    };
    sqlx::query("INSERT INTO chat_emoji_usages(user_id,emoji,usage_count) VALUES($1,'🚲',500)")
        .bind(other_user)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        get(client, &frequent, read).await,
        (StatusCode::OK, json!({"limit":25,"items":[]}))
    );
    assert_eq!(
        get(client, &frequent, denied).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        record(denied, "🙂").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    for invalid in ["hello", "🙂 ", "👀 👏", &"👏".repeat(65)] {
        assert_eq!(
            record(read, invalid).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let (a, b) = tokio::join!(record(read, "👩‍🔬"), record(wide, "👩‍🔬"));
    for response in [a.unwrap(), b.unwrap()] {
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.json::<Value>().await.unwrap()["items"], json!(["👩‍🔬"]));
    }
    let response = record(read, "1️⃣").await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let expected = json!({"items":["👩‍🔬","1️⃣"], "limit":25});
    assert_eq!(response.json::<Value>().await.unwrap(), expected);
    assert_eq!(
        get(client, &frequent, wide).await,
        (StatusCode::OK, expected)
    );
}
