use galaris_database::{Connection, Settings, query, query_scalar};

use super::{Rejection, for_start, lock_admitted, room, still_admitted};
use crate::standalone_room_read::Caller;

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL server with the synchronized test schema"]
async fn browser_call_owner_and_current_channel_cannot_be_substituted() {
    assert_eq!(std::env::var("APP_ENV").as_deref(), Ok("test"));
    assert_eq!(std::env::var("POSTGRES_HOST").as_deref(), Ok("db-test"));
    assert_eq!(std::env::var("POSTGRES_DB").as_deref(), Ok("test_db"));
    let mut db = Settings::from_environment()
        .unwrap()
        .connect_for_write("galaris-browser-call-admission-test")
        .await
        .unwrap();
    let mut tx = Connection::begin(&mut db).await.unwrap();
    let owner: i32 = query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
         VALUES ('voice-rust-owner@example.test','synthetic',true) RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let neighbor: i32 = query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
         VALUES ('voice-rust-neighbor@example.test','synthetic',true) RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let agent: i32 = query_scalar(
        "WITH title AS (INSERT INTO public.titles (label,gender) VALUES ('Voice fixture','X') RETURNING id)
         INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
         SELECT $1,id,'Synthetic','Voice','voice-rust-admission-probe' FROM title RETURNING id",
    ).bind(owner).fetch_one(&mut *tx).await.unwrap();
    let service: i32 = query_scalar("SELECT id FROM public.services WHERE code='chat'")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let connection: i32 = query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,active) VALUES ($1,$2,true) RETURNING id",
    ).bind(service).bind(agent).fetch_one(&mut *tx).await.unwrap();
    let canonical: String = query_scalar(
        "INSERT INTO public.messenger_rooms (id,connection_id,external_id,label,kind,conversation_type)
         VALUES (gen_random_uuid(),$1,'voice-external-original','Synthetic voice room','direct','text')
         RETURNING id::text",
    ).bind(connection).fetch_one(&mut *tx).await.unwrap();
    query(
        "WITH members AS (
            INSERT INTO public.messenger_users (id,service_id,galaris_user_id,agent_id,external_id,is_ai)
            VALUES (gen_random_uuid(),$1,$3::int,NULL,'user:' || $3::int::text,false),
                   (gen_random_uuid(),$1,$4::int,NULL,'user:' || $4::int::text,false),
                   (gen_random_uuid(),$1,NULL,$5::int,'agent:' || $5::int::text,true)
            RETURNING id,galaris_user_id
         ) INSERT INTO public.messenger_room_users (room_id,user_id,role)
         SELECT $2::text::uuid,id,CASE WHEN galaris_user_id=$3 THEN 'owner' ELSE 'member' END FROM members",
    ).bind(service).bind(&canonical).bind(owner).bind(neighbor).bind(agent)
        .execute(&mut *tx).await.unwrap();
    query(
        "INSERT INTO public.params (name,value) VALUES ('MESSENGER_ENABLED_CHANNELS','[\"internal\"]')
         ON CONFLICT (name) DO UPDATE SET value=excluded.value",
    ).execute(&mut *tx).await.unwrap();

    let voice_only = [String::from("CHAT_CALL")];
    let owner_caller = || Caller {
        user: owner,
        codes: &voice_only,
    };
    let binding = for_start(&mut tx, owner_caller(), &canonical)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(binding.owner(), owner);
    assert_eq!(binding.agent(), agent);
    assert_eq!(binding.connection(), connection);
    assert_eq!(binding.canonical_room(), canonical);
    assert_eq!(binding.external_room(), "voice-external-original");
    assert!(
        still_admitted(&mut tx, owner_caller(), &binding)
            .await
            .unwrap()
    );
    assert!(
        lock_admitted(&mut tx, owner_caller(), &binding)
            .await
            .unwrap()
    );
    assert!(
        !lock_admitted(
            &mut tx,
            Caller {
                user: neighbor,
                codes: &voice_only
            },
            &binding,
        )
        .await
        .unwrap()
    );
    assert_eq!(
        for_start(
            &mut tx,
            Caller {
                user: neighbor,
                codes: &voice_only
            },
            &canonical
        )
        .await
        .unwrap()
        .err(),
        Some(Rejection::RoomNotFound)
    );
    assert_eq!(
        for_start(
            &mut tx,
            Caller {
                user: owner,
                codes: &["CHAT_ACCESS".into(), "CHAT_SEND".into()]
            },
            &canonical
        )
        .await
        .unwrap()
        .err(),
        Some(Rejection::Denied)
    );
    assert_eq!(
        room(&mut tx, owner_caller(), "bad-uuid")
            .await
            .unwrap()
            .err(),
        Some(Rejection::RoomNotFound)
    );

    query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(
        !room(&mut tx, owner_caller(), &canonical)
            .await
            .unwrap()
            .unwrap()
            .agent_available
    );
    assert_eq!(
        for_start(&mut tx, owner_caller(), &canonical)
            .await
            .unwrap()
            .err(),
        Some(Rejection::AgentUnavailable)
    );
    assert!(
        !still_admitted(&mut tx, owner_caller(), &binding)
            .await
            .unwrap()
    );
    assert!(
        !lock_admitted(&mut tx, owner_caller(), &binding)
            .await
            .unwrap()
    );
    query("UPDATE public.connections SET active=true WHERE id=$1")
        .bind(connection)
        .execute(&mut *tx)
        .await
        .unwrap();
    query("UPDATE public.messenger_rooms SET external_id='voice-external-new' WHERE id=$1::text::uuid")
        .bind(&canonical).execute(&mut *tx).await.unwrap();
    assert!(
        !still_admitted(&mut tx, owner_caller(), &binding)
            .await
            .unwrap()
    );
    let current = for_start(&mut tx, owner_caller(), &canonical)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(current.external_room(), "voice-external-new");

    query("UPDATE public.params SET value='[]' WHERE name='MESSENGER_ENABLED_CHANNELS'")
        .execute(&mut *tx)
        .await
        .unwrap();
    let disabled = room(&mut tx, owner_caller(), &canonical)
        .await
        .unwrap()
        .unwrap();
    assert!(!disabled.enabled);
    assert!(disabled.agent_available);
    assert_eq!(
        for_start(&mut tx, owner_caller(), &canonical)
            .await
            .unwrap()
            .err(),
        Some(Rejection::ChatDisabled)
    );
    assert!(
        !still_admitted(&mut tx, owner_caller(), &current)
            .await
            .unwrap()
    );
    tx.rollback().await.unwrap();
}
