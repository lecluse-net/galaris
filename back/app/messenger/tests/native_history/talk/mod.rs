use axum::{Json, Router, extract::Query, http::HeaderMap, routing::get};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

pub(in crate::app::messenger) fn routes(pool: PgPool) -> Router {
    Router::new().route("/ocs/v2.php/apps/spreed/api/v1/chat/demo",get(move |headers:HeaderMap,Query(params):Query<HashMap<String,String>>|{
        let pool=pool.clone();
        async move{
            assert_eq!(headers["ocs-apirequest"],"true");
            assert_eq!(params["lookIntoFuture"],"0");
            let (next,data)=match params.get("lastKnownMessageId").map(String::as_str){
                None=>("94",json!([
                    {"id":98,"actorId":"bot","message":"Synthetic reply","timestamp":98},
                    {"id":97,"actorType":"bots","message":"Hidden","timestamp":97},
                    {"id":94,"actorId":"viewer","message":"See {file}","timestamp":94,
                     "messageParameters":{"file":{"type":"file","name":"fixture.pdf","id":9,
                         "path":"folder/fixture.pdf","size":12,"mimetype":"application/pdf"}}}
                ])),
                Some("94")=>("90",json!([
                    {"id":92,"actorId":"shared","message":"Second","timestamp":92},
                    {"id":90,"actorId":"reporter","message":"First","timestamp":90}
                ])),
                Some("90")=>{
                    sqlx::query("UPDATE services SET global_params=jsonb_set(global_params,
                        '{account,value}',to_jsonb('rotated'::text))
                        WHERE messenger_config->>'service'=$2 AND messenger_config->'settings'->>'base_url'=$1")
                        .bind(format!("http://{}",headers["host"].to_str().unwrap()))
                        .bind(crate::modules::ROOM_PROTOCOL).execute(&pool).await.unwrap();
                    ("80",json!([{"id":80,"actorId":"viewer","message":"Stale","timestamp":80}]))
                }
                Some("80")=>{
                    sqlx::query("DELETE FROM messenger_room_users m USING messenger_rooms r,
                        connections c, services s, messenger_users u
                        WHERE r.id=m.room_id AND c.id=r.connection_id AND s.id=c.service_id
                        AND u.id=m.user_id AND u.external_id='viewer' AND r.external_id='demo'
                        AND s.messenger_config->'settings'->>'base_url'=$1")
                        .bind(format!("http://{}",headers["host"].to_str().unwrap()))
                        .execute(&pool).await.unwrap();
                    ("79",json!([{"id":79,"actorId":"viewer","message":"Historical","timestamp":79}]))
                }
                Some("1001")=>{
                    assert_eq!(params["limit"],"200");
                    ("500",Value::Array((501..=1001).map(|id|json!({"id":id,"messageType":"system"})).collect()))
                }
                Some("500")=>{
                    assert_eq!(params["limit"],"200");
                    ("300",Value::Array((301..=500).map(|id|json!({"id":id,"messageType":"system"})).collect()))
                }
                Some("300")=>{
                    assert_eq!(params["limit"],"1");
                    ("299",json!([{"id":299,"messageType":"system"}]))
                }
                _=>panic!("Unexpected history cursor")
            };
            ([("x-chat-last-given",next)],Json(json!({"ocs":{"data":data}})))
        }
    }))
}

pub(in crate::app::messenger) async fn verify(
    pool: &PgPool,
    connection: i32,
    token: &str,
    base: &str,
    client: &reqwest::Client,
) {
    let room: Uuid = sqlx::query_scalar(
        "SELECT id FROM messenger_rooms WHERE connection_id=$1 AND external_id='demo'",
    )
    .bind(connection)
    .fetch_one(pool)
    .await
    .unwrap();
    let get = |query: &'static str| async move {
        client
            .get(format!("{base}/chat/rooms/{room}/messages?{query}"))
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
    let first = get("page_size=3").await;
    assert_eq!(first["provider_history"], true, "{first}");
    assert_eq!(first["history_next_cursor"], "94");
    assert_eq!(first["total"], 2);
    assert_eq!(first["items"][0]["text"], "See fixture.pdf");
    assert_eq!(first["items"][0]["files"].as_array().unwrap().len(), 1);
    assert_eq!(first["items"][1]["direction"], "outbound");
    // Inspect the journal, not just the transient sender projection. Replay
    // must not grant an agent access after its membership has been removed.
    let bot: Uuid = sqlx::query_scalar(
        "DELETE FROM messenger_room_users m USING messenger_users u, connections c
         WHERE m.room_id=$1 AND c.id=$2 AND u.service_id=c.service_id
           AND m.user_id=u.id AND u.external_id='bot' AND u.is_ai AND u.agent_id=c.agent_id
         RETURNING m.user_id",
    )
    .bind(room)
    .bind(connection)
    .fetch_one(pool)
    .await
    .unwrap();
    let reporter = additional_accounts(pool, connection).await;
    let passive:i64=sqlx::query_scalar("SELECT count(*) FROM messenger_messages WHERE messenger_room_id=$1 AND NOT counts_as_unread")
        .bind(room).fetch_one(pool).await.unwrap();
    assert_eq!(passive, 2);
    sqlx::query("UPDATE messenger_messages SET counts_as_unread=true WHERE messenger_room_id=$1 AND remote_message_id='94'")
        .bind(room).execute(pool).await.unwrap();
    let versions = || async move {
        sqlx::query_as::<_, (String, String, String)>(
            "SELECT m.xmin::text,l.xmin::text,f.xmin::text FROM public.messenger_messages m
             JOIN public.messenger_message_files l ON l.message_id=m.id
             JOIN public.messenger_files f ON f.id=l.file_id
             WHERE m.messenger_room_id=$1 AND m.remote_message_id='94'",
        ).bind(room).fetch_one(pool).await.unwrap()
    };
    let original = versions().await;
    let repeated = get("page_size=3").await;
    assert_eq!(versions().await, original, "reopening the same history rewrote a receipt");
    assert_eq!(repeated["total"], 2);
    assert_eq!(repeated["provider_history"], true);
    assert_eq!(repeated["items"][0]["sender"]["is_ai"], false);
    assert_eq!(repeated["items"][0]["is_mine"], true);
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM messenger_room_users WHERE room_id=$1 AND user_id=$2)",
        )
        .bind(room)
        .bind(bot)
        .fetch_one(pool)
        .await
        .unwrap()
    );
    let live:bool=sqlx::query_scalar("SELECT counts_as_unread FROM messenger_messages WHERE messenger_room_id=$1 AND remote_message_id='94'")
        .bind(room).fetch_one(pool).await.unwrap();
    assert!(live);
    let older = get("page_size=3&page=2&history_cursor=94").await;
    assert_eq!(older["total"], 4, "{older}");
    assert_eq!(older["items"][0]["text"], "First");
    assert_eq!(older["items"][1]["text"], "Second");
    let authors: Vec<(String, Option<i32>, bool, bool)> = sqlx::query_as(
        "SELECT u.external_id,u.agent_id,u.is_ai,u.galaris_user_id IS NOT NULL
         FROM messenger_room_users m JOIN messenger_users u ON u.id=m.user_id
         WHERE m.room_id=$1 ORDER BY u.external_id",
    )
    .bind(room)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        authors,
        vec![
            ("reporter".into(), Some(reporter), true, false),
            ("shared".into(), None, false, false),
            ("viewer".into(), None, false, true),
        ]
    );
    assert_eq!(older["history_has_more"], false);
    assert_eq!(get("page=2").await["provider_history"], false);
    let generous = get("page_size=501&history_cursor=1001").await;
    assert_eq!(generous["provider_history"], true, "{generous}");
    assert_eq!(generous["history_next_cursor"], "500");
    let hidden = get("page_size=201&history_cursor=500").await;
    assert_eq!(hidden["history_next_cursor"], "299", "{hidden}");
    assert_eq!(hidden["items"], json!([]));
    let stale = get("page_size=3&history_cursor=90").await;
    assert_eq!(stale["provider_history"], false, "{stale}");
    assert_eq!(stale["total"], 4);
    let response = client
        .get(format!(
            "{base}/chat/rooms/{room}/messages?history_cursor=80"
        ))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::FORBIDDEN);
    sqlx::query("INSERT INTO messenger_room_users(room_id,user_id,role)
        SELECT $1,u.id,'member' FROM messenger_users u JOIN connections c ON c.service_id=u.service_id
        WHERE c.id=$2 AND u.external_id='viewer'")
        .bind(room).bind(connection).execute(pool).await.unwrap();
    sqlx::query("UPDATE messenger_messages SET counts_as_unread=false WHERE messenger_room_id=$1")
        .bind(room)
        .execute(pool)
        .await
        .unwrap();
}

async fn additional_accounts(pool: &PgPool, connection: i32) -> i32 {
    sqlx::query(
        "UPDATE services SET global_params=jsonb_set(global_params,'{account,forced}','false')
         WHERE id=(SELECT service_id FROM connections WHERE id=$1)",
    )
    .bind(connection)
    .execute(pool)
    .await
    .unwrap();
    // A linked human now matches an agent login. Two more accounts share an
    // alias, and a distinct author matches a single configured agent.
    let mut reporter = None;
    for login in ["viewer", "shared", "shared", "reporter"] {
        let agent: i32 = sqlx::query_scalar(
            "WITH agent AS (
                INSERT INTO agents(user_id,title_id,code,first_name,last_name)
                SELECT a.user_id,a.title_id,$2,'Synthetic','Talk'
                FROM connections c JOIN agents a ON a.id=c.agent_id WHERE c.id=$1 RETURNING id
             ), account AS (
                INSERT INTO connections(service_id,agent_id,active)
                SELECT c.service_id,agent.id,false FROM connections c,agent WHERE c.id=$1
                RETURNING id
             ), parameter AS (
                INSERT INTO connection_params(connection_id,param_name,param_value)
                SELECT id,'account',$3 FROM account
             ) SELECT id FROM agent",
        )
        .bind(connection)
        .bind(format!("talk-{}", Uuid::new_v4().simple()))
        .bind(login)
        .fetch_one(pool)
        .await
        .unwrap();
        if login == "reporter" {
            reporter = Some(agent);
        }
    }
    reporter.unwrap()
}
