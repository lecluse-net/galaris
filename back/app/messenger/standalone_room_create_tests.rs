use super::*;
use galaris_database::{Connection, Settings};
use serde_json::{Value, json};
use std::time::Duration;

#[test]
fn numbered_labels_keep_unicode_bounds_and_continue_the_requested_suffix() {
    let stem = "é".repeat(500);
    assert_eq!(
        available_label(&stem, &HashSet::from([stem.clone()])),
        format!("{} (2)", "é".repeat(496))
    );
    let huge = "9".repeat(25);
    let requested = format!("Inspection ({huge})");
    assert_eq!(
        available_label(&requested, &HashSet::from([requested.clone()])),
        format!("Inspection (1{})", "0".repeat(25))
    );
    assert_eq!(
        available_label(
            "\u{001f}Inspection (009) \u{2003}",
            &HashSet::from(["Inspection (009)".into(), "Inspection (10)".into()])
        ),
        "Inspection (11)"
    );
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL with the converged Galaris schema"]
async fn private_creation_is_atomic_and_allocates_distinct_rooms_under_contention() {
    assert_eq!(std::env::var("APP_ENV").as_deref(), Ok("test"));
    assert_eq!(std::env::var("POSTGRES_HOST").as_deref(), Ok("db-test"));
    assert_eq!(std::env::var("POSTGRES_DB").as_deref(), Ok("test_db"));
    let settings = Settings::from_environment().unwrap();
    let mut pg = settings
        .connect_for_write("messenger-room-create-test")
        .await
        .unwrap();
    let mut other = settings
        .connect_for_write("messenger-room-create-concurrent-test")
        .await
        .unwrap();
    let mut observer = settings
        .connect_for_write("messenger-room-create-observer-test")
        .await
        .unwrap();
    let mut setup = pg.begin().await.unwrap();
    let users: Vec<i32> = query_scalar(
        "INSERT INTO public.users (email,display_name,hashed_password,is_active)
         VALUES ('create-owner@example.test','Synthetic Room Owner','synthetic',true),
                ('create-peer@example.test','Synthetic Room Peer','synthetic',true) RETURNING id",
    )
    .fetch_all(&mut *setup)
    .await
    .unwrap();
    let (owner, peer) = (users[0], users[1]);
    let agent: i32 = query_scalar(
        "WITH title AS (INSERT INTO public.titles (label,gender) VALUES ('Room create fixture','X') RETURNING id)
         INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
         SELECT $1,id,'Synthetic','Thread','room-create-fixture' FROM title RETURNING id",
    ).bind(owner).fetch_one(&mut *setup).await.unwrap();
    let connection: i32 = query_scalar(
        "INSERT INTO public.connections (service_id,agent_id,active)
         SELECT id,$1,true FROM public.services WHERE code='chat' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&mut *setup)
    .await
    .unwrap();
    let topic: String = query_scalar(
        "INSERT INTO public.topics(id,title) VALUES (gen_random_uuid(),'Synthetic Open Topic') RETURNING id::text",
    ).fetch_one(&mut *setup).await.unwrap();
    setup.commit().await.unwrap();

    // A real late FK rejection must roll back even the identities resolved earlier.
    let mut failed = pg.begin().await.unwrap();
    let missing_topic = "de87278e-7f6a-4a56-a9d8-6ab5cf964edc";
    let failure = create(&mut failed, owner, agent, None, Some(missing_topic), false)
        .await
        .unwrap_err();
    assert_eq!(
        failure
            .as_database_error()
            .and_then(|err| err.code())
            .as_deref(),
        Some("23503")
    );
    failed.rollback().await.unwrap();
    let observed: Value = query_scalar(
        "SELECT jsonb_build_array(
          (SELECT count(*) FROM public.messenger_users WHERE agent_id=$1 OR galaris_user_id=$2),
          (SELECT count(*) FROM public.messenger_rooms WHERE connection_id=$3))",
    )
    .bind(agent)
    .bind(owner)
    .bind(connection)
    .fetch_one(&mut observer)
    .await
    .unwrap();
    assert_eq!(observed, json!([0, 0]));

    let mut first_tx = pg.begin().await.unwrap();
    let first = create(
        &mut first_tx,
        owner,
        agent,
        Some(" Synthetic Thread "),
        Some(&topic),
        false,
    )
    .await
    .unwrap()
    .unwrap();
    let pid: i32 = query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut other)
        .await
        .unwrap();
    let (second, ()) = tokio::join!(
        async {
            let mut tx = other.begin().await.unwrap();
            let id = create(&mut tx, owner, agent, None, None, true)
                .await
                .unwrap()
                .unwrap();
            tx.commit().await.unwrap();
            id
        },
        async {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if query_scalar::<_, bool>("SELECT cardinality(pg_blocking_pids($1)) > 0")
                        .bind(pid)
                        .fetch_one(&mut observer)
                        .await
                        .unwrap()
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("second creator waited on the first transaction");
            assert_eq!(
                query_scalar::<_, i64>(
                    "SELECT count(*) FROM public.messenger_rooms WHERE connection_id=$1"
                )
                .bind(connection)
                .fetch_one(&mut observer)
                .await
                .unwrap(),
                0
            );
            first_tx.commit().await.unwrap();
        }
    );
    assert_ne!(first, second);
    let projections: Vec<Value> = query_scalar(
        "SELECT jsonb_build_array(r.id,r.external_id,r.label,r.kind,r.conversation_type,r.topic_id,
          jsonb_agg(jsonb_build_array(u.external_id,u.display_name,m.role,m.show_last_message) ORDER BY u.external_id))
         FROM public.messenger_rooms r
         JOIN public.messenger_room_users m ON m.room_id=r.id
         JOIN public.messenger_users u ON u.id=m.user_id
         WHERE r.connection_id=$1 GROUP BY r.id ORDER BY r.label",
    ).bind(connection).fetch_all(&mut observer).await.unwrap();
    let locator = |id: &str| format!("chat:direct:{agent}:{owner}:{id}");
    let memberships = |show| {
        json!([
            [format!("agent:{agent}"), "Synthetic Thread", "member", true],
            [
                format!("user:{owner}"),
                "Synthetic Room Owner",
                "owner",
                show
            ],
        ])
    };
    assert_eq!(
        projections,
        [
            json!([
                first,
                locator(&first),
                "Synthetic Thread",
                "direct",
                "text",
                topic,
                memberships(false)
            ]),
            json!([
                second,
                locator(&second),
                "Synthetic Thread (2)",
                "direct",
                "text",
                null,
                memberships(true)
            ]),
        ]
    );

    let mut next = pg.begin().await.unwrap();
    let first_owner: String = query_scalar(
        "UPDATE public.messenger_room_users SET custom_label='Archive (9)',archived=true
         WHERE room_id=$1::text::uuid AND role='owner' RETURNING user_id::text",
    )
    .bind(&first)
    .fetch_one(&mut *next)
    .await
    .unwrap();
    query("UPDATE public.messenger_users SET display_name='Old display',deleted_at=now(),deleted_by=$2 WHERE id=$1::text::uuid")
        .bind(&first_owner).bind(owner).execute(&mut *next).await.unwrap();
    let third = create(&mut next, owner, agent, Some("Archive (9)"), None, true)
        .await
        .unwrap()
        .unwrap();
    let fourth = create(&mut next, peer, agent, Some("Archive (9)"), None, true)
        .await
        .unwrap()
        .unwrap();
    let label_and_person = "SELECT jsonb_build_array(r.label,u.id,u.display_name,u.deleted_at,u.deleted_by)
        FROM public.messenger_rooms r JOIN public.messenger_room_users m ON m.room_id=r.id AND m.role='owner'
        JOIN public.messenger_users u ON u.id=m.user_id WHERE r.id=$1::text::uuid";
    assert_eq!(
        query_scalar::<_, Value>(label_and_person)
            .bind(third)
            .fetch_one(&mut *next)
            .await
            .unwrap(),
        json!([
            "Archive (10)",
            first_owner,
            "Synthetic Room Owner",
            null,
            null
        ])
    );
    assert_eq!(
        query_scalar::<_, Value>(label_and_person)
            .bind(fourth)
            .fetch_one(&mut *next)
            .await
            .unwrap()[0],
        "Archive (9)"
    );
    next.rollback().await.unwrap();

    // A local `true` cannot override an imposed global `false`.
    let mut off = pg.begin().await.unwrap();
    query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES ($1,'chat.channel_enabled','true')")
        .bind(connection).execute(&mut *off).await.unwrap();
    query("UPDATE public.services SET global_params=jsonb_set(coalesce(global_params,'{}'::jsonb),
           '{chat.channel_enabled}', '{\"value\":\"false\",\"forced\":true}'::jsonb) WHERE code='chat'")
        .execute(&mut *off).await.unwrap();
    assert!(
        create(&mut off, owner, agent, None, None, true)
            .await
            .unwrap()
            .is_none()
    );
    off.rollback().await.unwrap();
}
