use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::*;

const ROLES: &[&str] = &[
    "token",
    "allowed_user_ids",
    "allowed_chat_ids",
    "require_group_mention",
];

struct Account {
    connection: i32,
    service: i32,
    agent: i32,
}

impl Account {
    async fn read(&self, db: &mut Transaction<'_, Postgres>) -> Option<MessengerValues> {
        messenger_values_in(
            db,
            self.connection,
            self.service,
            self.agent,
            "telegram",
            ROLES,
        )
        .await
        .unwrap()
    }
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_messenger_account_fences_token_mapping_and_policy_before_ack() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test",
    );
    let mut db = pool.begin().await.unwrap();
    let marker = Uuid::new_v4().simple();
    let service_code = format!("messenger-fixture-{marker}");
    let key =
        Encryption::from_master_key(Some("synthetic Messenger account credential key"), false)
            .unwrap();
    let first_token = "700001:synthetic_initial";
    let rotated_token = "700001:synthetic_rotated";
    let initial_map = json!({"token":"bot_credential","allowed_user_ids":"senders"});
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services (code,label,description,connection_schema,messenger_config,global_params)
         VALUES ($1,'Synthetic Telegram account','',$2,$3,$4) RETURNING id",
    )
    .bind(&service_code)
    .bind(json!({"params":{
        "bot_credential":{"type":"password"},"replacement":{"type":"password"},
        "senders":{"type":"string"},"allowed_chat_ids":{"type":"string"},
        "require_group_mention":{"type":"boolean"},"unrequested":{"type":"password"},
    }}))
    .bind(json!({"service":"Messenger.Telegram","param_map":initial_map}))
    .bind(json!({
        "bot_credential":{"value":key.encrypt(first_token),"forced":true},
        "replacement":{"value":key.encrypt(rotated_token),"forced":true},
        "unrequested":{"value":77,"forced":true},
    }))
    .fetch_one(&mut *db)
    .await
    .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "WITH owner AS (
            INSERT INTO public.users (email,hashed_password,is_active)
            VALUES ($1,'synthetic',true) RETURNING id
         ), title AS (
            INSERT INTO public.titles (label,gender)
            VALUES ('Synthetic Messenger fixture','N') RETURNING id
         )
         INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
         SELECT $2,owner.id,title.id,'Synthetic','Messenger' FROM owner CROSS JOIN title RETURNING id",
    ).bind(format!("messenger-fixture-{marker}@example.invalid"))
    .bind(format!("messenger-fixture-{marker}"))
    .fetch_one(&mut *db)
    .await
    .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,active) VALUES ($1,$2,true) RETURNING id",
    ).bind(service).bind(agent).fetch_one(&mut *db).await.unwrap();
    sqlx::query(
        "INSERT INTO public.connection_params (connection_id,param_name,param_value) VALUES
         ($1,'bot_credential',$2),($1,'senders','71 72'),($1,'allowed_chat_ids','-81'),
         ($1,'require_group_mention','true')",
    )
    .bind(connection)
    .bind(key.encrypt("700001:synthetic_shadow"))
    .execute(&mut *db)
    .await
    .unwrap();
    let account = Account {
        connection,
        service,
        agent,
    };
    let bound = account.read(&mut db).await.unwrap();
    assert_eq!(bound.service_code, service_code);
    assert_eq!(
        bound.value("token", Some(&key)).unwrap().as_deref(),
        Some(first_token)
    );
    assert_eq!(
        bound
            .value("allowed_user_ids", Some(&key))
            .unwrap()
            .as_deref(),
        Some("71 72")
    );
    assert_eq!(
        bound
            .value("allowed_chat_ids", Some(&key))
            .unwrap()
            .as_deref(),
        Some("-81")
    );
    assert_eq!(bound.value("unrequested", Some(&key)).unwrap(), None);
    let original = bound.fingerprint(&key).unwrap();
    // Each dimension appears in the set. Mixing them across different
    // bindings must never yield a credential for an unselected account.
    let mismatched = [(connection, service, -1), (-1, service, agent)];
    let values = messenger_values_many_in(&mut db, &mismatched, "telegram", ROLES)
        .await
        .unwrap();
    assert!(values.is_empty());
    let mixed = [mismatched[0], (connection, service, agent), mismatched[1]];
    let values = messenger_values_many_in(&mut db, &mixed, "telegram", ROLES)
        .await
        .unwrap();
    assert_eq!(values.len(), 1);
    assert_eq!(values[&connection].fingerprint(&key).unwrap(), original);
    for (selected_service, selected_agent, protocol) in [
        (0, agent, "telegram"),
        (service, 0, "telegram"),
        (service, agent, "whatsapp"),
    ] {
        assert!(
            messenger_values_in(
                &mut db,
                connection,
                selected_service,
                selected_agent,
                protocol,
                ROLES
            )
            .await
            .unwrap()
            .is_none()
        );
    }

    sqlx::query("UPDATE public.connection_params SET param_value=$2 WHERE connection_id=$1 AND param_name='bot_credential'")
        .bind(connection).bind(key.encrypt("700001:synthetic_unused_rotation"))
        .execute(&mut *db).await.unwrap();
    assert_eq!(
        account
            .read(&mut db)
            .await
            .unwrap()
            .fingerprint(&key)
            .unwrap(),
        original
    );

    sqlx::query("UPDATE public.services SET global_params=jsonb_set(global_params,'{bot_credential,value}',to_jsonb($2::text)) WHERE id=$1")
        .bind(service).bind(key.encrypt(rotated_token)).execute(&mut *db).await.unwrap();
    let rotated = account.read(&mut db).await.unwrap();
    assert_eq!(
        rotated.value("token", Some(&key)).unwrap().as_deref(),
        Some(rotated_token)
    );
    let rotated_fingerprint = rotated.fingerprint(&key).unwrap();
    assert_ne!(rotated_fingerprint, original);

    sqlx::query("UPDATE public.services SET messenger_config=jsonb_set(messenger_config,'{param_map,token}','\"replacement\"') WHERE id=$1")
        .bind(service).execute(&mut *db).await.unwrap();
    let remapped = account.read(&mut db).await.unwrap();
    assert_eq!(
        remapped.value("token", Some(&key)).unwrap().as_deref(),
        Some(rotated_token)
    );
    let remapped_fingerprint = remapped.fingerprint(&key).unwrap();
    assert_ne!(remapped_fingerprint, rotated_fingerprint);

    sqlx::query("UPDATE public.connection_params SET param_value='73' WHERE connection_id=$1 AND param_name='senders'")
        .bind(connection).execute(&mut *db).await.unwrap();
    assert_ne!(
        account
            .read(&mut db)
            .await
            .unwrap()
            .fingerprint(&key)
            .unwrap(),
        remapped_fingerprint
    );

    sqlx::query("UPDATE public.services SET messenger_config=messenger_config #- '{param_map,token}' WHERE id=$1")
        .bind(service).execute(&mut *db).await.unwrap();
    assert!(account.read(&mut db).await.is_none());
    sqlx::query("UPDATE public.services SET messenger_config=jsonb_set(messenger_config,'{param_map}',$2) WHERE id=$1")
        .bind(service).bind(initial_map).execute(&mut *db).await.unwrap();
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&mut *db)
        .await
        .unwrap();
    assert!(account.read(&mut db).await.is_none());
    db.rollback().await.unwrap();
}
