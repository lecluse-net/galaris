use axum::http::Method;

use super::*;

pub(super) struct Fixture<'a> {
    pub endpoint: &'a str,
    pub owner: i32,
    pub owner_email: &'a str,
    pub role: i32,
    pub auth_key: &'a str,
    pub legacy: &'a str,
    pub reader: &'a str,
    pub outsider: &'a str,
    pub client_id: Uuid,
    pub connection_id: i32,
}

pub(super) struct DraftJourney {
    pub primary: String,
    pub sent_revision: i32,
    pub followup_id: Uuid,
    pub followup_revision: i32,
    endpoint: String,
    another_browser: String,
    newer: Value,
}

pub(super) async fn prepare(
    pool: &PgPool,
    client: &reqwest::Client,
    fixture: Fixture<'_>,
) -> DraftJourney {
    let endpoint = format!(
        "{}/draft",
        fixture.endpoint.strip_suffix("/messages").unwrap()
    );
    let first = json!({"expected_revision":0, "mutation_key":Uuid::new_v4(),
        "content":{"client_message_id":fixture.client_id,"text":" Bonjour synthétique. "}});
    for unauthorized in [fixture.reader, fixture.outsider] {
        assert_eq!(
            request(client, &endpoint, unauthorized, None).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            request(client, &endpoint, unauthorized, Some(&first))
                .await
                .0,
            StatusCode::FORBIDDEN
        );
    }
    let original = request(client, &endpoint, fixture.legacy, Some(&first)).await;
    assert_eq!(original.0, StatusCode::OK, "{:?}", original.1);
    assert_eq!(original.1["revision"], 1);
    assert_eq!(original.1["content"]["effort"], 2);
    assert_eq!(original.1["content"]["files"], json!([]));
    assert_eq!(
        request(client, &endpoint, fixture.legacy, Some(&first)).await,
        original
    );
    let primary = browser(pool, &fixture).await;
    let another_browser = browser(pool, &fixture).await;
    assert_eq!(request(client, &endpoint, &primary, None).await, original);
    assert_eq!(
        request(client, &endpoint, &another_browser, None).await.1,
        json!({"revision":0,"content":null})
    );
    assert_eq!(
        request(client, &endpoint, fixture.legacy, None).await.1,
        json!({"revision":0,"content":null})
    );

    let rejected_send = json!({"client_message_id":fixture.client_id, "text":"Bonjour synthétique.",
        "draft_revision":1,"reply_to_message_id":Uuid::new_v4()});
    assert_eq!(
        send(client, fixture.endpoint, Some(&primary), &rejected_send)
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(request(client, &endpoint, &primary, None).await, original);

    sqlx::query("UPDATE connections SET active = false WHERE id = $1")
        .bind(fixture.connection_id)
        .execute(pool)
        .await
        .unwrap();
    let followup_id = Uuid::new_v4();
    let followup = json!({"expected_revision":1, "mutation_key":Uuid::new_v4(),
        "content":{"client_message_id":followup_id,"text":"Précise.","effort":4}});
    let mut stale = first.clone();
    stale["mutation_key"] = json!(Uuid::new_v4());
    assert_eq!(
        request(client, &endpoint, &primary, Some(&stale)).await.0,
        StatusCode::CONFLICT
    );
    let saved = request(client, &endpoint, &primary, Some(&followup)).await;
    assert_eq!(saved.0, StatusCode::OK, "{:?}", saved.1);
    assert_eq!(saved.1["revision"], 2);
    assert_eq!(saved.1["content"]["effort"], 4);
    assert_eq!(request(client, &endpoint, &primary, None).await, saved);
    sqlx::query("UPDATE connections SET active = true WHERE id = $1")
        .bind(fixture.connection_id)
        .execute(pool)
        .await
        .unwrap();
    DraftJourney {
        endpoint,
        primary,
        another_browser,
        sent_revision: 1,
        followup_id,
        followup_revision: 2,
        newer: saved.1,
    }
}

impl DraftJourney {
    pub(super) async fn assert_newer_present(&self, client: &reqwest::Client) {
        assert_eq!(
            request(client, &self.endpoint, &self.primary, None).await,
            (StatusCode::OK, self.newer.clone())
        );
    }

    pub(super) async fn assert_cleared(&self, client: &reqwest::Client) {
        assert_eq!(
            request(client, &self.endpoint, &self.primary, None).await,
            (StatusCode::OK, json!({"revision":3,"content":null}))
        );
    }

    pub(super) async fn assert_autosave_cannot_restore_sent_message(
        &self,
        client: &reqwest::Client,
        endpoint: &str,
        before: i32,
        autosave_first: bool,
    ) -> i32 {
        let browser = &self.another_browser;
        let local = Uuid::new_v4();
        // Leaving Deep journals the message without requiring a new inference
        // or a model that can still enter Deep.
        let send_body = json!({"client_message_id":local,"text":"@deep","expected_deep":true,
            "draft_revision":before,"draft_file_keys":[]});
        let mut save = json!({"expected_revision":before,"mutation_key":Uuid::new_v4(),
            "content":{"client_message_id":local,"text":"@deep"}});
        if autosave_first {
            // The save commits, but the client posts with its old cursor.
            let saved = request(client, &self.endpoint, browser, Some(&save)).await;
            assert_eq!(saved.0, StatusCode::OK, "{:?}", saved.1);
            assert_eq!(saved.1["revision"], before + 1);
        }
        let first = send(client, endpoint, Some(browser), &send_body).await;
        assert_eq!(first.0, StatusCode::CREATED, "{:?}", first.1);
        assert_eq!(first.1["external_id"], json!(local));
        assert_eq!(send(client, endpoint, Some(browser), &send_body).await, first);
        let cleared = before + if autosave_first { 2 } else { 1 };
        let empty = (StatusCode::OK, json!({"revision":cleared,"content":null}));
        assert_eq!(request(client, &self.endpoint, browser, None).await, empty);
        assert_eq!(
            request(client, &self.endpoint, browser, Some(&save)).await.0,
            StatusCode::CONFLICT
        );
        // A retry rebased against the current draft revision still refers
        // to the already-published identity and must not restore it.
        save["expected_revision"] = json!(cleared);
        save["mutation_key"] = json!(Uuid::new_v4());
        assert_eq!(
            request(client, &self.endpoint, browser, Some(&save)).await.0,
            StatusCode::CONFLICT
        );
        assert_eq!(request(client, &self.endpoint, browser, None).await, empty);
        self.assert_cleared(client).await;
        cleared
    }
}

async fn browser(pool: &PgPool, fixture: &Fixture<'_>) -> String {
    let family = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO user_refresh_sessions (user_id,family_id,token_hash,expires_at,created_at)
         VALUES ($1,$2,$3,clock_timestamp() + interval '10 minute',clock_timestamp())",
    )
    .bind(fixture.owner)
    .bind(family.to_string())
    .bind(family.simple().to_string())
    .execute(pool)
    .await
    .unwrap();
    encode(
        &Header::default(),
        &json!({"sub":fixture.owner_email,"user_id":fixture.owner,
        "role_id":fixture.role,"session_family":family,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(fixture.auth_key.as_bytes()),
    )
    .unwrap()
}

pub(super) async fn request(
    client: &reqwest::Client,
    endpoint: &str,
    bearer: &str,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let method = if body.is_some() {
        Method::PUT
    } else {
        Method::GET
    };
    let request = client.request(method, endpoint).bearer_auth(bearer);
    let request = if let Some(body) = body {
        request
            .header("content-type", "application/json")
            .body(body.to_string())
    } else {
        request
    };
    let result = request.send().await.unwrap();
    let status = result.status();
    let bytes = result.bytes().await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}
