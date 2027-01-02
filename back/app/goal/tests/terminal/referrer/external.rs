use super::*;
use crate::app::{
    messenger::adapters::one_bot,
    messenger::response::{Admission, request_external},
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
    // Two Talk accounts can use the same local DAV identifier.
    if path.starts_with("/remote.php/dav/files/") {
        let user = if path.contains("/helper/") {
            "helper"
        } else {
            "replacement"
        };
        if path.ends_with("/Talk/") {
            assert_eq!(request.method().as_str(), "PROPFIND");
            return (StatusCode::MULTI_STATUS,format!(r#"<d:multistatus xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns">
                <d:response><d:href>/remote.php/dav/files/{user}/Talk/Agenda.txt</d:href>
                <d:propstat><d:prop><oc:fileid>51</oc:fileid></d:prop></d:propstat></d:response></d:multistatus>"#)).into_response();
        }
        assert!(path.ends_with("/Talk/Agenda.txt"));
        return if user == "helper" {
            "First agenda"
        } else {
            "Other agenda"
        }
        .into_response();
    }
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
                {"type":2,"token":"group","lastMessage":{"id":if last == 15 {80} else {81}}}
            ]));
        }
        if path.ends_with("/room/group") {
            return ocs(json!({"token":"group","type":2,"actorId":"helper"}));
        }
        if path.ends_with("/room/group/participants") {
            return ocs(json!([{"actorType":"users","actorId":"helper"},
                {"actorType":"users","actorId":"reviewer"},{"actorType":"users","actorId":"newcomer"}]));
        }
        if path.ends_with("/chat/group") {
            assert_eq!(request.method(), axum::http::Method::GET);
            assert!(
                request
                    .uri()
                    .query()
                    .unwrap()
                    .contains("lastKnownMessageId=80")
            );
            let mut rows: Vec<_> = (1..=80)
                .map(|id| {
                    json!({"id":id, "actorType":"users",
                "actorId":"old","message":"History"})
                })
                .collect();
            rows.extend((1..=21).map(|_| json!({"id":80, "actorId":"old","message":"Old"})));
            rows.push(json!({"id":81,"actorType":"users","actorId":"newcomer",
                "message":"## Question","timestamp":chrono::Utc::now().timestamp()}));
            return ocs(json!(rows));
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
    } else if Some(platform) == crate::modules::ROOM_PROTOCOL || platform == "one_bot" {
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
    record_input(tx, scope, reply, false).await
}

async fn record_input(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: Scope,
    reply: bool,
    implicit: bool,
) -> Result<Uuid, Error> {
    let mut event = observation(reply);
    if implicit {
        event.reply_to = None;
    }
    if Some(scope.protocol) == crate::modules::ROOM_PROTOCOL {
        event.room_id = "review";
        event.sender_id = peer(scope.protocol);
        event.recipient_id = "helper";
        event.remote_id = "15";
    }
    if scope.protocol == "telegram" {
        event.room_id = "20";
        event.sender_id = peer(scope.protocol);
        event.recipient_id = "123456";
        event.remote_id = if reply { "20:4" } else { "20:1" };
        event.reply_to = (reply && !implicit).then_some("20:3");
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
    if Some(platform) == crate::modules::ROOM_PROTOCOL {
        sqlx::query("UPDATE services SET messenger_config=$2 WHERE id=$1")
            .bind(service_id).bind(json!({"service":crate::modules::ROOM_PROTOCOL.expect("polling fixture"),"settings":{"base_url":base},"param_map":{"login":"user_id","password":"token"}})).execute(&mut *tx).await?;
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
            &bridge_fixtures::matrix_account_binding(base, "@bot:test"),
            None,
            "cursor",
            true,
        )
        .await?;
    }
    assert!(matches!(
        request_external(&mut tx, scope, source).await?,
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
    implicit:bool,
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
    if implicit && scope.protocol == "matrix" {
        unrelated_messages(pool, scope, room).await?;
    }
    if (!implicit && Some(scope.protocol) == crate::modules::ROOM_PROTOCOL) || scope.protocol == "one_bot" {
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
        let mut body=json!({"object":"whatsapp_business_account","entry":[{"changes":[{"field":"messages","value":{
            "metadata":{"phone_number_id":"800"},
            "statuses":[{"id":"wa.question.0","status":"read"},{"id":"wa.question.1","status":"delivered"}],
            "messages":[{"id":"wa.answer","from":"123","type":"text","text":{"body":"Option Amber"},"context":{"id":"wa.question.1"}}]
        }}]}]});
        if implicit {
            body["entry"][0]["changes"][0]["value"]["messages"][0].as_object_mut().unwrap().remove("context");
            webhook(base, scope, body.to_string()).await?;
            return Ok(());
        }
        webhook(base, scope, body.to_string()).await?;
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
            reply_to: (!implicit).then_some("20:3"),
            text: "Other review",
            ..observation(true)
        };
        let other = external_ingress::record(&mut foreign, scope, Some(2), 4, Some(event))
            .await?
            .message
            .unwrap();
        assert_ne!(
            request_external(&mut foreign, scope, other).await?,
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
            request_external(&mut revoked, scope, message).await,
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
    let message = record_input(&mut tx, scope, true, implicit).await?;
    for _ in 0..2 {
        assert_eq!(
            request_external(&mut tx, scope, message).await?,
            Admission::GoalReply
        );
    }
    if implicit && scope.protocol == "matrix" {
        use crate::app::messenger::referrer::authorize_implicit;
        use sqlx::Acquire;
        let user: i32 = sqlx::query_scalar(
            "SELECT requester_user_id FROM messenger_messages WHERE id=$1",
        )
        .bind(message)
        .fetch_one(&mut *tx)
        .await?;
        let room_id = Uuid::parse_str(room)?;
        let agent = scope.agent_id;
        authorize_implicit(&mut tx, agent, user, room_id, message).await.unwrap();
        for (person, target) in [(user + 1, room_id), (user, Uuid::new_v4())] {
            assert!(authorize_implicit(&mut tx, agent, person, target, message).await.is_err());
        }
        // Even a matching external user, room and reference cannot bind to a
        // prompt delivered by another protocol. Restore it for the real reply.
        let mut crossed = tx.begin().await?;
        let changed = sqlx::query(
            "UPDATE messenger_messages p SET platform='telegram'
             FROM messenger_interactions i WHERE i.prompt_message_id=p.id::text
             AND i.room_id=$1 AND i.status='PENDING' AND p.platform='matrix'",
        )
        .bind(room)
        .execute(&mut *crossed)
        .await?;
        assert_eq!(changed.rows_affected(), 1);
        assert!(authorize_implicit(&mut crossed, agent, user, room_id, message).await.is_err());
        crossed.rollback().await?;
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

async fn unrelated_messages(pool: &PgPool, scope: Scope, room: &str) -> Result<(), Error> {
    for (remote_id, text) in [
        ("$unrelated", "What time is it?"),
        ("$ambiguous", "Maybe, I am unsure."),
        ("$outage", "Message during provider outage"),
        ("$invalid", "Message with broken response"),
        ("$unknown", "Message with unknown choice"),
    ] {
        let mut tx = pool.begin().await?;
        let event = ObservedText { remote_id, text, reply_to: None, ..observation(true) };
        let id = push::record(&mut tx, scope, event, None).await?;
        for _ in 0..2 {
            assert_eq!(request_external(&mut tx, scope, id).await?, Admission::GoalReply);
        }
        tx.commit().await?;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let routed: bool = sqlx::query_scalar(
                    "SELECT metadata ? 'question_checked' AND NOT metadata ? 'question_matching'
                     FROM messenger_messages WHERE id=$1")
                    .bind(id).fetch_one(pool).await.unwrap();
                if routed { break; }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await?;
        let counts: (i64,i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM conversation_round_messages WHERE message_id=$1 AND role='input'),
                    (SELECT count(*) FROM messenger_interactions WHERE room_id=$2 AND status='PENDING'
                        AND NOT metadata ? 'matrix_answer')")
            .bind(id).bind(room).fetch_one(pool).await?;
        assert_eq!(counts, (1,1), "{remote_id}");
        let saved: String = sqlx::query_scalar(
            "SELECT text FROM messenger_messages WHERE id=$1 AND NOT metadata ? 'native_goal_reply'",
        )
        .bind(id)
        .fetch_one(pool)
        .await?;
        assert_eq!(saved, text);
    }
    Ok(())
}

pub(super) async fn adapter(
    pool: &PgPool,
    key: &Arc<Encryption>,
    scope: Scope,
    reviewer: i32,
    base: &str,
    implicit: bool,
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
    let second = setup(pool, key, scope.agent_id, reviewer, "", "one_bot", base).await?;
    assert!(
        matches!(connect("synthetic-review-adapter").await,Err(tokio_tungstenite::tungstenite::Error::Http(r)) if r.status()==StatusCode::FORBIDDEN)
    );
    sqlx::query(
        "UPDATE connection_params SET param_value=$2 WHERE connection_id=$1 AND param_name='token'",
    )
    .bind(second.connection_id)
    .bind(key.encrypt("synthetic-secondary-adapter"))
    .execute(pool)
    .await?;
    let (mut socket, _) = connect("synthetic-review-adapter").await?;
    let (mut other, _) = connect("synthetic-secondary-adapter").await?;
    let event = |id: &str, content: Value| {
        json!({"post_type":"message","message_type":"private","sub_type":"friend",
         "self_id":"helper","user_id":"reviewer","sender":{"user_id":"reviewer","nickname":"Reviewer"},
         "message_id":id,"time":chrono::Utc::now().timestamp(),"message":content})
    };
    let mut group = event(
        "group-input",
        json!([
            {"type":"at","data":{"qq":"helper"}},{"type":"text","data":{"text":"Group review"}}
        ]),
    );
    group["message_type"] = json!("group");
    group["sub_type"] = json!("normal");
    group["group_id"] = json!("reviewer");
    let mut media = group.clone();
    media["message_id"] = json!(-101);
    media["message"] = json!([
        {"type":"image","data":{"file":"diagram.png","mime_type":"image/png","size":12}},
        {"type":"record","data":{"file_id":"audio-1","name":"Note.ogg","file_size":"20","mime":"audio/ogg"}}
    ]);
    let mut invalid = group.clone();
    invalid["group_id"] = Value::Null;
    invalid["message_id"] = json!("invalid");
    for room in ["departed", "removed"] {
        let mut changed = group.clone();
        changed["message_id"] = json!(format!("input-{room}"));
        changed["group_id"] = json!(room);
        socket
            .send(Message::Text(changed.to_string().into()))
            .await?;
    }
    for item in [&invalid, &media, &media, &group, &group] {
        socket.send(Message::Text(item.to_string().into())).await?;
    }
    for _ in 0..2 {
        socket
            .send(Message::Text(
                event("first", json!("Start review")).to_string().into(),
            ))
            .await?;
    }
    let archive_pool = pool.clone();
    let adapter = tokio::spawn(async move {
        let mut group_sent = false;
        let mut ordinary = false;
        let mut prompts = 0;
        while let Some(Ok(Message::Text(frame))) = socket.next().await {
            let request: Value = serde_json::from_str(&frame).unwrap();
            let data = match request["action"].as_str().unwrap() {
                "get_login_info" => json!({"user_id":"helper"}),
                "get_file" => {
                    use base64::{Engine, engine::general_purpose::STANDARD};
                    let file = &request["params"]["file_id"];
                    if file == "diagram.png" {
                        json!({"file_id":file,"file_size":"12","base64":format!("base64://{}",STANDARD.encode(b"diagram data"))})
                    } else {
                        assert_eq!(file, "audio-1");
                        // The room loses this attachment while the adapter is reading it.
                        sqlx::query("DELETE FROM messenger_message_files l USING messenger_files f
                            WHERE l.file_id=f.id AND f.connection_id=$1 AND f.external_identifier='audio-1'")
                            .bind(scope.connection_id).execute(&archive_pool).await.unwrap();
                        json!({"file_id":file,"base64":STANDARD.encode([1u8;20])})
                    }
                }
                "get_friend_list" => json!([{"user_id":"reviewer","nickname":"Reviewer"}]),
                "get_group_list" => json!([]),
                "get_group_member_list" => match request["params"]["group_id"].as_str().unwrap() {
                    "reviewer" => json!([{"user_id":"reviewer"},{"user_id":"helper"}]),
                    "departed" => json!([{"user_id":"helper"}]),
                    "removed" => json!([{"user_id":"reviewer"}]),
                    _ => panic!("Unexpected group"),
                },
                "send_group_msg" => {
                    assert!(!group_sent);
                    group_sent = true;
                    assert_eq!(request["params"]["group_id"], "reviewer");
                    assert_eq!(request["params"]["message"][0]["data"]["id"], "group-input");
                    assert_eq!(
                        request["params"]["message"][1]["data"]["text"],
                        "Group ready"
                    );
                    json!({"message_id":"group-output"})
                }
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
                            if implicit {
                                json!([{"type":"text","data":{"text":"Option Amber"}}])
                            } else {
                                json!([{"type":"reply","data":{"id":"question-2"}},{"type":"text","data":{"text":"Option Amber"}}])
                            },
                        );
                        let mut wrong = answer.clone();
                        wrong["self_id"] = json!("other");
                        wrong["message"][if implicit { 0 } else { 1 }]["data"]["text"] = json!("Wrong recipient");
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
    // The same adapter identity has two independent, authenticated sockets.
    // The second account has a friend and two groups, including a duplicate.
    let directory = one_bot::directory_with_proof(&state, second, Some(""));
    let serve = async {
        for (action, data) in [
            ("get_login_info", json!({"user_id":"helper"})),
            (
                "get_friend_list",
                json!([{"user_id":"friend","nickname":"Former"}]),
            ),
            ("get_group_list", json!([{"group_id":10},{"group_id":"20"}])),
            (
                "get_group_member_list",
                json!([{"user_id":"friend","card":"Friend"}]),
            ),
            (
                "get_group_member_list",
                json!([{"user_id":"helper"},{"user_id":"other","card":"Other"}]),
            ),
        ] {
            let frame = other.next().await.unwrap().unwrap();
            let request: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            assert_eq!(request["action"], action);
            let response = json!({"echo":request["echo"],"status":"ok","retcode":0,"data":data});
            other
                .send(Message::Text(response.to_string().into()))
                .await
                .unwrap();
        }
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(directory, serve)
    })
    .await?;
    let (proof, (_, _, others)) = result.unwrap();
    assert_eq!(
        others,
        vec![
            ("friend".into(), "Friend".into()),
            ("other".into(), "Other".into())
        ]
    );
    // Close with a directory command pending. The last received message must
    // survive, and the old proof must not authorize later persistence.
    let directory = one_bot::directory(&state, second, None);
    let disconnect = async {
        let frame = other.next().await.unwrap().unwrap();
        let request: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        assert_eq!(request["action"], "get_login_info");
        other
            .send(Message::Text("invalid frame".into()))
            .await
            .unwrap();
        media["message_id"] = json!("last-before-close");
        other
            .send(Message::Text(media.to_string().into()))
            .await
            .unwrap();
        other.close(None).await.unwrap();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(directory, disconnect)
    })
    .await?;
    assert!(result.is_none());
    let mut tx = pool.begin().await?;
    assert!(!proof.current(&mut tx, key).await);
    let destinations: Vec<i32> = sqlx::query_scalar(
        "SELECT connection_id FROM messenger_messages WHERE remote_message_id='last-before-close'
        AND connection_id IN ($1,$2)",
    )
    .bind(scope.connection_id)
    .bind(second.connection_id)
    .fetch_all(&mut *tx)
    .await?;
    assert_eq!(destinations, vec![second.connection_id]);
    tx.commit().await?;
    let (_, _, users) = one_bot::directory(&state, scope, Some("review"))
        .await
        .unwrap();
    assert_eq!(users, vec![("reviewer".into(), "Reviewer".into())]);
    Ok(adapter)
}

pub(super) async fn read_files(
    pool: &PgPool,
    requester: i32,
    key: &Arc<Encryption>,
    scope: Scope,
) -> Result<(), Error> {
    use crate::app::messenger::{archived_accounts, download_archive};
    use tokio::io::AsyncReadExt;
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(key.clone()),
        secure_cookies: false,
        shutdown: Default::default(),
    };
    let uris: Vec<String> = sqlx::query_scalar(
        "SELECT payload#>>'{result,uri}' FROM file_observation_repairs
        WHERE connection_id=$1 ORDER BY payload#>>'{result,name}' COLLATE \"C\"",
    )
    .bind(scope.connection_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(uris.len(), 2);
    assert!(uris.iter().all(|uri| uri.contains("://group:reviewer/")));
    let audio = &uris[0];
    let image = &uris[1];
    let read = async |uri: &str, limit| {
        download_archive(&state, scope.agent_id, scope.connection_id, uri, limit).await
    };
    assert!(read(image, 11).await?.is_none());
    assert!(
        read(&image.replace("group:", "direct:"), 12)
            .await?
            .is_none()
    );
    let mut bytes = Vec::new();
    read(image, 12)
        .await?
        .expect("missing OneBot image")
        .read_to_end(&mut bytes)
        .await?;
    assert_eq!(bytes, b"diagram data");
    crate::app::messenger::mcp_port::exercise_archive_read(&state, scope.agent_id, image, audio).await?;
    crate::app::messenger::execution_port::work::execution::exercise_attachment(pool, key, scope.agent_id, requester, image)
        .await?;
    assert!(read(audio, 20).await?.is_none());
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM messenger_message_files l JOIN messenger_files f
        ON l.file_id=f.id WHERE f.connection_id=$1 AND f.external_identifier='audio-1')"
        )
        .bind(scope.connection_id)
        .fetch_one(pool)
        .await?
    );
    let mut db = pool.acquire().await?;
    assert!(
        archived_accounts(&mut db, scope.agent_id, Some(key), &[])
            .await?
            .contains(&scope.connection_id)
    );
    sqlx::query("UPDATE connection_params SET param_value='new-bot' WHERE connection_id=$1 AND param_name='user_id'")
        .bind(scope.connection_id).execute(&mut *db).await?;
    assert!(
        !archived_accounts(&mut db, scope.agent_id, Some(key), &[])
            .await?
            .contains(&scope.connection_id)
    );
    assert!(read(image, 12).await?.is_none());
    Ok(())
}

async fn history(pool: &PgPool, key: &Arc<Encryption>, scope: Scope, room: Uuid) {
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(key.clone()),
        secure_cookies: false,
        shutdown: Default::default(),
    };
    crate::app::messenger::native_history::provider::synchronize(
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
        request_external(&mut tx, scope, message).await?,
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
