use super::*;
use crate::app::{
    conversation::routing::decide,
    dispatch::{DispatchReason, DispatchSelection, Route},
};

#[tokio::test]
#[ignore = "requires the disposable PostgreSQL integration database after DbAdmin"]
async fn postgres_chat_journal_dispatch() {
    let pool = PgPoolOptions::new()
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let room = Uuid::new_v4();
    let (user, _) = new_user(&pool, &format!("gate-{}", room.simple())).await;
    let (agent, connection, service, _) =
        create_room(&pool, room, user, "http://127.0.0.1:1").await;
    let (peer, account, _) = seed_chat_agent(
        &pool,
        &Uuid::new_v4().simple().to_string(),
        user,
        "http://127.0.0.1:1",
    )
    .await;
    let mut db = pool.begin().await.unwrap();
    let sender = Uuid::new_v4();
    sqlx::query("INSERT INTO messenger_users(id,service_id,agent_id,external_id,display_name,is_ai) VALUES($1,$2,$3,$4,'Peer',true)").bind(sender).bind(service).bind(peer).bind(format!("agent:{peer}")).execute(&mut *db).await.unwrap();
    sqlx::query("INSERT INTO messenger_room_users(room_id,user_id,role) VALUES($1,$2,'member')")
        .bind(room)
        .bind(sender)
        .execute(&mut *db)
        .await
        .unwrap();
    let mut ids = Vec::new();
    // A series from one sender is not a reply loop.
    for seconds in [0, 1, 2, 3, 603].into_iter().chain(1204..=1224) {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO messenger_messages(id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id,sender_messenger_user_id,status,metadata,created_at,text)
        VALUES($1,$2,$3,'internal',$4,'inbound',$5,$6,'admitted',$7,now()+make_interval(secs=>$8),'@plan')")
        .bind(id).bind(connection).bind(service).bind(id.to_string()).bind(room).bind(sender)
        .bind(serde_json::json!({"recipient_id":format!("agent:{agent}"),"sender_is_ai":false})).bind(f64::from(seconds)).execute(&mut *db).await.unwrap();
        ids.push(id);
    }
    sqlx::query("INSERT INTO params(name,value) VALUES('messenger.ai-contribution-gate','on') ON CONFLICT(name) DO UPDATE SET value='on'").execute(&mut *db).await.unwrap();
    assert!(
        decide(&mut db, room, agent, ids[0], Some(user), "fr")
            .await
            .is_err()
    );
    for id in [ids[0], ids[4], ids[5], ids[25]] {
        let DispatchSelection::Infer(choices) =
            decide(&mut db, room, agent, id, None, "fr").await.unwrap()
        else {
            panic!("expected a vote")
        };
        let decision = choices
            .resolve_model_output(serde_json::json!({"route":"PLAN","effort":"high"}))
            .unwrap_or_else(|_| choices.fallback());
        assert_eq!(decision.choice.route, Route::End);
    }
    sqlx::query("UPDATE params SET value='off' WHERE name='messenger.ai-contribution-gate'")
        .execute(&mut *db)
        .await
        .unwrap();
    for id in [ids[4], ids[5], ids[25]] {
        let DispatchSelection::Deterministic {
            reason, decision, ..
        } = decide(&mut db, room, agent, id, None, "fr").await.unwrap()
        else {
            panic!("unexpected vote")
        };
        assert_eq!(reason, DispatchReason::GateDisabled);
        assert_eq!(decision.choice.route, Route::Exec);
    }
    sqlx::query("UPDATE messenger_messages SET direction='outbound',status='sent',
        sender_messenger_user_id=(SELECT id FROM messenger_users WHERE service_id=$1 AND agent_id=$2)
        WHERE id=ANY($3)")
        .bind(service).bind(agent).bind([ids[1], ids[3]].as_slice())
        .execute(&mut *db).await.unwrap();
    assert!(matches!(
        decide(&mut db, room, agent, ids[4], None, "fr").await.unwrap(),
        DispatchSelection::Deterministic { reason: DispatchReason::ExchangeDepthCap, .. }
    ));
    sqlx::query("UPDATE params SET value='on' WHERE name='messenger.ai-contribution-gate'")
        .execute(&mut *db)
        .await
        .unwrap();
    sqlx::query("UPDATE llm_profiles SET text_low_llm_id=NULL WHERE id=(SELECT profile_id FROM agents WHERE id=$1)").bind(agent).execute(&mut *db).await.unwrap();
    assert!(matches!(
        decide(&mut db, room, agent, ids[5], None, "fr")
            .await
            .unwrap(),
        DispatchSelection::Deterministic {
            reason: DispatchReason::NoDispatcherModel,
            ..
        }
    ));
    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
        .bind(account)
        .execute(&mut *db)
        .await
        .unwrap();
    assert!(
        decide(&mut db, room, agent, ids[5], None, "fr")
            .await
            .is_err()
    );
    db.rollback().await.unwrap();
}
