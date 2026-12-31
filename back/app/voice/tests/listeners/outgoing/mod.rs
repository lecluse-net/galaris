use super::*;
use serde_json::json;
use sqlx::PgPool;
mod matrix;

pub(crate) async fn seed(
    pool: &PgPool,
    agent: i32,
    key: &Encryption,
) -> (String, i32, i32, Option<String>) {
    let code = format!("talk-{}", Uuid::new_v4().simple());
    let (connection,service):(i32,i32)=sqlx::query_as(
        "WITH service AS (
            INSERT INTO services(code,label,description,connection_schema,messenger_config,global_params)
             VALUES ($1,'Synthetic Talk','',$2,$3,$4) RETURNING id)
             INSERT INTO connections(service_id,agent_id,active) SELECT id,$5,true FROM service RETURNING id,service_id")
            .bind(&code)
            .bind(json!({"params":{"account":{"type":"string"},"credential":{"type":"password"}}}))
            .bind(json!({"service":crate::modules::ROOM_PROTOCOL.expect("polling fixture"),"settings":{"base_url":"https://example.invalid"},"param_map":{"login":"account","password":"credential"}}))
            .bind(json!({"account":{"value":"local","forced":true},"credential":{"value":key.encrypt("synthetic-test"),"forced":true}}))
            .bind(agent).fetch_one(pool).await.unwrap();
    let previous = crate::core::params::stored_value(pool, "MESSENGER_ENABLED_CHANNELS")
        .await
        .unwrap();
    sqlx::query("UPDATE params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(serde_json::json!(["internal",crate::modules::ROOM_PROTOCOL]).to_string())
        .execute(pool)
        .await
        .unwrap();
    let source = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
      VALUES($1,$2,'test','Synthetic direct','direct','text')",
    )
    .bind(source)
    .bind(connection)
    .execute(pool)
    .await
    .unwrap();
    for (name, owner) in [("local", Some(agent)), ("remote", None)] {
        let member = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO messenger_users(id,service_id,external_id,display_name,agent_id,is_ai)
           VALUES($1,$2,$3,$3,$4,$4::integer IS NOT NULL)",
        )
        .bind(member)
        .bind(service)
        .bind(name)
        .bind(owner)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO messenger_room_users(room_id,user_id,role) VALUES($1,$2,'member')",
        )
        .bind(source)
        .bind(member)
        .execute(pool)
        .await
        .unwrap();
    }
    (code, connection, service, previous)
}
#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_voice_outbound_claim_is_single_use_and_rechecks_account() {
    crate::core::tls::install_default();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let (state, _, chat) = crate::app::voice::browser::tests::fixture(&pool).await;
    let key = state.encryption.as_deref().unwrap();
    let (agent,user):(i32,i32)=sqlx::query_as("SELECT a.id,a.user_id FROM agents a JOIN connections c ON c.agent_id=a.id JOIN messenger_rooms r ON r.connection_id=c.id WHERE r.id=$1")
        .bind(chat).fetch_one(&pool).await.unwrap();
    let (code, connection, service, previous) = seed(&pool, agent, key).await;
    let args = || Request {
        room_id: "test".into(),
        service_code: Some(code.clone()),
        account_email: Some("local".into()),
    };
    let mut tx = pool.begin().await.unwrap();
    assert!(available(&mut tx, agent, None).await.unwrap());
    let id = Uuid::new_v4();
    assert!(
        reserve(&mut tx, agent, user, Some(-1), id, args(), key, false)
            .await
            .is_err()
    );
    let first = reserve(
        &mut tx,
        agent,
        user,
        Some(connection),
        id,
        args(),
        key,
        false,
    )
    .await
    .unwrap();
    assert!(first.contains(&format!("voice-{id}")));
    let second = reserve(
        &mut tx,
        agent,
        user,
        None,
        Uuid::new_v4(),
        args(),
        key,
        false,
    )
    .await
    .unwrap();
    assert!(second.contains("already active") && second.contains(&id.to_string()));
    tx.commit().await.unwrap();
    // A delayed worker must still recheck the account and dial exactly once.
    sqlx::query("UPDATE voice_sessions SET started_at=started_at - interval '1 day' WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    let (a, b) = tokio::join!(claim(&state, id), claim(&state, id));
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_ne!(a.is_some(), b.is_some());
    let (dial, call) = a.or(b).unwrap();
    let account = Account::load(&state, dial.target.scope).await.unwrap();
    assert!(dial.current(&state, &account).await);
    // Neither the old transport after a rotation nor a different transport
    // after the original credentials are restored may continue this call.
    let set_password = async |password: &str| {
        sqlx::query(
            "UPDATE services SET global_params=jsonb_set(global_params,
             '{credential,value}',to_jsonb($2::text)) WHERE id=$1",
        )
        .bind(service)
        .bind(key.encrypt(password))
        .execute(&pool)
        .await
        .unwrap();
    };
    set_password("rotated").await;
    let other = Account::load(&state, dial.target.scope).await.unwrap();
    assert!(!dial.current(&state, &account).await);
    set_password("synthetic-test").await;
    assert!(!dial.current(&state, &other).await);
    assert!(dial.current(&state, &account).await);
    call.finish(false).await;
    assert!(claim(&state, id).await.unwrap().is_none());
    let mut tx = pool.begin().await.unwrap();
    use crate::app::voice::ownership::{StopTarget, list_calls, stop_calls};
    let pending = Uuid::new_v4();
    reserve(&mut tx, agent, user, None, pending, args(), key, false)
        .await
        .unwrap();
    assert_eq!(
        list_calls(&mut tx, agent, user, false).await.unwrap(),
        format!("- call_id=voice-{pending} room_id=test transport={}", crate::modules::ROOM_PROTOCOL.unwrap())
    );
    let stop = StopTarget::Work {
        connection: Some(connection),
        call: String::new(),
        room: "test".into(),
    };
    assert_eq!(
        stop_calls(&mut tx, agent, user, stop, false).await.unwrap(),
        "1 voice call(s) stopped."
    );
    tx.commit().await.unwrap();
    assert!(claim(&state, pending).await.unwrap().is_none());
    let mut tx = pool.begin().await.unwrap();
    let changed = Uuid::new_v4();
    reserve(&mut tx, agent, user, None, changed, args(), key, false)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    sqlx::query("UPDATE services SET global_params=jsonb_set(global_params,'{account,value}',to_jsonb('changed'::text)) WHERE id=$1")
        .bind(service).execute(&pool).await.unwrap();
    assert!(claim(&state, changed).await.unwrap().is_none());
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM voice_sessions WHERE id=$1")
            .bind(changed)
            .fetch_one(&pool)
            .await
            .unwrap(),
        "ERROR"
    );
    sqlx::query("UPDATE params SET value=$1 WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .bind(previous)
        .execute(&pool)
        .await
        .unwrap();
}
