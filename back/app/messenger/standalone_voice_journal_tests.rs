use super::*;
use galaris_database::{Connection, Settings};

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL server with the synchronized test schema"]
async fn browser_voice_journal_proves_the_speaker_and_never_rewrites_a_transcript() {
    assert_eq!(std::env::var("APP_ENV").as_deref(), Ok("test"));
    assert_eq!(std::env::var("POSTGRES_HOST").as_deref(), Ok("db-test"));
    assert_eq!(std::env::var("POSTGRES_DB").as_deref(), Ok("test_db"));
    let mut pg = Settings::from_environment()
        .unwrap()
        .connect_for_write("galaris-browser-voice-journal-test")
        .await
        .unwrap();
    let mut tx = pg.begin().await.unwrap();
    let users: Vec<i32> = query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
         VALUES ('voice-journal-owner@example.test','synthetic',true),
                ('voice-journal-neighbor@example.test','synthetic',true) RETURNING id",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    let owner = users[0];
    let agent: i32 = query_scalar(
        "WITH title AS (INSERT INTO public.titles (label,gender) VALUES ('Voice journal fixture','X') RETURNING id)
         INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
         SELECT $1,id,'Synthetic','Voice','voice-journal-probe' FROM title RETURNING id",
    ).bind(owner).fetch_one(&mut *tx).await.unwrap();
    let service: i32 = query_scalar("SELECT id FROM public.services WHERE code='chat'")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let connection: i32 = query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,active) VALUES ($1,$2,true) RETURNING id",
    ).bind(service).bind(agent).fetch_one(&mut *tx).await.unwrap();
    let room_id: String = query_scalar(
        "INSERT INTO public.messenger_rooms (id,connection_id,external_id,label,kind,conversation_type)
         VALUES (gen_random_uuid(),$1,'voice-journal-room','Synthetic voice room','direct','text')
         RETURNING id::text",
    ).bind(connection).fetch_one(&mut *tx).await.unwrap();
    query(
        "WITH members AS (INSERT INTO public.messenger_users
             (id,service_id,galaris_user_id,agent_id,external_id,display_name,is_ai)
             VALUES (gen_random_uuid(),$1,$3::int,NULL,'user:' || $3::int::text,'Sample caller',false),
                    (gen_random_uuid(),$1,NULL,$4::int,'agent:' || $4::int::text,'Sample assistant',true)
             RETURNING id,is_ai)
         INSERT INTO public.messenger_room_users (room_id,user_id,role)
         SELECT $2::text::uuid,id,CASE WHEN is_ai THEN 'member' ELSE 'owner' END FROM members",
    ).bind(service).bind(&room_id).bind(owner).bind(agent).execute(&mut *tx).await.unwrap();

    let session = "b66e00af-7f6e-4e16-ad37-7551834462b5";
    let round = "2faa1d7f-7d12-4aa3-9bc5-bfee56a288c5";
    let room = Room {
        id: &room_id,
        external_id: "voice-journal-room",
        connection,
        agent,
        requester: owner,
    };
    let turn = |speech, text| Utterance {
        session,
        round,
        speech,
        sequence: 1,
        text,
        topic: None,
        contact: None,
    };
    assert!(
        append(
            &mut tx,
            &Room {
                requester: users[1],
                ..room
            },
            turn(Speech::Input, "Synthetic spoken input.")
        )
        .await
        .unwrap()
        .is_none()
    );
    let before: String = query_scalar("SELECT clock_timestamp()::text")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let input = append(
        &mut tx,
        &room,
        turn(Speech::Input, "Synthetic spoken input."),
    )
    .await
    .unwrap()
    .unwrap();
    let receipt: serde_json::Value = query_scalar(
        "SELECT jsonb_build_array(created_at,journal_position)
         FROM public.messenger_messages WHERE id=$1::text::uuid",
    )
    .bind(&input)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        append(
            &mut tx,
            &room,
            turn(Speech::Input, "Synthetic spoken input.")
        )
        .await
        .unwrap(),
        Some(input.clone()),
    );
    assert!(
        append(
            &mut tx,
            &room,
            turn(Speech::Input, "A different transcript.")
        )
        .await
        .unwrap()
        .is_none()
    );
    assert!(
        append(
            &mut tx,
            &Room {
                external_id: "old-room-locator",
                ..room
            },
            turn(Speech::Input, "Synthetic spoken input.")
        )
        .await
        .unwrap()
        .is_none()
    );
    let output = append(
        &mut tx,
        &room,
        turn(Speech::Output { response: 1 }, "Synthetic spoken answer."),
    )
    .await
    .unwrap()
    .unwrap();
    assert_ne!(input, output);
    let replayed: serde_json::Value = query_scalar(
        "SELECT jsonb_build_array(created_at,journal_position)
         FROM public.messenger_messages WHERE id=$1::text::uuid",
    )
    .bind(&input)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        receipt, replayed,
        "a duplicate must not retime the original transcript"
    );
    let journal: Vec<serde_json::Value> = query_scalar(
        "SELECT jsonb_build_array(remote_message_id,direction,status,text,requester_user_id,
                counts_as_unread,metadata->'sender_display_name',metadata->'recipient_display_name',
                created_at>=($2::text)::timestamptz AND created_at<=clock_timestamp()
                   AND created_at<>date_trunc('second',created_at))
         FROM public.messenger_messages WHERE messenger_room_id=$1::text::uuid ORDER BY journal_position",
    ).bind(&room_id).bind(&before).fetch_all(&mut *tx).await.unwrap();
    assert_eq!(
        journal,
        [
            json!([
                format!("voice:{session}:round:{round}:input:0:1"),
                "inbound",
                "received",
                "Synthetic spoken input.",
                owner,
                true,
                "Sample caller",
                "Sample assistant",
                true
            ]),
            json!([
                format!("voice:{session}:round:{round}:output:1:1"),
                "outbound",
                "delivered",
                "Synthetic spoken answer.",
                null,
                true,
                "Sample assistant",
                "Sample caller",
                true
            ]),
        ]
    );
    query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(
        append(
            &mut tx,
            &room,
            turn(Speech::Output { response: 1 }, "Synthetic spoken answer.")
        )
        .await
        .unwrap()
        .is_none()
    );
    tx.rollback().await.unwrap();
}
