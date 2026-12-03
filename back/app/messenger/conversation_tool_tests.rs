use super::*;
use galaris_database::{Connection, Settings};
use serde_json::json;

#[tokio::test]
#[ignore = "requires isolated PostgreSQL with the compiled Chat service seed"]
async fn pinned_messenger_tools_keep_legacy_history_and_directory_scope() {
    assert_eq!(std::env::var("APP_ENV").as_deref(), Ok("test"));
    assert_eq!(std::env::var("POSTGRES_HOST").as_deref(), Ok("db-test"));
    assert_eq!(std::env::var("POSTGRES_DB").as_deref(), Ok("test_db"));
    let mut pg = Settings::from_environment()
        .unwrap()
        .connect_for_write("native-messenger-tool-test")
        .await
        .unwrap();
    let mut tx = pg.begin().await.unwrap();
    let title: i32 = query_scalar("INSERT INTO public.titles(label,gender) VALUES ('Messenger tool fixture','X') RETURNING id")
        .fetch_one(&mut *tx).await.unwrap();
    let owner = human(
        &mut tx,
        "messenger-tool-owner@example.test",
        "Messenger Tool Owner",
        true,
    )
    .await;
    let discovered = human(
        &mut tx,
        "directory-unique@example.test",
        "Synthetic Directory Reader",
        true,
    )
    .await;
    human(
        &mut tx,
        "directory-retired@example.test",
        "Synthetic Directory Retired",
        false,
    )
    .await;
    let agent = seed_agent(&mut tx, title, owner, "synthetic-tool-owner").await;
    let other_agent = seed_agent(&mut tx, title, owner, "synthetic-tool-neighbor").await;
    let service_id: i32 = query_scalar("SELECT id FROM public.services WHERE code='chat'")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let connection_id = connection(&mut tx, agent, service_id).await;
    let other_connection = connection(&mut tx, other_agent, service_id).await;
    set_channels(&mut tx, "[\"internal\"]").await;
    let room_id = crate::standalone_room_create::create(
        &mut tx,
        owner,
        agent,
        Some("Owner room"),
        None,
        true,
    )
    .await
    .unwrap()
    .unwrap();
    let other_room = crate::standalone_room_create::create(
        &mut tx,
        owner,
        agent,
        Some("Other same-account room"),
        None,
        true,
    )
    .await
    .unwrap()
    .unwrap();
    let locator: String =
        query_scalar("SELECT external_id FROM public.messenger_rooms WHERE id=$1::text::uuid")
            .bind(&room_id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    let scope = Scope {
        agent_id: agent,
        connection_id,
        service_id,
        room_id: room_id.clone(),
    };
    let wrong = Scope {
        agent_id: other_agent,
        ..scope.clone()
    };
    let wrong_route = Scope {
        connection_id: other_connection,
        ..scope.clone()
    };

    assert_eq!(
        execute(&mut tx, &scope, Read::ListRooms).await.unwrap(),
        Outcome::RoomsNotSupported
    );
    for denied in [&wrong, &wrong_route] {
        assert_eq!(
            execute(
                &mut tx,
                denied,
                Read::SearchUsers {
                    query: "directory-unique@example.test"
                }
            )
            .await
            .unwrap(),
            Outcome::Denied
        );
    }
    assert_eq!(
        execute(
            &mut tx,
            &scope,
            Read::RoomHistory {
                room_id: &other_room,
                limit: 20,
                cursor: None
            }
        )
        .await
        .unwrap(),
        Outcome::Denied
    );
    assert_eq!(
        execute(
            &mut tx,
            &scope,
            Read::RoomHistory {
                room_id: &room_id,
                limit: 501,
                cursor: None
            }
        )
        .await
        .unwrap(),
        Outcome::InvalidLimit
    );
    assert_eq!(
        execute(
            &mut tx,
            &scope,
            Read::RoomHistory {
                room_id: &room_id,
                limit: 20,
                cursor: Some("/malformed/")
            }
        )
        .await
        .unwrap(),
        Outcome::InvalidCursor
    );
    assert_eq!(
        read_history(&mut tx, &scope, &room_id, 1, None).await,
        json!({"room_id":null,"external_room_id":null,"messages":[],"page":{"limit":1,"count":0,"has_more":false,"next_cursor":null}})
    );

    let human_locator = format!("user:{owner}");
    query(r#"INSERT INTO public.messenger_messages
       (id,connection_id,service_id,messenger_room_id,room_id,platform,remote_message_id,direction,user_id,text,metadata,created_at)
       SELECT id::uuid,$1,$2,$3::text::uuid,$4,'internal',remote,'inbound',$5,body,meta::jsonb,'2026-03-01 10:00:00+00'
       FROM (VALUES
       ('10000000-0000-4000-8000-000000000001','older','One','{}'),
       ('10000000-0000-4000-8000-000000000002','middle','','{"private_token":"journal-hidden-canary"}'),
       ('10000000-0000-4000-8000-000000000003','newer','Three','{}'),
       ('10000000-0000-4000-8000-000000000004','pending','Private pending output','{"conversation_output_pending":true}')) msg(id,remote,body,meta)"#)
        .bind(connection_id).bind(service_id).bind(&room_id).bind(&locator).bind(&human_locator).execute(&mut *tx).await.unwrap();
    let file: String = query_scalar("WITH stored AS (
       INSERT INTO public.messenger_files (id,connection_id,external_identifier,name,mime_type,size_bytes,kind,remote_url)
       VALUES (gen_random_uuid(),$1,'provider-asset','Synthetic document.txt','text/plain',9,'file','https://synthetic.example.test/private-canary') RETURNING id
    ), linked AS (
       INSERT INTO public.messenger_message_files (message_id,position,file_id)
       SELECT '10000000-0000-4000-8000-000000000002'::uuid,0,id FROM stored
    ) SELECT id::text FROM stored")
        .bind(connection_id).fetch_one(&mut *tx).await.unwrap();
    let first = read_history(&mut tx, &scope, &locator, 2, None).await;
    assert_eq!(first["page"]["has_more"], true);
    assert_eq!(first["room_id"], room_id);
    assert_eq!(first["messages"][0]["external_id"], "middle");
    assert_eq!(first["messages"][0]["text"], "");
    assert_eq!(
        first["messages"][0]["attachments"],
        json!([{"id":file,"uri":format!("chat://{locator}/{file}"),
        "external_identifier":"provider-asset","name":"Synthetic document.txt","mime":"text/plain","size":9,"kind":"file"}])
    );
    assert_eq!(
        first["messages"][0]["sender"]["display_name"],
        "Messenger Tool Owner"
    );
    assert_eq!(first["messages"][1]["external_id"], "newer");
    for canary in [
        "journal-hidden-canary",
        "private-canary",
        "Private pending output",
    ] {
        assert!(!first.to_string().contains(canary));
    }
    let history_args = || Read::RoomHistory {
        room_id: &locator,
        limit: 2,
        cursor: None,
    };
    let Recorded::Receipt(history_receipt) = execute_recorded(&mut tx, &scope, history_args())
        .await
        .unwrap()
    else {
        panic!("expected a durable history receipt");
    };
    query(
        "UPDATE public.messenger_messages SET text='New editable body'
           WHERE id='10000000-0000-4000-8000-000000000003'::uuid",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        reopen(&mut tx, &scope, history_args(), &history_receipt)
            .await
            .unwrap(),
        Replay::Ready
    );
    assert_eq!(history_receipt.outcome(), &Outcome::Found(first.clone()));
    query("UPDATE public.messenger_files SET deleted_at=clock_timestamp() WHERE id=$1::text::uuid")
        .bind(&file)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        reopen(&mut tx, &scope, history_args(), &history_receipt)
            .await
            .unwrap(),
        Replay::Changed
    );
    let cursor = first["page"]["next_cursor"].as_str().unwrap();
    let decoded: String = query_scalar("SELECT convert_from(decode(translate($1::text,'-_','+/')||repeat('=',(4-length($1::text)%4)%4),'base64'),'UTF8')")
        .bind(cursor).fetch_one(&mut *tx).await.unwrap();
    let wire: Value = serde_json::from_str(&decoded).unwrap();
    assert_eq!(wire["v"], 1);
    assert_eq!(wire["i"], "10000000-0000-4000-8000-000000000002");
    let second = read_history(&mut tx, &scope, &room_id, 2, Some(cursor)).await;
    assert_eq!(
        second["page"],
        json!({"limit":2,"count":1,"has_more":false,"next_cursor":null})
    );
    assert_eq!(second["messages"][0]["external_id"], "older");
    let other_scope = Scope {
        room_id: other_room.clone(),
        ..scope.clone()
    };
    assert_eq!(
        execute(
            &mut tx,
            &other_scope,
            Read::RoomHistory {
                room_id: &other_room,
                limit: 20,
                cursor: Some(cursor)
            }
        )
        .await
        .unwrap(),
        Outcome::InvalidCursor
    );

    assert_eq!(identity_count(&mut tx, service_id, discovered).await, 0);
    let query = "directory-unique@example.test";
    let first = execute(&mut tx, &scope, Read::SearchUsers { query })
        .await
        .unwrap();
    let Outcome::Found(Value::String(result)) = &first else {
        panic!("expected a directory result")
    };
    assert!(result.starts_with("Synthetic Directory Reader (id: "));
    assert!(result.contains(&format!(
        "external_id: user:{discovered}; service_code: chat; channel: internal; type: human"
    )));
    assert!(!result.contains(query));
    assert_eq!(identity_count(&mut tx, service_id, discovered).await, 1);
    assert_eq!(
        execute(&mut tx, &scope, Read::SearchUsers { query })
            .await
            .unwrap(),
        first
    );
    let Recorded::Receipt(directory_receipt) =
        execute_recorded(&mut tx, &scope, Read::SearchUsers { query })
            .await
            .unwrap()
    else {
        panic!("expected a durable discovery receipt");
    };
    galaris_database::query(
        "UPDATE public.users SET display_name='New editable directory name' WHERE id=$1",
    )
    .bind(discovered)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        reopen(
            &mut tx,
            &scope,
            Read::SearchUsers { query },
            &directory_receipt
        )
        .await
        .unwrap(),
        Replay::Ready
    );
    assert_eq!(directory_receipt.outcome(), &first);
    galaris_database::query(
        "UPDATE public.messenger_users SET deleted_at=clock_timestamp()
            WHERE service_id=$1 AND galaris_user_id=$2",
    )
    .bind(service_id)
    .bind(discovered)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        reopen(
            &mut tx,
            &scope,
            Read::SearchUsers { query },
            &directory_receipt
        )
        .await
        .unwrap(),
        Replay::Changed
    );
    assert!(
        query_scalar::<_, bool>(
            "SELECT deleted_at IS NOT NULL FROM public.messenger_users
             WHERE service_id=$1 AND galaris_user_id=$2"
        )
        .bind(service_id)
        .bind(discovered)
        .fetch_one(&mut *tx)
        .await
        .unwrap()
    );
    assert_eq!(
        execute(
            &mut tx,
            &scope,
            Read::SearchUsers {
                query: "directory-retired@example.test"
            }
        )
        .await
        .unwrap(),
        Outcome::NoUsers
    );

    query_scalar::<_, i32>(
        "INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
       VALUES ($1,'messenger_search_users',false,'ask') RETURNING id",
    )
    .bind(connection_id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        execute(&mut tx, &scope, Read::SearchUsers { query })
            .await
            .unwrap(),
        Outcome::Denied
    );
    galaris_database::query(
        "UPDATE public.connection_function_state SET state='enabled',enabled=true
        WHERE connection_id=$1 AND function_name='messenger_search_users'",
    )
    .bind(connection_id)
    .execute(&mut *tx)
    .await
    .unwrap();
    let external: i32=query_scalar(r#"INSERT INTO public.services (code,label,description,connection_schema,messenger_config)
        VALUES ('synthetic-messenger-remote','Synthetic remote','Fixture','{}','{"service":"matrix"}') RETURNING id"#)
        .fetch_one(&mut *tx).await.unwrap();
    connection(&mut tx, agent, external).await;
    // The enabled external search cannot be reduced to the previous local answer.
    set_channels(&mut tx, "[\"internal\",\"matrix\"]").await;
    assert_eq!(
        execute(&mut tx, &scope, Read::SearchUsers { query })
            .await
            .unwrap(),
        Outcome::BridgeRequired
    );
    galaris_database::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        execute(&mut tx, &scope, Read::SearchUsers { query })
            .await
            .unwrap(),
        Outcome::Denied
    );
    tx.rollback().await.unwrap();
}

async fn human(tx: &mut Tx<'_>, email: &str, name: &str, active: bool) -> i32 {
    query_scalar("INSERT INTO public.users (email,display_name,hashed_password,is_active) VALUES ($1,$2,'synthetic',$3) RETURNING id")
        .bind(email).bind(name).bind(active).fetch_one(&mut **tx).await.unwrap()
}

async fn seed_agent(tx: &mut Tx<'_>, title: i32, user: i32, code: &str) -> i32 {
    query_scalar("INSERT INTO public.agents (title_id,user_id,first_name,last_name,code) VALUES ($1,$2,'Synthetic','Messenger',$3) RETURNING id")
        .bind(title).bind(user).bind(code).fetch_one(&mut **tx).await.unwrap()
}

async fn connection(tx: &mut Tx<'_>, agent: i32, service: i32) -> i32 {
    query_scalar("INSERT INTO public.connections (agent_id,service_id,active) VALUES ($1,$2,true) RETURNING id")
        .bind(agent).bind(service).fetch_one(&mut **tx).await.unwrap()
}

async fn set_channels(tx: &mut Tx<'_>, value: &str) {
    query(
        "INSERT INTO public.params(name,value) VALUES ('MESSENGER_ENABLED_CHANNELS',$1)
        ON CONFLICT(name) DO UPDATE SET value=EXCLUDED.value",
    )
    .bind(value)
    .execute(&mut **tx)
    .await
    .unwrap();
}

async fn identity_count(tx: &mut Tx<'_>, service: i32, user: i32) -> i64 {
    query_scalar(
        "SELECT count(*) FROM public.messenger_users WHERE service_id=$1 AND galaris_user_id=$2",
    )
    .bind(service)
    .bind(user)
    .fetch_one(&mut **tx)
    .await
    .unwrap()
}

async fn read_history(
    tx: &mut Tx<'_>,
    scope: &Scope,
    room_id: &str,
    limit: i64,
    cursor: Option<&str>,
) -> Value {
    let Outcome::Found(value) = execute(
        tx,
        scope,
        Read::RoomHistory {
            room_id,
            limit,
            cursor,
        },
    )
    .await
    .unwrap() else {
        panic!("expected history page")
    };
    value
}
