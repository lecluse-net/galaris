use super::{Settings, account, database, edits};
use crate::app::{
    contact::directory_resources::{fetch, matching},
    inference::contracts::InferenceError,
};
use serde_json::json;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_contact_directory_rechecks_owner_service_and_receipts()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let owner = account(&mut tx, "CONTACT_EDIT").await?;
    let peer = account(&mut tx, "CONTACT_EDIT").await?;
    let agent = owner.agent;
    let mut ids = Vec::new();
    for (book, name, email) in [
        (agent, "Synthetic Alpha", "alpha@example.org"),
        (agent, "Synthetic Beta", "beta@example.org"),
        (peer.agent, "Synthetic Gamma", "gamma@example.org"),
    ] {
        let input =
            serde_json::from_value(json!({"agent_id":book,"display_name":name,"email":email}))?;
        let contact = edits::create(&mut tx, None, input)
            .await
            .expect("valid contact");
        ids.push(contact.card.memory_item_id);
    }
    let matches = crate::app::contact::resources::memories_containing_fact(
        &mut tx, agent, &ids, "synthetic",
    ).await?;
    assert_eq!(matches, std::collections::BTreeSet::from([ids[0], ids[1]]));
    let id = ids[0];
    assert_eq!(
        fetch(&mut tx, agent, id).await,
        Err(InferenceError::Forbidden)
    );
    assert!(matching(&mut tx, agent, "", 0, 10).await?.is_empty());

    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
        VALUES ('contact','Contact','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active)
         SELECT id,$1,true FROM public.services WHERE code='contact' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
        VALUES ($1,'services.management_scope','all')",
    )
    .bind(connection)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE public.memory_items SET metadata=metadata||'{\"private_note\":\"not projected\"}'::jsonb
                WHERE id=$1")
        .bind(id).execute(&mut *tx).await?;
    // Even an all-directories management connection cannot extend file scope.
    assert_eq!(
        fetch(&mut tx, agent, ids[2]).await,
        Err(InferenceError::Forbidden)
    );
    let first = fetch(&mut tx, agent, id).await?;
    let uri = format!("galaris://contact/{id}");
    for tool in ["file_info", "file_read"] {
        let response = crate::app::file_share::resource_directory::read(
            &mut tx,
            agent,
            tool,
            json!({"uri":uri}).as_object().unwrap().clone(),
        )
        .await?;
        assert_eq!(response["uri"], uri);
        assert_eq!(response["etag"], first["etag"]);
        if tool == "file_read" {
            let body: serde_json::Value =
                serde_json::from_str(response["content"].as_str().unwrap())?;
            assert_eq!(body, first);
        }
    }
    assert_eq!(first["memory_item_id"], json!(id));
    assert_eq!(first["display_name"], "Synthetic Alpha");
    assert!(
        first["etag"]
            .as_str()
            .is_some_and(|tag| tag.starts_with('"') && tag.ends_with('"') && tag.len() == 66)
    );
    assert!(!first.to_string().contains("not projected"));
    assert!(first.get("metadata").is_none() && first.get("content").is_none());
    let page = matching(&mut tx, agent, "Synthetic", 0, 501).await?;
    assert_eq!(page.len(), 2);
    assert_eq!(page[0], first);
    assert_eq!(
        matching(&mut tx, agent, "Synthetic", 1, 1).await?,
        page[1..]
    );
    assert_eq!(
        matching(&mut tx, agent, "alpha@example.org", 0, 1).await?,
        page[..1]
    );
    sqlx::query(
        "UPDATE public.memory_contact_identities SET external_id='revised@example.org'
                WHERE contact_item_id=$1 AND namespace='mail'",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    assert_ne!(fetch(&mut tx, agent, id).await?["etag"], first["etag"]);
    sqlx::query("UPDATE public.memory_items SET deleted_at=now() WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        fetch(&mut tx, agent, id).await,
        Err(InferenceError::Forbidden)
    );
    assert_eq!(matching(&mut tx, agent, "", 0, 10).await?, page[1..]);

    let remaining = ids[1];
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
          VALUES ($1,'contact_get',true,'ask'),($1,'contact_list',false,'disabled')
          ON CONFLICT(connection_id,capability_kind,function_name) DO UPDATE
          SET enabled=excluded.enabled,state=excluded.state",
    )
    .bind(connection)
    .execute(&mut *tx)
    .await?;
    assert_eq!(
        fetch(&mut tx, agent, remaining).await,
        Err(InferenceError::Forbidden)
    );
    assert!(matching(&mut tx, agent, "", 0, 10).await?.is_empty());
    sqlx::query("DELETE FROM public.connection_function_state WHERE connection_id=$1")
        .bind(connection)
        .execute(&mut *tx)
        .await?;
    assert_eq!(fetch(&mut tx, agent, remaining).await?, page[1]);
    // A title spanning a full page must not hide another contact with the
    // same title. Check the look-ahead row and the private capture scan.
    sqlx::query(
        "INSERT INTO public.memory_items
           (id,owner_agent_id,resource_id,title,content_hash,read_only,source_managed,
            managed_source_kind,managed_source_ref)
         SELECT gen_random_uuid(),$1,gen_random_uuid()::text,'Duplicate title',repeat('0',64),
                true,true,'messenger_contact',gen_random_uuid()::text
         FROM generate_series(1,502)",
    ).bind(agent).execute(&mut *tx).await?;
    let full = matching(&mut tx, agent, "Duplicate title", 0, 502).await?;
    assert_eq!(full.len(), 502);
    assert_eq!(
        matching(&mut tx, agent, "Duplicate title", 500, 2).await?,
        full[500..]
    );
    let mut scan = crate::app::contact::directory::scan(agent);
    let mut seen = std::collections::BTreeSet::new();
    while let Some(cards) = scan.next(&mut tx).await? {
        for card in cards {
            assert!(seen.insert(card.memory_item_id));
        }
    }
    assert_eq!(seen.len(), 503);
    assert!(seen.contains(&remaining));
    assert!(!seen.contains(&ids[0]) && !seen.contains(&ids[2]));

    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        fetch(&mut tx, agent, remaining).await,
        Err(InferenceError::Forbidden)
    );
    assert!(matching(&mut tx, agent, "", 0, 10).await?.is_empty());
    tx.rollback().await?;
    Ok(())
}
