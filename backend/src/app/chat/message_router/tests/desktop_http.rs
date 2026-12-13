//! Exercise the real HTTP transport with an explicitly seeded pending request
//! and a generated solid-colour JPEG. No display or capture API is involved.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
const HEADER: &str = "X-Galaris-Chat-Desktop";
const KEY: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

pub(super) struct Tab<'a> {
    root: String,
    client: &'a reqwest::Client,
    token: &'a str,
}

impl<'a> Tab<'a> {
    pub(super) async fn open(
        client: &'a reqwest::Client,
        origin: &str,
        token: &'a str,
        legacy: &str,
        reader: &str,
    ) -> Self {
        let tab = Self {
            root: format!("{origin}/api/chat/desktop-screen"),
            client,
            token,
        };
        for (bearer, key, status) in [
            (legacy, KEY, StatusCode::FORBIDDEN),
            (reader, KEY, StatusCode::FORBIDDEN),
            (token, "short", StatusCode::FORBIDDEN),
            (token, KEY, StatusCode::OK),
        ] {
            let reply = client
                .post(format!("{}/poll?initialize=true", tab.root))
                .bearer_auth(bearer)
                .header(HEADER, key)
                .send()
                .await
                .unwrap();
            assert_eq!(reply.status(), status);
            if status == StatusCode::OK {
                assert_eq!(reply.bytes().await.unwrap().as_ref(), b"null")
            }
        }
        tab
    }

    pub(super) async fn send(&self, url: &str, draft: &Value) -> (StatusCode, Value) {
        let response = self
            .client
            .post(url)
            .bearer_auth(self.token)
            .header(HEADER, KEY)
            .header("content-type", "application/json")
            .body(draft.to_string())
            .send()
            .await
            .unwrap();
        (
            response.status(),
            serde_json::from_slice(&response.bytes().await.unwrap()).unwrap(),
        )
    }

    fn post(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .post(format!("{}{path}", self.root))
            .bearer_auth(self.token)
            .header(HEADER, KEY)
    }

    pub(super) async fn exercise(
        &self,
        pool: &PgPool,
        encryption: &Encryption,
        room: Uuid,
        round: Uuid,
        receipt: &Value,
        other_login: &str,
    ) {
        let source: Uuid = sqlx::query_scalar(
            "SELECT s.id FROM chat_desktop_screen_sessions s
            JOIN messenger_messages m ON m.metadata->>'chat_desktop_screen_source'=s.id::text
            WHERE m.id=$1 AND s.user_id=m.requester_user_id AND s.expires_at>now()",
        )
        .bind(serde_json::from_value::<Uuid>(receipt["id"].clone()).unwrap())
        .fetch_one(pool)
        .await
        .unwrap();
        assert!(!receipt.to_string().contains(&source.to_string()));
        let mut photo = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut photo)
            .encode(&[92; 32 * 24 * 3], 32, 24, image::ExtendedColorType::Rgb8)
            .unwrap();
        for allow in [true, false] {
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO chat_desktop_screen_requests
                (id,session_id,round_id,room_id,agent_label,reason,expires_at)
                VALUES($1,$2,$3,$4,'Synthetic agent','Synthetic consent',clock_timestamp()+interval '50 seconds')")
                .bind(id).bind(source).bind(round).bind(room).execute(pool).await.unwrap();
            let path = format!("/{id}/complete");
            assert_eq!(
                self.post(&path).send().await.unwrap().status(),
                StatusCode::NOT_FOUND
            );
            let prompt = self.post("/poll").send().await.unwrap();
            assert_eq!(prompt.status(), StatusCode::OK);
            let prompt: Value = serde_json::from_slice(&prompt.bytes().await.unwrap()).unwrap();
            assert_eq!(prompt["id"], json!(id));
            assert_eq!(prompt["agent"], "Synthetic agent");
            assert_eq!(prompt["reason"], "Synthetic consent");
            assert_eq!(prompt.as_object().unwrap().len(), 4);
            assert!(
                prompt["expires_at"]
                    .as_str()
                    .unwrap()
                    .parse::<chrono::DateTime<Utc>>()
                    .unwrap()
                    > Utc::now()
            );
            let accept = || {
                self.post(&path)
                    .header("content-type", "image/jpeg")
                    .body(photo.clone())
            };
            if allow {
                for (bearer, key) in [(self.token, OTHER), (other_login, KEY)] {
                    let other_tab = self
                        .client
                        .post(format!("{}/poll?initialize=true", self.root))
                        .bearer_auth(bearer)
                        .header(HEADER, key)
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(other_tab.status(), StatusCode::OK);
                    let reply = self
                        .client
                        .post(format!("{}{path}", self.root))
                        .bearer_auth(bearer)
                        .header(HEADER, key)
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(reply.status(), StatusCode::NOT_FOUND);
                    let closed = self
                        .client
                        .delete(&self.root)
                        .bearer_auth(bearer)
                        .header(HEADER, key)
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(closed.status(), StatusCode::NO_CONTENT);
                }
                let mut wide = Vec::new();
                image::codecs::jpeg::JpegEncoder::new(&mut wide)
                    .encode(&[0; 1921 * 3], 1921, 1, image::ExtendedColorType::Rgb8)
                    .unwrap();
                for (mime, data, status) in [
                    ("image/jpeg", wide, StatusCode::UNSUPPORTED_MEDIA_TYPE),
                    (
                        "image/png",
                        photo.clone(),
                        StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    ),
                    (
                        "image/jpeg",
                        vec![0; 30],
                        StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    ),
                    (
                        "image/jpeg",
                        vec![0; 1_500_001],
                        StatusCode::PAYLOAD_TOO_LARGE,
                    ),
                ] {
                    let reply = self
                        .post(&path)
                        .header("content-type", mime)
                        .body(data)
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(reply.status(), status);
                }
            }
            // A late second answer cannot reverse the first decision.
            for image in [allow, !allow] {
                let request = if image { accept() } else { self.post(&path) };
                assert_eq!(
                    request.send().await.unwrap().status(),
                    StatusCode::NO_CONTENT
                );
            }
            let active = self
                .post(&format!("/poll?active={id}"))
                .send()
                .await
                .unwrap();
            assert_eq!(active.status(), StatusCode::GONE);
            let (outcome, cipher): (String, Option<String>) = sqlx::query_as(
                "SELECT outcome,image_ciphertext FROM chat_desktop_screen_requests WHERE id=$1",
            )
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
            if allow {
                assert_eq!(outcome, "approved");
                assert_eq!(
                    encryption.decrypt(&cipher.unwrap()).unwrap(),
                    STANDARD.encode(&photo)
                );
            } else {
                assert_eq!(outcome, "declined");
                assert!(cipher.is_none());
            }
        }
        let closed = self
            .client
            .delete(&self.root)
            .bearer_auth(self.token)
            .header(HEADER, KEY)
            .send()
            .await
            .unwrap();
        assert_eq!(closed.status(), StatusCode::NO_CONTENT);
        let gone: bool = sqlx::query_scalar(
            "SELECT NOT EXISTS(SELECT FROM chat_desktop_screen_requests WHERE session_id=$1)
            AND NOT EXISTS(SELECT FROM chat_desktop_screen_sessions WHERE id=$1)",
        )
        .bind(source)
        .fetch_one(pool)
        .await
        .unwrap();
        assert!(gone);
    }
}
