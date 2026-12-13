use super::*;
use uuid::Uuid;

#[test]
fn failure_evidence_is_bounded_and_protocols_match_messenger() {
    assert_eq!(protocol(" Messenger.Talk "), Some("nextcloud_talk"));
    assert_eq!(protocol("chat"), None);
    let mut report = Report::default();
    for _ in 0..103 {
        report.failed(42, "matrix", 409);
    }
    let failure = report.finish().unwrap_err();
    assert_eq!(failure.matches("connection_id=").count(), 99);
    assert!(failure.ends_with("additional_failures=4"));
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_messenger_rebuild_contacts_from_private_journal()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = crate::core::settings::Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut db = pool.begin().await?;
    let owner = crate::app::messenger::native_input::tests::fixture(&mut db)
        .await?
        .agent_id;
    let connection=sqlx::query_scalar::<_,i32>(
        r#"WITH service AS (
             INSERT INTO public.services(code,label,description,connection_schema,messenger_config)
             VALUES ($1,'Garden','','{}','{"service":"messenger.telegram","param_map":{"user_id":"alias"}}') RETURNING id
           ) INSERT INTO public.connections(service_id,agent_id,active) SELECT id,$2,false FROM service RETURNING id"#
    ).bind(format!("rebuild-{}",Uuid::new_v4().simple())).bind(owner).fetch_one(&mut *db).await?;
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'alias','bot')")
        .bind(connection).execute(&mut *db).await?;
    let room = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,conversation_type)
        VALUES($1,$2,'test','Garden','group')",
    )
    .bind(room)
    .bind(connection)
    .execute(&mut *db)
    .await?;
    let [old, input, output, bot, blank, removed] = std::array::from_fn(|_| Uuid::new_v4());
    for (id, sender, name, direction) in [
        (old, "human", "Earlier", "inbound"),
        (input, "human", "Garden", "inbound"),
        (output, "remote", "Output", "outbound"),
        (bot, "bot", "Automatic", "inbound"),
        (blank, "  ", "Missing", "inbound"),
        (removed, "forgotten", "Removed", "inbound"),
    ] {
        sqlx::query("INSERT INTO public.messenger_messages(id,connection_id,platform,remote_message_id,
                     direction,messenger_room_id,user_id,metadata,created_at,deleted_at)
          VALUES ($1,$2,'telegram',$1::uuid::text,$3,$4,$5,jsonb_build_object('sender_display_name',$6::text),
            now()-CASE WHEN $7 THEN interval '1 minute' ELSE interval '0' END,CASE WHEN $8 THEN now() END)")
            .bind(id).bind(connection).bind(direction).bind(room).bind(sender).bind(name)
            .bind(id==old).bind(id==removed).execute(&mut *db).await?;
    }
    let round = Uuid::new_v4();
    let work = Uuid::new_v4();
    sqlx::query("INSERT INTO public.conversation_rounds(id,room_id) VALUES($1,$2)")
        .bind(round)
        .bind(room)
        .execute(&mut *db)
        .await?;
    sqlx::query("INSERT INTO public.conversation_round_messages(round_id,message_id,role,sequence,response_sequence)
       VALUES ($1,$2,'input',1,NULL),($1,$3,'output',1,1)").bind(round).bind(input).bind(output).execute(&mut *db).await?;
    sqlx::query("INSERT INTO public.work(id,label,agent_id,ai,cost) VALUES($1,'Garden',$2,true,0)")
        .bind(work)
        .bind(owner)
        .execute(&mut *db)
        .await?;
    sqlx::query("INSERT INTO public.conversation_work_links(id,round_id,work_id,action_key) VALUES($1,$2,$3,'test')")
        .bind(Uuid::new_v4()).bind(round).bind(work).execute(&mut *db).await?;
    let mut previous = None;
    for expected in [1, 0] {
        let mut report = Report::default();
        replay_owner(&mut db, owner, &mut report).await?;
        assert_eq!(report.failures, 0, "{:?}", report.reasons);
        assert_eq!(
            (
                report.contacts_synced,
                report.ai_senders_skipped,
                report.invalid_senders_skipped
            ),
            (1, 1, 1)
        );
        assert_eq!(report.journal_rows_linked, 2);
        assert_eq!(
            (
                report.conversation_rounds_linked,
                report.output_messages_linked,
                report.work_items_linked
            ),
            (expected, expected, expected)
        );
        let projection: (Uuid, i32) = sqlx::query_as(
            "SELECT id,revision FROM public.memory_items WHERE owner_agent_id=$1
           AND managed_source_kind='messenger_contact' AND metadata->>'display_name'='Garden'",
        )
        .bind(owner)
        .fetch_one(&mut *db)
        .await?;
        if let Some(first) = previous {
            assert_eq!(first, projection);
        }
        previous = Some(projection);
        let matching=sqlx::query_scalar::<_,bool>("SELECT bool_and(CASE WHEN id=ANY($2) THEN contact_memory_item_id IS NOT DISTINCT FROM $3
               ELSE contact_memory_item_id IS NULL END) FROM public.messenger_messages WHERE connection_id=$1")
            .bind(connection).bind(vec![old,input,output]).bind(projection.0).fetch_one(&mut *db).await?;
        assert!(matching);
        let linked = sqlx::query_scalar::<_, Uuid>(
            "SELECT contact_memory_item_id FROM public.work WHERE id=$1",
        )
        .bind(work)
        .fetch_one(&mut *db)
        .await?;
        assert_eq!(linked, projection.0);
    }
    db.rollback().await?;
    Ok(())
}
