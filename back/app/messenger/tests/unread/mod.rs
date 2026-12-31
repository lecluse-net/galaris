//! Shared with the Messenger discovery fixture so only one test edits the
//! global channel setting and both consumers use the same Talk account.
use crate::app::messenger::native_history::provider::tests as history;
use axum::{Json, Router, http::HeaderMap, routing::get};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::sync::{
    Arc,
    atomic::{AtomicI32, AtomicUsize, Ordering::SeqCst},
};

#[derive(Default, Clone)]
pub(crate) struct Talk {
    calls: Arc<AtomicUsize>,
    rotate: Arc<AtomicI32>,
}

impl Talk {
    pub(crate) fn routes(&self, pool: PgPool) -> Router {
        let talk = self.clone();
        Router::new().merge(history::routes(pool.clone())).route(
            "/ocs/v2.php/apps/spreed/api/v4/room",
            get(move |headers: HeaderMap| {
                let talk = talk.clone();
                let pool = pool.clone();
                async move {
                    assert_eq!(headers["ocs-apirequest"], "true");
                    talk.calls.fetch_add(1, SeqCst);
                    let changed = talk.rotate.swap(0, SeqCst);
                    if changed > 0 {
                        sqlx::query(
                            "UPDATE services SET global_params=jsonb_set(global_params,
                        '{account,value}',to_jsonb('changed'::text))
                        WHERE id=(SELECT service_id FROM connections WHERE id=$1)",
                        )
                        .bind(changed)
                        .execute(&pool)
                        .await
                        .unwrap();
                    }
                    Json(json!({"ocs":{"data":[
                        {"token":"demo","unreadMessages":"7"},
                        {"token":"local","unreadMessages":0},
                        {"token":"archived","unreadMessages":88},
                        {"token":"unlisted","unreadMessages":99}
                    ]}}))
                }
            }),
        )
    }

    pub(crate) async fn verify(
        &self,
        pool: &PgPool,
        connection: i32,
        token: &str,
        url: &str,
        client: &reqwest::Client,
    ) {
        sqlx::query("WITH identity AS (
            INSERT INTO messenger_users(id,service_id,external_id,display_name,galaris_user_id,is_ai)
            SELECT gen_random_uuid(),c.service_id,'viewer','Talk viewer',a.user_id,false
            FROM connections c JOIN agents a ON a.id=c.agent_id WHERE c.id=$1 RETURNING id
        ), rooms AS (
            INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
            SELECT gen_random_uuid(),$1,token,'Unread fixture '||token,'group','text'
            FROM unnest(ARRAY['demo','local','archived']) AS t(token) RETURNING id,external_id
        ), local_message AS (
            INSERT INTO messenger_messages(id,connection_id,service_id,platform,remote_message_id,
                direction,messenger_room_id,text,counts_as_unread)
            SELECT gen_random_uuid(),$1,c.service_id,$2,gen_random_uuid()::text,
                'outbound',r.id,'Synthetic observation',true FROM rooms r JOIN connections c ON c.id=$1
            WHERE r.external_id='local'
        )
        INSERT INTO messenger_room_users(room_id,user_id,archived)
        SELECT rooms.id,identity.id,rooms.external_id='archived' FROM rooms CROSS JOIN identity")
            .bind(connection).bind(crate::modules::ROOM_PROTOCOL).execute(pool).await.unwrap();
        let base = url.strip_suffix("/messenger").unwrap();
        history::verify(pool, connection, token, base, client).await;
        let page = |number: usize| async move {
            client
                .get(format!(
                    "{base}/chat/rooms?include_external=true&include_archived=true&search=Unread&page={number}"
                ))
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        };
        let before = self.calls.load(SeqCst);
        let empty = page(2).await;
        assert_eq!(empty["total"], 3);
        assert_eq!(empty["items"], json!([]));
        assert_eq!(self.calls.load(SeqCst), before);
        for (request, expected) in [(1, 7), (2, 0)] {
            if request == 2 {
                self.rotate.store(connection, SeqCst);
            }
            let response = page(1).await;
            assert_eq!(self.calls.load(SeqCst), before + request, "{response}");
            assert_eq!(response["total"], 3, "{response}");
            for (id, count) in [("demo", expected), ("local", 1), ("archived", 0)] {
                let room = response["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|row| row["external_id"] == id)
                    .unwrap();
                assert_eq!(room["unread_count"], count, "{room}");
            }
        }
    }
}
