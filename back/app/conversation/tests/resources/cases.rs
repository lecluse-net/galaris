#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_conversation_directory_locks_current_scope_and_separates_media()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::app::messenger::native_input::tests::fixture;
    use serde_json::json;

    let settings = crate::core::settings::Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let owner = fixture(&mut tx).await?;
    let other = fixture(&mut tx).await?;
    let text = Uuid::new_v4();
    let turn = Uuid::new_v4();
    let session = Uuid::new_v4();
    sqlx::query(
        "WITH s AS (INSERT INTO public.voice_sessions(id,messenger_room_id,started_at)
           VALUES ($1,$2,now()) RETURNING id)
         INSERT INTO public.conversation_rounds(id,room_id,voice_session_id,sequence,status,finished_at,encrypted_checkpoint,execution_result)
         VALUES ($3,$2,NULL,NULL,'SUCCEEDED',now(),'private-marker','{\"api_key\":\"private-marker\"}'),
                ($4,$2,(SELECT id FROM s),1,'SUCCEEDED',now(),'private-marker',NULL)",
    )
    .bind(session)
    .bind(owner.room_id)
    .bind(text)
    .bind(turn)
    .execute(&mut *tx)
    .await?;
    // A stale association must not disclose a message from another room,
    // even through a search hit rather than the round's content.
    let mut messages = Vec::new();
    for (sequence, target, content) in [
        (1_i32, &owner, "Garden schedule"),
        (2, &other, "Foreign marker"),
    ] {
        let message = sqlx::query_scalar::<_, Uuid>(
            "WITH m AS (INSERT INTO public.messenger_messages
              (id,connection_id,service_id,messenger_room_id,platform,remote_message_id,direction,text)
              SELECT gen_random_uuid(),id,service_id,$2,'chat',gen_random_uuid()::text,'inbound',$3
              FROM public.connections WHERE id=$1 RETURNING id)
             INSERT INTO public.conversation_round_messages(round_id,message_id,role,sequence)
             SELECT $4,m.id,'input',$5 FROM m RETURNING message_id",
        )
        .bind(target.connection_id)
        .bind(target.room_id)
        .bind(content)
        .bind(text)
        .bind(sequence)
        .fetch_one(&mut *tx)
        .await?;
        messages.push(message);
    }
    let agent = owner.agent_id;
    assert_eq!(super::round_requester(&mut tx, text, agent).await?, Some(None));
    assert_eq!(super::round_requester(&mut tx, text, other.agent_id).await?, None);
    assert_eq!(super::message_rounds(&mut tx, messages[0]).await?, [text]);
    assert_eq!(super::voice_rounds(&mut tx, session).await?, [turn]);
    assert_eq!(
        super::round_sources(&mut tx, &[turn, Uuid::new_v4(), text]).await?,
        vec![(None, vec![]), (None, vec![]), (None, messages)],
    );
    let scope = [agent];
    for (agents, audio, query, offset, expected) in [
        (&scope[..], false, "gArden", 0, Some(text)),
        (&scope[..], false, "gArden", 1, None),
        (&scope[..], false, "Foreign marker", 0, None),
        (&scope[..], true, "Garden", 0, None),
        (&scope[..], true, "", 0, Some(turn)),
        (&[][..], false, "Garden", 0, None),
    ] {
        let page = browse_rounds(&mut tx, Some(agents), audio, None, query, offset, 1).await?;
        assert_eq!(page.len(), usize::from(expected.is_some()));
        if let Some(id) = expected {
            assert_eq!(page[0]["id"], json!(id));
            assert!(!page[0].to_string().contains("private-marker"));
        }
    }
    for (medium, id, query) in [("text", text, " gARden "), ("voice", turn, "")] {
        let rows = matching(&mut tx, agent, medium, query, -1, 1)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], json!(id));
        assert_eq!(rows[0]["medium"], medium);
        assert_eq!(rows[0]["resource_uri"], format!("galaris://{medium}/{id}"));
        assert!(!rows[0].to_string().contains("Garden schedule"));
        let body = fetch(&mut tx, agent, medium, id).await.unwrap();
        assert_eq!(body["resource_uri"], rows[0]["resource_uri"]);
        assert_eq!(body["round"]["id"], json!(id));
        assert!(!body.to_string().contains("private-marker"));
        if medium == "voice" {
            assert_eq!(body["round"]["voice_session_id"], json!(session));
        } else {
            assert_eq!(body["messages"].as_array().unwrap().len(), 1);
            assert_eq!(body["messages"][0]["text"], "Garden schedule");
        }
        assert_eq!(
            fetch(&mut tx, other.agent_id, medium, id).await,
            Err(InferenceError::Forbidden)
        );
        assert!(
            matching(&mut tx, other.agent_id, medium, "", 0, 50)
                .await
                .unwrap()
                .is_empty()
        );
    }
    assert!(
        matching(&mut tx, agent, "text", "foreign", 0, 50)
            .await
            .unwrap()
            .is_empty()
    );
    for (medium, id) in [("voice", text), ("text", turn), ("other", text)] {
        assert_eq!(
            fetch(&mut tx, agent, medium, id).await,
            Err(InferenceError::Forbidden)
        );
    }

    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES ('service','Services','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active)
         SELECT id,$1,true FROM public.services WHERE code='service' RETURNING id",
    )
    .bind(other.agent_id)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
         VALUES ($1,'services.management_scope','all')",
    )
    .bind(service)
    .execute(&mut *tx)
    .await?;
    assert!(fetch(&mut tx, other.agent_id, "voice", turn).await.is_ok());
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(service)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        fetch(&mut tx, other.agent_id, "voice", turn).await,
        Err(InferenceError::Forbidden)
    );
    sqlx::query("UPDATE public.voice_sessions SET deleted_at=now() WHERE id=$1")
        .bind(session)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        fetch(&mut tx, agent, "voice", turn).await,
        Err(InferenceError::Forbidden)
    );
    assert!(
        matching(&mut tx, agent, "voice", "", 0, 1)
            .await
            .unwrap()
            .is_empty()
    );
    sqlx::query(
        "INSERT INTO public.conversation_rounds(id,room_id,status,finished_at)
         SELECT gen_random_uuid(),$1,'SUCCEEDED',now() FROM generate_series(1,501)",
    )
    .bind(owner.room_id)
    .execute(&mut *tx)
    .await?;
    let all = browse_rounds(&mut tx, Some(&scope), false, None, "", 0, usize::MAX).await?;
    assert_eq!(all.len(), 502);
    assert!(all.iter().any(|row| row["id"] == json!(text)));
    let last = browse_rounds(&mut tx, Some(&scope), false, None, "", 501, 502).await?;
    assert_eq!(last, all[501..]);
    assert!(browse_rounds(&mut tx, Some(&[]), false, None, "", 0, 502).await?.is_empty());
    tx.rollback().await?;
    Ok(())
}
