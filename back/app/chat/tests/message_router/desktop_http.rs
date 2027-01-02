//! Exercise one-use desktop consent over HTTP with a synthetic JPEG.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
const HEADER: &str = "X-Galaris-Chat-Desktop";
const KEY: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

// Keep the service, permissions and grant local to this transaction. Use
// the actual admitted Chat message and native catalogue for the scope checks.
async fn private_control(
    pool: &PgPool, key: &Encryption, room: Uuid, tab: Uuid,
    claim: &crate::app::conversation::inference::RoundClaim,
) {
    use crate::app::{chat::mcp_port::native::{Context, desktop}, services::external_mcp};
    use crate::app::chat::execution_port::execution::catalogue::append_vnc;
    use sha2::{Digest, Sha256};
    let mut tx = pool.begin().await.unwrap();
    let user = sqlx::query_scalar::<_, i32>("SELECT user_id FROM chat_desktop_screen_sessions WHERE id=$1")
        .bind(tab).fetch_one(&mut *tx).await.unwrap();
    let context = Context::Conversation { claim: claim.clone(), requester: user, terminal_at: None };
    let relay = Uuid::new_v4();
    let service = sqlx::query_scalar::<_, i32>(
        "INSERT INTO services(code,label,description,connection_schema,mcp_config)
         VALUES('vnc','Synthetic monitor','',jsonb_build_object('params','{}'::jsonb),$1)
         ON CONFLICT(code) DO NOTHING RETURNING id",
    ).bind(json!({"type":"http","url":format!("http://127.0.0.1:8000/api/services/desktop-mcp/{relay}/mcp"),
        "headers":{"X-Desktop-MCP-Service":"d".repeat(43)}})).fetch_optional(&mut *tx).await.unwrap();
    if let Some(service) = service {
        sqlx::query("INSERT INTO desktop_mcp_relays(id,service_id,desktop_digest,service_digest) VALUES($1,$2,$3,$4)")
            .bind(relay).bind(service).bind("a".repeat(64)).bind("b".repeat(64))
            .execute(&mut *tx).await.unwrap();
    }
    let connection = sqlx::query_scalar::<_, i32>(
        "INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='vnc' RETURNING id",
    ).bind(claim.agent_id).fetch_one(&mut *tx).await.unwrap();
    sqlx::query("UPDATE llms SET input_image=true WHERE id=$1").bind(claim.model_id).execute(&mut *tx).await.unwrap();
    let mut tools = Vec::new();
    append_vnc(&mut tx, &context, key, Some(claim.model_id), &mut tools).await.unwrap();
    assert!(tools.is_empty(), "ordinary screenshot permission granted control");
    assert!(desktop::skill(&tools).is_none());
    for (target, allowed) in [(Uuid::new_v4(), false), (room, true), (Uuid::new_v4(), false), (room, true)] {
        let grant = external_mcp::desktop::resolve(&mut tx, key, claim.agent_id, user, target, tab, None)
            .await.unwrap().unwrap();
        sqlx::query("UPDATE chat_desktop_screen_sessions SET control_binding=$2 WHERE id=$1")
            .bind(tab).bind(hex::encode(Sha256::digest(grant.binding().0))).execute(&mut *tx).await.unwrap();
        tools.clear();
        append_vnc(&mut tx, &context, key, Some(claim.model_id), &mut tools).await.unwrap();
        assert_eq!(tools.iter().any(|d| d.name == "vnc_mouse"), allowed);
        assert_eq!(desktop::skill(&tools).is_some(), allowed);
    }
    let text_only: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label,input_image)
         SELECT llm_provider_id,'desktop-text','desktop-text','Text only',false FROM llms WHERE id=$1 RETURNING id",
    ).bind(claim.model_id).fetch_one(&mut *tx).await.unwrap();
    tools.clear();
    append_vnc(&mut tx, &context, key, Some(text_only), &mut tools).await.unwrap();
    assert!(tools.is_empty(), "a text-only fallback cannot receive desktop frames");
    assert!(desktop::skill(&tools).is_none());
    sqlx::query("UPDATE connections SET active=false WHERE id=$1").bind(connection).execute(&mut *tx).await.unwrap();
    tools.clear();
    append_vnc(&mut tx, &context, key, Some(claim.model_id), &mut tools).await.unwrap();
    assert!(tools.is_empty());
    tx.rollback().await.unwrap();
}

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
        // A genuine wide screenshot must remain usable above both former limits.
        let pixels: Vec<u8> = (0..1921 * 1200 * 3u32)
            .map(|n| (n.wrapping_mul(2654435761).rotate_left(n % 31) >> 24) as u8)
            .collect();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut photo, 98)
            .encode(&pixels, 1921, 1200, image::ExtendedColorType::Rgb8)
            .unwrap();
        assert!(photo.len() > 1_500_000);
        use crate::app::{chat::desktop_screen::consent, conversation::inference::RoundClaim};
        let origin: Value = sqlx::query_scalar("SELECT (i.authority->'origin_claim')-'kind' FROM llm_inferences i JOIN conversation_round_attempts a ON a.id=i.id WHERE a.round_id=$1").bind(round).fetch_one(pool).await.unwrap();
        let claim: RoundClaim = serde_json::from_value(origin).unwrap();
        let relay = Uuid::new_v4();
        for (target, agent) in [(room, claim.agent_id), (Uuid::new_v4(), claim.agent_id), (room, -1)] {
            let reply = self.post(&format!(
                "/poll?initialize=true&room={target}&agent={agent}&relay={relay}",
            )).send().await.unwrap();
            assert_eq!(reply.status(), StatusCode::FORBIDDEN);
            assert!(reply.headers().get("x-galaris-chat-control").is_none());
        }
        private_control(pool, encryption, room, source, &claim).await;
        // A live screenshot session cannot be renewed as a control grant.
        let refresh = format!("/poll?room={room}&agent={}", claim.agent_id);
        assert_eq!(self.post(&refresh).send().await.unwrap().status(), StatusCode::FORBIDDEN);
        assert!(consent::begin(pool, &claim, " ").await.is_err());
        let cancelled = consent::begin(pool, &claim, "Cancelled request").await.unwrap();
        let mut other = claim.clone();
        other.round_id = Uuid::new_v4();
        consent::cancel(pool, &other, cancelled).await.unwrap();
        assert!(consent::take(pool, &claim, cancelled, encryption).await.unwrap().is_none());
        for _ in 0..2 {
            consent::cancel(pool, &claim, cancelled).await.unwrap();
        }
        assert!(consent::take(pool, &claim, cancelled, encryption).await.is_err());
        for allow in [true, false] {
            let id = consent::begin(pool, &claim, "Synthetic consent")
                .await
                .unwrap();
            assert!(
                consent::take(pool, &claim, id, encryption)
                    .await
                    .unwrap()
                    .is_none()
            );
            let path = format!("/{id}/complete");
            assert_eq!(
                self.post(&path).send().await.unwrap().status(),
                StatusCode::NOT_FOUND
            );
            let prompt = self.post("/poll").send().await.unwrap();
            assert_eq!(prompt.status(), StatusCode::OK);
            let prompt: Value = serde_json::from_slice(&prompt.bytes().await.unwrap()).unwrap();
            assert_eq!(prompt["id"], json!(id));
            assert_eq!(prompt["agent"], "Fixture Assistant");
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
                for (mime, data, status) in [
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
                        StatusCode::UNSUPPORTED_MEDIA_TYPE,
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
                "SELECT outcome,image_ciphertext FROM chat_desktop_screen_requests WHERE id=$1 AND room_id=$2",
            )
            .bind(id)
            .bind(room)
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
            let result = consent::take(pool, &claim, id, encryption).await;
            if allow {
                assert_eq!(result.unwrap().unwrap(), photo);
            } else {
                assert!(matches!(
                    result,
                    Err(crate::app::inference::contracts::InferenceError::Unavailable(
                        "The desktop did not authorize a screenshot."
                    ))
                ));
            }
            assert!(consent::take(pool, &claim, id, encryption).await.is_err());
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

impl<'a> Tab<'a> {
    pub(super) async fn register(
        client: &'a reqwest::Client,
        origin: &str,
        token: &'a str,
    ) -> Self {
        let tab = Self {
            root: format!("{origin}/api/chat/desktop-screen"),
            client,
            token,
        };
        assert_eq!(
            tab.post("/poll?initialize=true")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        tab
    }

    pub(super) async fn respond(&self, pool: &PgPool, round: Uuid, allow: bool) {
        let bytes = self
            .post("/poll")
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let prompt: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(prompt["reason"], "Read the selected window.");
        if allow {
            // A fresh lease does not need a write at every heartbeat.
            // Make renewal due while the local consent dialog is still open,
            // without reviving an expired or revoked claim.
            let before = sqlx::query_scalar::<_, chrono::DateTime<Utc>>(
                "UPDATE conversation_rounds
                 SET lease_expires_at=least(lease_expires_at,clock_timestamp()+interval '20 seconds')
                 WHERE id=$1 AND lease_token IS NOT NULL AND lease_expires_at>clock_timestamp()
                 RETURNING lease_expires_at",
            )
            .bind(round)
            .fetch_one(pool)
            .await
            .unwrap();
            let expiry = || async {
                sqlx::query_scalar::<_, chrono::DateTime<Utc>>(
                    "SELECT lease_expires_at FROM conversation_rounds WHERE id=$1",
                )
                .bind(round)
                .fetch_one(pool)
                .await
                .unwrap()
            };
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while expiry().await <= before {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("the worker must keep the round alive during consent");
        }
        let id = prompt["id"].as_str().unwrap();
        let mut reply = self.post(&format!("/{id}/complete"));
        if allow {
            let mut image = Vec::new();
            image::codecs::jpeg::JpegEncoder::new(&mut image)
                .encode(&[111; 24 * 24 * 3], 24, 24, image::ExtendedColorType::Rgb8)
                .unwrap();
            reply = reply.header("content-type", "image/jpeg").body(image);
        }
        assert_eq!(reply.send().await.unwrap().status(), StatusCode::NO_CONTENT);
    }
}
