use super::*;
use crate::app::{
    conversation::external_text_admission::{Admission, admit_observed_text},
    messenger::external_ingress::{self, ObservedText, RoomKind, Scope, matrix, push},
};
use axum::{
    extract::Request,
    response::{IntoResponse, Response},
};
use sqlx::PgPool;
const WEBHOOK_SECRET: &str = "synthetic-whatsapp-review-signing-fixture";
type Error = Box<dyn std::error::Error>;

pub(super) async fn upstream(
    axum::Extension(sends): axum::Extension<Arc<AtomicUsize>>,
    request: Request,
) -> Response {
    let path = request.uri().path();
    if path.contains("/spreed/api/") {
        assert_eq!(request.headers()["ocs-apirequest"], "true");
        let ocs = |data: Value| {
            Json(json!({"ocs":{"meta":{"status":"ok","statuscode":200},"data":data}}))
                .into_response()
        };
        if path.ends_with("/v4/room") {
            let last = if sends
                .compare_exchange(2, 3, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                15
            } else {
                20
            };
            return ocs(json!([
                {"type":1,"token":"review","actorId":"helper","lastMessage":{"id":last}},
                {"type":1,"token":"old","isArchived":true,"lastMessage":{"id":50}},
                {"type":2,"token":"group","lastMessage":{"id":80}}
            ]));
        }
        if path.ends_with("/room/review") {
            return ocs(json!({"token":"review","type":1,"actorId":"helper"}));
        }
        if path.ends_with("/room/review/participants") {
            return ocs(
                json!([{"actorType":"users","actorId":"helper"},{"actorType":"users","actorId":"reviewer"}]),
            );
        }
        assert!(path.ends_with("/chat/review"));
        if request.method() == axum::http::Method::POST {
            let bytes = axum::body::to_bytes(request.into_body(), 65536)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            if body["replyTo"] == 18 {
                assert_eq!(body["message"], "Ready to review");
                assert_eq!(sends.fetch_add(1, Ordering::SeqCst), 3);
                return ocs(json!({"id":21,"actorId":"helper","token":"review"}));
            }
            assert_eq!(body["replyTo"], 10);
            assert!(body["message"].as_str().unwrap().contains("Which option?"));
            let count = sends.fetch_add(1, Ordering::SeqCst);
            assert!(count < 2);
            return ocs(json!({"id":11+count,"actorId":"helper","token":"review"}));
        }
        let query = request.uri().query().unwrap();
        let now = chrono::Utc::now().timestamp();
        if query.contains("lookIntoFuture=0") {
            let mut messages = vec![
                json!({"id":10,"actorId":"reviewer","message":"Start review","timestamp":now}),
            ];
            if sends.load(Ordering::SeqCst) >= 2 {
                messages
                    .push(json!({"id":12,"actorId":"helper","message":"Reminder","timestamp":now}));
                messages.push(
                    json!({"id":15,"actorId":"reviewer","message":"Option Amber","timestamp":now}),
                );
            }
            return ocs(json!(messages));
        }
        assert!(query.contains("setReadMarker=0"));
        if query.contains("lastKnownMessageId=15") && sends.load(Ordering::SeqCst) >= 3 {
            let files = json!({"id":20,"actorType":"users","actorId":"reviewer","message":"","timestamp":now,
                "messageParameters":{
                    "a":{"type":"file","name":"Agenda.txt","mimetype":"text/plain","id":51,"size":12,"path":"/Shared/Agenda.txt"},
                    "b":{"type":"file","name":"Map.png","mimetype":"image/png","id":52,"size":23,"path":"/Shared/Map.png"}
                }});
            let item = json!({"id":18,"actorType":"users","actorId":"reviewer","message":"Start review","timestamp":now});
            return ocs(json!([
                {"id":15,"actorType":"users","actorId":"reviewer","message":"Old input","timestamp":now},
                {"id":16,"actorType":"users","actorId":"stranger","message":"Other member","timestamp":now},
                {"id":17,"actorType":"users","actorId":"helper","message":"Echo","timestamp":now},
                item,item,files,files
            ]));
        }
        if sends.load(Ordering::SeqCst) < 2 {
            return ocs(json!([]));
        }
        return ocs(json!([
            {"id":13,"actorId":"stranger","actorType":"users","parent":{"id":12},"message":"Other answer","timestamp":now},
            {"id":14,"actorId":"reviewer","actorType":"users","parent":{"id":9},"message":"Other discussion","timestamp":now},
            {"id":15,"actorId":"reviewer","actorType":"users","parent":{"id":12},"message":"Option Amber","timestamp":now}
        ]));
    }
    if path.ends_with("/800") {
        return Json(json!({"id":"800","verified_name":"Review"})).into_response();
    }
    if path.ends_with("/800/messages") {
        let bytes = axum::body::to_bytes(request.into_body(), 65536)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["to"], "123");
        if body["text"]["body"] == "Ready to review" {
            assert_eq!(sends.fetch_add(1, Ordering::SeqCst), 0);
            assert_eq!(body["context"]["message_id"], "wa.source");
            return Json(json!({"messages":[{"id":"wa.ordinary"}]})).into_response();
        }
        let index = sends.fetch_add(1, Ordering::SeqCst).checked_sub(1).unwrap();
        if index == 0 {
            assert_eq!(body["context"]["message_id"], "wa.source");
            assert!(
                body["text"]["body"]
                    .as_str()
                    .unwrap()
                    .contains("Which option?")
            );
        } else {
            assert_eq!(index, 1);
            assert_eq!(body["template"]["name"], "review_reminder");
            assert_eq!(body["template"]["language"]["code"], "en_US");
            assert!(
                body["template"]["components"][0]["parameters"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("Which option?")
            );
        }
        return Json(json!({"messages":[{"id":format!("wa.question.{index}")}]})).into_response();
    }
    if path.ends_with("/getMe") {
        return Json(json!({"ok":true,"result":{"id":123456,"first_name":"Synthetic bot","is_bot":true,"username":"ProofBot"}})).into_response();
    }
    if path.ends_with("/sendMessage") {
        let bytes = axum::body::to_bytes(request.into_body(), 65536)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["chat_id"], 20);
        assert!(body["text"].as_str().unwrap().contains("Which option?"));
        return Json(
            json!({"ok":true,"result":{"chat":{"id":20},"date":chrono::Utc::now().timestamp(),
                "message_id":2+sends.fetch_add(1, Ordering::SeqCst),"from":{"id":123456,"is_bot":true}}}),
        )
        .into_response();
    }
    if path.ends_with("/account/whoami") {
        return Json(json!({"user_id":"@bot:test"})).into_response();
    }
    if path.ends_with("/state/m.room.encryption") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if path.ends_with("/joined_members") {
        return Json(json!({"joined":{"@bot:test":{},"@human:test":{}}})).into_response();
    }
    if path.contains("/send/m.room.message/") && request.method() == axum::http::Method::PUT {
        let bytes = axum::body::to_bytes(request.into_body(), 65536)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(body["body"].as_str().unwrap().contains("Which option?"));
        assert_eq!(body["m.relates_to"]["m.in_reply_to"]["event_id"], "$source");
        return Json(json!({"event_id":"$question"})).into_response();
    }
    StatusCode::BAD_REQUEST.into_response()
}

pub(super) fn peer(platform: &str) -> &'static str {
    if platform == "whatsapp" {
        "123"
    } else if matches!(platform, "nextcloud_talk" | "one_bot") {
        "reviewer"
    } else if platform == "telegram" {
        "20"
    } else {
        "@human:test"
    }
}

async fn record(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: Scope,
    reply: bool,
) -> Result<Uuid, Error> {
    let mut event = observation(reply);
    if scope.protocol == "telegram" {
        event.room_id = "20";
        event.sender_id = peer(scope.protocol);
        event.recipient_id = "123456";
        event.remote_id = if reply { "20:4" } else { "20:1" };
        event.reply_to = reply.then_some("20:3");
        let receipt = external_ingress::record(
            tx,
            scope,
            reply.then_some(2),
            if reply { 4 } else { 2 },
            Some(event),
        )
        .await?;
        Ok(receipt.message.unwrap())
    } else {
        Ok(push::record(tx, scope, event, None).await?)
    }
}

fn observation(reply: bool) -> ObservedText<'static> {
    ObservedText {
        remote_id: if reply { "$answer" } else { "$source" },
        room_id: "!direct:test",
        room_label: "Direct",
        room_kind: RoomKind::Direct,
        sender_id: "@human:test",
        sender_label: "Reviewer",
        sender_profile: &Value::Null,
        recipient_id: "@bot:test",
        recipient_label: "Bot",
        text: if reply {
            "Option Amber"
        } else {
            "Start review"
        },
        reply_to: reply.then_some("$question"),
        observed_at: chrono::Utc::now(),
    }
}

pub(super) async fn setup(
    pool: &PgPool,
    key: &Arc<Encryption>,
    agent_id: i32,
    user: i32,
    base: &str,
    platform: &'static str,
    api: &str,
) -> Result<Scope, Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(json!(["internal", platform]).to_string())
        .execute(&mut *tx)
        .await?;
    let (connection_id,service_id):(i32,i32)=sqlx::query_as(
        "WITH s AS (INSERT INTO services(code,label,description,connection_schema,messenger_config)
           VALUES($1,'Synthetic review','',$2,$3) RETURNING id)
         INSERT INTO connections(service_id,agent_id,active) SELECT id,$4,true FROM s RETURNING id,service_id"
    ).bind(format!("review-{}",Uuid::new_v4().simple()))
     .bind(json!({"params":{"user_id":{"type":"string"},"token":{"type":"password"}}}))
     .bind(if platform == "telegram" { json!({"service":"telegram","param_map":{"token":"token"}}) } else { json!({"service":"matrix","settings":{"homeserver":base},"param_map":{"user_id":"user_id","token":"token"}}) })
     .bind(agent_id).fetch_one(&mut *tx).await?;
    let scope = Scope {
        connection_id,
        service_id,
        agent_id,
        protocol: platform,
    };
    sqlx::query(
        "INSERT INTO connection_params(connection_id,param_name,param_value) VALUES
        ($1,'token',$2),($1,'user_id','@bot:test')",
    )
    .bind(connection_id)
    .bind(key.encrypt(if platform == "telegram" {
        "123456:synthetic_old_token"
    } else {
        "matrix-synthetic-credential"
    }))
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO messenger_users(id,service_id,external_id,display_name,galaris_user_id,is_ai)
         VALUES(gen_random_uuid(),$1,$3,'Reviewer',$2,false)",
    )
    .bind(service_id)
    .bind(user)
    .bind(peer(platform))
    .execute(&mut *tx)
    .await?;
    if platform == "telegram" {
        external_ingress::bind_polling_identity(&mut tx, scope, "123456").await?;
    }
    if platform == "whatsapp" {
        sqlx::query("UPDATE params SET value=$1 WHERE name='MESSENGER_WHATSAPP_GRAPH_URL'")
            .bind(base)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE services SET messenger_config=$2,connection_schema=$3,global_params=$4 WHERE id=$1")
            .bind(service_id)
            .bind(json!({"service":"whatsapp","settings":{"app_secret":key.encrypt(WEBHOOK_SECRET)},"param_map":{"access_token":"token","phone_number_id":"user_id"}}))
            .bind(json!({"params":{"user_id":{"type":"string"},"token":{"type":"password"},"template_name":{"type":"string"}}}))
            .bind(json!({"allowed_phone_numbers":{"value":"123"},"template_name":{"value":"review_reminder"}})).execute(&mut *tx).await?;
        sqlx::query("UPDATE connection_params SET param_value='800' WHERE connection_id=$1 AND param_name='user_id'")
            .bind(connection_id).execute(&mut *tx).await?;
        tx.commit().await?;
        return webhook(api,scope,json!({"object":"whatsapp_business_account","entry":[{"changes":[{"field":"messages","value":{
            "metadata":{"phone_number_id":"800"},
            "messages":[{"id":"wa.source","from":"123","type":"text","text":{"body":"Start review"}}]
        }}]}]}).to_string()).await.map(|_| scope);
    }
    if platform == "one_bot" {
        sqlx::query("UPDATE services SET messenger_config=$2 WHERE id=$1")
            .bind(service_id).bind(json!({"service":"one_bot","settings":{"platform":"review"},"param_map":{"user_id":"user_id","token":"token"}}))
            .execute(&mut *tx).await?;
        sqlx::query("UPDATE connection_params SET param_value=CASE WHEN param_name='user_id' THEN 'helper' ELSE $2 END WHERE connection_id=$1")
            .bind(connection_id).bind(key.encrypt("synthetic-review-adapter")).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(scope);
    }
    if platform == "nextcloud_talk" {
        sqlx::query("UPDATE services SET messenger_config=$2 WHERE id=$1")
            .bind(service_id).bind(json!({"service":"nextcloud_talk","settings":{"base_url":base},"param_map":{"login":"user_id","password":"token"}})).execute(&mut *tx).await?;
        sqlx::query("UPDATE connection_params SET param_value='helper' WHERE connection_id=$1 AND param_name='user_id'")
            .bind(connection_id).execute(&mut *tx).await?;
        let room: Uuid = sqlx::query_scalar(
            "INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
            VALUES(gen_random_uuid(),$1,'review','Review','direct','text') RETURNING id",
        )
        .bind(connection_id)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO messenger_room_users(room_id,user_id,role) SELECT $1,id,'member' FROM messenger_users
            WHERE service_id=$2 AND external_id='reviewer'").bind(room).bind(service_id).execute(&mut *tx).await?;
        tx.commit().await?;
        history(pool, key, scope, room).await;
        return Ok(scope);
    }
    let source = record(&mut tx, scope, false).await?;
    if platform == "matrix" {
        matrix::acknowledge(
            &mut tx,
            scope,
            &crate::bridge::matrix::account_binding(base, "@bot:test"),
            None,
            "cursor",
            true,
        )
        .await?;
    }
    assert!(matches!(
        admit_observed_text(&mut tx, scope, source).await?,
        Admission::Frozen { .. }
    ));
    tx.commit().await?;
    Ok(scope)
}

async fn webhook(base: &str, scope: Scope, body: String) -> Result<(), Error> {
    use hmac::{Hmac, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(WEBHOOK_SECRET.as_bytes())?;
    mac.update(body.as_bytes());
    let signature = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
    let client = Client::builder().no_proxy().build()?;
    for _ in 0..2 {
        let response = client
            .post(format!("{base}/whatsapp/webhook/{}", scope.service_id))
            .header("x-hub-signature-256", &signature)
            .body(body.clone())
            .send()
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
    }

    Ok(())
}

pub(super) async fn reply(
    pool: &PgPool,
    scope: Scope,
    room: &str,
    child: Uuid,
    base: &str,
) -> Result<(), Error> {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM messenger_interactions
            WHERE room_id=$1 AND prompt_message_id IS NOT NULL AND status='PENDING')",
        )
        .bind(room)
        .fetch_one(pool)
        .await
        .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await?;
    if matches!(scope.protocol, "nextcloud_talk" | "one_bot") {
        sqlx::query("UPDATE work SET data=jsonb_set(data,'{awaiting_reply,next_action_at}',to_jsonb(clock_timestamp()-interval '1 minute')) WHERE id=$1")
            .bind(child).execute(pool).await?;
        question::advance(pool).await?;
        return Ok(());
    }
    if scope.protocol == "whatsapp" {
        sqlx::query("UPDATE messenger_messages SET created_at=clock_timestamp()-interval '25 hours' WHERE connection_id=$1 AND remote_message_id='wa.source'")
            .bind(scope.connection_id).execute(pool).await?;
        sqlx::query("UPDATE public.work SET data=jsonb_set(data,'{awaiting_reply,next_action_at}',to_jsonb(clock_timestamp()-interval '1 minute')) WHERE id=$1")
            .bind(child).execute(pool).await?;
        question::advance(pool).await?;
        tokio::time::timeout(Duration::from_secs(10), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM messenger_messages WHERE connection_id=$1
                AND remote_message_id='wa.question.1' AND metadata ? 'native_goal_question')",
            )
            .bind(scope.connection_id)
            .fetch_one(pool)
            .await
            .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await?;
        let body=json!({"object":"whatsapp_business_account","entry":[{"changes":[{"field":"messages","value":{
            "metadata":{"phone_number_id":"800"},
            "statuses":[{"id":"wa.question.0","status":"read"},{"id":"wa.question.1","status":"delivered"}],
            "messages":[{"id":"wa.answer","from":"123","type":"text","text":{"body":"Option Amber"},"context":{"id":"wa.question.1"}}]
        }}]}]}).to_string();
        webhook(base, scope, body).await?;
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM messenger_messages m
            JOIN messenger_interactions i ON i.metadata->'whatsapp_answer'=to_jsonb(m.id)
            WHERE m.connection_id=$1 AND m.remote_message_id='wa.answer'
              AND NOT EXISTS(SELECT FROM conversation_round_messages WHERE message_id=m.id))"
            )
            .bind(scope.connection_id)
            .fetch_one(pool)
            .await?
        );
        return Ok(());
    }
    if scope.protocol == "telegram" {
        sqlx::query("UPDATE public.work SET data=jsonb_set(data,'{awaiting_reply,next_action_at}',to_jsonb(clock_timestamp()-interval '1 minute')) WHERE id=$1")
            .bind(child).execute(pool).await?;
        question::advance(pool).await?;
        tokio::time::timeout(Duration::from_secs(10), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM messenger_messages WHERE messenger_room_id::text=$1
                 AND direction='outbound' AND remote_message_id='20:3' AND metadata ? 'native_goal_question')"
            ).bind(room).fetch_one(pool).await.unwrap() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await?;
    }
    if scope.protocol == "telegram" {
        let mut foreign = pool.begin().await?;
        let event = ObservedText {
            room_id: "21",
            sender_id: "21",
            recipient_id: "123456",
            remote_id: "21:4",
            reply_to: Some("20:3"),
            text: "Other review",
            ..observation(true)
        };
        let other = external_ingress::record(&mut foreign, scope, Some(2), 4, Some(event))
            .await?
            .message
            .unwrap();
        assert_ne!(
            admit_observed_text(&mut foreign, scope, other).await?,
            Admission::GoalReply
        );
        foreign.rollback().await?;

        let mut revoked = pool.begin().await?;
        let message = record(&mut revoked, scope, true).await?;
        sqlx::query("UPDATE connections SET active=false WHERE id=$1")
            .bind(scope.connection_id)
            .execute(&mut *revoked)
            .await?;
        assert!(matches!(
            admit_observed_text(&mut revoked, scope, message).await,
            Err(external_ingress::IngressError::Revoked)
        ));
        revoked.rollback().await?;
    }
    let mut tx = pool.begin().await?;
    if scope.protocol == "matrix" {
        // The original prompt is still answerable during a reminder outage.
        let queued = sqlx::query("UPDATE messenger_interactions SET metadata=metadata||jsonb_build_object(
            'matrix_delivery',gen_random_uuid(),'matrix_retry_at',clock_timestamp()+interval '2 minutes')
            WHERE room_id=$1 AND status='PENDING' AND prompt_message_id IS NOT NULL")
            .bind(room).execute(&mut *tx).await?;
        assert_eq!(queued.rows_affected(), 1);
    }
    let message = record(&mut tx, scope, true).await?;
    for _ in 0..2 {
        assert_eq!(
            admit_observed_text(&mut tx, scope, message).await?,
            Admission::GoalReply
        );
    }
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM conversation_round_messages WHERE message_id=$1)"
        )
        .bind(message)
        .fetch_one(&mut *tx)
        .await?
    );
    tx.commit().await?;
    Ok(())
}

pub(super) async fn adapter(
    pool: &PgPool,
    key: &Arc<Encryption>,
    scope: Scope,
    base: &str,
) -> Result<tokio::task::JoinHandle<()>, Error> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{
        connect_async,
        tungstenite::{Message, client::IntoClientRequest},
    };
    let url = format!(
        "{}/ws/onebot/review/helper",
        base.trim_end_matches("/api").replacen("http:", "ws:", 1)
    );
    let connect = |token: &str| {
        let mut req = url.clone().into_client_request().unwrap();
        req.headers_mut()
            .insert("authorization", format!("Bearer {token}").parse().unwrap());
        req.headers_mut()
            .insert("x-self-id", "helper".parse().unwrap());
        req.headers_mut()
            .insert("x-client-role", "Universal".parse().unwrap());
        connect_async(req)
    };
    assert!(
        matches!(connect("invalid").await,Err(tokio_tungstenite::tungstenite::Error::Http(r)) if r.status()==StatusCode::FORBIDDEN)
    );
    let (mut socket, _) = connect("synthetic-review-adapter").await?;
    let event = |id: &str, content: Value| {
        json!({"post_type":"message","message_type":"private","sub_type":"friend",
         "self_id":"helper","user_id":"reviewer","sender":{"user_id":"reviewer","nickname":"Reviewer"},
         "message_id":id,"time":chrono::Utc::now().timestamp(),"message":content})
    };
    for _ in 0..2 {
        socket
            .send(Message::Text(
                event("first", json!("Start review")).to_string().into(),
            ))
            .await?;
    }
    let adapter = tokio::spawn(async move {
        let mut ordinary = false;
        let mut prompts = 0;
        while let Some(Ok(Message::Text(frame))) = socket.next().await {
            let request: Value = serde_json::from_str(&frame).unwrap();
            let data = match request["action"].as_str().unwrap() {
                "get_login_info" => json!({"user_id":"helper"}),
                "get_friend_list" => json!([{"user_id":"reviewer","nickname":"Reviewer"}]),
                "get_group_list" => json!([]),
                "send_private_msg"
                    if request["params"]["message"][1]["data"]["text"] == "Ready to review" =>
                {
                    assert!(!ordinary);
                    ordinary = true;
                    assert_eq!(request["params"]["user_id"], "reviewer");
                    assert_eq!(request["params"]["message"][0]["data"]["id"], "first");
                    json!({"message_id":"ordinary"})
                }
                "send_private_msg" => {
                    prompts += 1;
                    assert!(prompts <= 2);
                    assert_eq!(request["params"]["user_id"], "reviewer");
                    assert_eq!(request["params"]["message"][0]["data"]["id"], "first");
                    assert!(
                        request["params"]["message"][1]["data"]["text"]
                            .as_str()
                            .unwrap()
                            .contains("Which option?")
                    );
                    if prompts == 2 {
                        let answer = event(
                            "answer",
                            json!([{"type":"reply","data":{"id":"question-2"}},{"type":"text","data":{"text":"Option Amber"}}]),
                        );
                        let mut wrong = answer.clone();
                        wrong["self_id"] = json!("other");
                        wrong["message"][1]["data"]["text"] = json!("Wrong recipient");
                        for item in [wrong, answer.clone(), answer] {
                            socket
                                .send(Message::Text(item.to_string().into()))
                                .await
                                .unwrap();
                        }
                    }
                    json!({"message_id":format!("question-{prompts}")})
                }
                _ => panic!("Unexpected OneBot action"),
            };
            for echo in [json!("unrelated"), request["echo"].clone()] {
                let response = json!({"echo":echo,"status":"ok","retcode":0,"data":data});
                socket
                    .send(Message::Text(response.to_string().into()))
                    .await
                    .unwrap();
            }
        }
    });
    tokio::time::timeout(Duration::from_secs(5),async{
        while !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM messenger_messages WHERE connection_id=$1 AND remote_message_id='first')")
            .bind(scope.connection_id).fetch_one(pool).await.unwrap(){
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }).await?;
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(key.clone()),
        secure_cookies: false,
        shutdown: Default::default(),
    };
    let (_, _, users) = crate::bridge::one_bot::directory(&state, scope, Some("review"))
        .await
        .unwrap();
    assert_eq!(users, vec![("reviewer".into(), "Reviewer".into())]);
    Ok(adapter)
}

async fn history(pool: &PgPool, key: &Arc<Encryption>, scope: Scope, room: Uuid) {
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(key.clone()),
        secure_cookies: false,
        shutdown: Default::default(),
    };
    crate::app::messenger::native_history::talk::synchronize(
        &state,
        room,
        scope.connection_id,
        50,
        None,
    )
    .await
    .unwrap();
}

pub(super) async fn reopen(
    pool: &PgPool,
    key: &Arc<Encryption>,
    scope: Scope,
    room: &str,
) -> Result<(), Error> {
    history(pool, key, scope, room.parse()?).await;
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT remote_message_id,user_id,status FROM messenger_messages
        WHERE connection_id=$1 ORDER BY remote_message_id",
    )
    .bind(scope.connection_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        rows,
        vec![
            ("10".into(), "reviewer".into(), "received".into()),
            ("11".into(), "reviewer".into(), "sent".into()),
            ("12".into(), "reviewer".into(), "sent".into()),
            ("15".into(), "reviewer".into(), "admitted".into())
        ]
    );
    Ok(())
}

pub(super) async fn late_reply(pool: &PgPool, scope: Scope) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    let event = ObservedText {
        room_id: "20",
        sender_id: "20",
        recipient_id: "123456",
        remote_id: "20:5",
        reply_to: Some("20:2"),
        text: "Option Blue",
        ..observation(true)
    };
    let message = external_ingress::record(&mut tx, scope, Some(4), 6, Some(event))
        .await?
        .message
        .unwrap();
    assert_eq!(
        admit_observed_text(&mut tx, scope, message).await?,
        Admission::GoalReply
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM messenger_messages m
         JOIN messenger_interactions i ON m.metadata->'native_goal_reply'=to_jsonb(i.id)
         WHERE m.id=$1 AND i.status<>'PENDING' AND i.resolution->'message_id'<>to_jsonb(m.id)
           AND NOT EXISTS(SELECT FROM conversation_round_messages WHERE message_id=m.id))"
        )
        .bind(message)
        .fetch_one(&mut *tx)
        .await?
    );
    tx.commit().await?;
    Ok(())
}
