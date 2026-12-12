use super::*;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_memory_forget_guards_private_revisions_and_replay()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (claim, lease_token) = seed_work(&mut tx, WorkDriver::Internal).await?;
    let agent = claim.agent_id;
    let ctx = Context::Work { claim, lease_token };
    without_inherited_skills(&mut tx, &ctx, agent).await?;
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema,can_disable)
        VALUES ('memory','Memory','','{}',false) ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    let account: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active)
        SELECT $1,id,true FROM public.services WHERE code='memory' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content,content_hash,deletion_protected)
        VALUES ($1,$2,'test-head','Private reminder','Head','hash',true)")
        .bind(id).bind(agent).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.memory_revisions(id,item_id,revision,provider_code,resource_id,content,content_hash,
        content_type,media_type,title) VALUES (gen_random_uuid(),$1,1,'native','test-version','Past','old','text','text/html','Past reminder')")
        .bind(id).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.memory_sources(id,item_id,source_kind,source_ref,excerpt)
        VALUES(gen_random_uuid(),$1,'agent','agent:manual','Reminder')",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    let catalogue = catalogue(&mut tx, &ctx).await?;
    let definition = catalogue
        .iter()
        .find(|def| def.name == "memory_forget")
        .unwrap();
    let binding = &definition.binding;
    let call = || EffectCall {
        operation_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        tool_call_id: "forget".into(),
        tool_name: "memory_forget".into(),
        arguments: json!({"memory_id":id}).as_object().unwrap().clone(),
        policy: definition.policy,
    };
    let remember = catalogue
        .iter()
        .find(|def| def.name == "memory_remember")
        .unwrap();
    let record = |input: Value| EffectCall {
        tool_name: "memory_remember".into(),
        arguments: input.as_object().unwrap().clone(),
        policy: remember.policy,
        ..call()
    };
    let mut ids = Vec::new();
    for (input, status) in [
        (
            json!({"fact":{"predicate":"preferred","value":"demo@example.org"}}),
            "rejected",
        ),
        (
            json!({"fact":{"predicate":"preferred","value":false}}),
            "accepted",
        ),
        (
            json!({"fact":{"predicate":"preferred","value":false}}),
            "accepted",
        ),
        (
            json!({"fact":{"predicate":"preferred","value":"false"}}),
            "accepted",
        ),
    ] {
        let add = record(input);
        let Outcome::Completed(value) = invoke(&mut tx, &ctx, &remember.binding, &add).await?
        else {
            panic!("Expected an acquisition receipt")
        };
        verify_receipt(&mut tx, &ctx, &remember.binding, &add, &value).await?;
        let result = serde_json::from_str::<Value>(value.as_str().unwrap())?;
        assert_eq!(result["status"], status);
        if status == "accepted" {
            assert_eq!(result["work_associated"], true);
            assert_eq!(result["created"], ids.len() != 1);
            ids.push(result["memory_id"].clone());
        } else {
            assert_eq!(result["rejection_reason"], "contact_coordinates");
        }
    }
    assert_eq!(ids[0], ids[1]);
    assert_ne!(ids[0], ids[2]);
    let contact = Uuid::new_v4();
    sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash,
          source_managed,managed_source_kind,managed_source_ref,read_only,deletion_protected)
          VALUES($1,$2,'test-contact','demo@example.org','synthetic',true,'messenger_contact',$3,true,true)")
        .bind(contact).bind(agent).bind(format!("contact:{contact}")).execute(&mut *tx).await?;
    let contact_fact = record(json!({"fact":{"subject_ref":format!("memory://{contact}"),
        "predicate":"preferred_day","value":"friday"},"temporal":{"weekday":5}}));
    let Outcome::Completed(value) = invoke(&mut tx, &ctx, &remember.binding, &contact_fact).await?
    else {
        panic!("Contact fact not accepted")
    };
    verify_receipt(&mut tx, &ctx, &remember.binding, &contact_fact, &value).await?;
    let linked: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.memory_items m
        JOIN public.memory_links l ON l.source_item_id=m.id AND l.relation_type='fact_subject'
        WHERE l.target_item_id=$1 AND m.owner_agent_id=$2 AND m.temporal->>'weekday'='5'
          AND m.content LIKE '%Contact%' AND m.content NOT LIKE '%example.org%')",
    )
    .bind(contact)
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    assert!(linked);
    sqlx::query("UPDATE public.memory_items SET deleted_at=now() WHERE id=$1")
        .bind(contact)
        .execute(&mut *tx)
        .await?;
    assert!(
        verify_receipt(&mut tx, &ctx, &remember.binding, &contact_fact, &value)
            .await
            .is_err()
    );
    let correct = |revision: i32| {
        record(json!({
            "fact":{"predicate":"preferred","value":true},
            "expected_revision":revision,"contradicts_memory_id":ids[0]
        }))
    };
    assert!(matches!(
        invoke(&mut tx, &ctx, &remember.binding, &correct(2)).await?,
        Outcome::Rejected(_)
    ));
    let Outcome::Completed(value) = invoke(&mut tx, &ctx, &remember.binding, &correct(1)).await?
    else {
        panic!()
    };
    let correction = serde_json::from_str::<Value>(value.as_str().unwrap())?;
    assert_eq!(correction["contradiction_linked"], true);
    let original = Uuid::parse_str(ids[0].as_str().unwrap())?;
    let other = Uuid::parse_str(correction["memory_id"].as_str().unwrap())?;
    let claims: (Value, Value) = sqlx::query_as(
        "SELECT a.metadata->'atomic_fact'->'value',b.metadata->'atomic_fact'->'value'
        FROM public.memory_items a JOIN public.memory_links l ON l.source_item_id=a.id
        JOIN public.memory_items b ON b.id=l.target_item_id WHERE a.id=$1 AND b.id=$2
        AND l.relation_type='contradicts' AND a.deleted_at IS NULL AND b.deleted_at IS NULL",
    )
    .bind(original)
    .bind(other)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(claims, (json!(false), json!(true)));
    let mut erase = call();
    erase.arguments.insert("memory_id".into(), ids[0].clone());
    assert!(matches!(
        invoke(&mut tx, &ctx, binding, &erase).await?,
        Outcome::Completed(_)
    ));
    let add = record(json!({"fact":{"predicate":"preferred","value":false}}));
    let Outcome::Completed(value) = invoke(&mut tx, &ctx, &remember.binding, &add).await? else {
        panic!()
    };
    assert_eq!(
        serde_json::from_str::<Value>(value.as_str().unwrap())?["status"],
        "rejected"
    );
    assert!(matches!(
        invoke(&mut tx, &ctx, binding, &call()).await?,
        Outcome::Rejected(_)
    ));
    sqlx::query("UPDATE public.memory_items SET deletion_protected=false WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let request = call();
    let Outcome::Completed(value) = invoke(&mut tx, &ctx, binding, &request).await? else {
        panic!()
    };
    assert_eq!(
        serde_json::from_str::<Value>(value.as_str().unwrap())?,
        json!({"memory_id":id,"resources_deleted":2})
    );
    verify_receipt(&mut tx, &ctx, binding, &request, &value).await?;
    assert!(invoke(&mut tx, &ctx, binding, &request).await.is_err());
    let erased:bool=sqlx::query_scalar("SELECT deleted_at IS NOT NULL AND content='' AND resource_id='forgotten'
        AND NOT EXISTS(SELECT FROM public.memory_revisions WHERE item_id=$1)
        AND NOT EXISTS(SELECT FROM public.memory_sources WHERE item_id=$1)
        AND EXISTS(SELECT FROM public.memory_candidates WHERE target_item_id=$1 AND source_ref='agent:manual'
            AND status='rejected' AND metadata->>'forget_kind'='explicit' AND metadata->>'forgotten_content_hash'='hash')
        FROM public.memory_items WHERE id=$1").bind(id).fetch_one(&mut *tx).await?;
    assert!(erased);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(account)
        .execute(&mut *tx)
        .await?;
    assert!(
        verify_receipt(&mut tx, &ctx, binding, &request, &value)
            .await
            .is_err()
    );
    tx.rollback().await?;
    Ok(())
}

pub(super) async fn document_reference(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    context: &Context,
    agent: i32,
    document: Uuid,
    share: Uuid,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut probe = tx.begin().await?;
    sqlx::query("INSERT INTO public.services(code,label,description,connection_schema,can_disable)
        VALUES ('memory','Memory','','{}',false) ON CONFLICT(code) DO NOTHING")
        .execute(&mut *probe).await?;
    sqlx::query("UPDATE public.documents SET content_profile_version=1,media_type='text/html',content_type='text' WHERE id=$1")
        .bind(document).execute(&mut *probe).await?;
    sqlx::query(
        "INSERT INTO public.connections(agent_id,service_id,active)
        SELECT $1,id,true FROM public.services WHERE code='memory'",
    )
    .bind(agent)
    .execute(&mut *probe)
    .await?;
    let definition = catalogue(&mut probe, context)
        .await?
        .into_iter()
        .find(|def| def.name == "memory_remember")
        .unwrap();
    let action=EffectCall{operation_id:Uuid::new_v4(),turn_id:Uuid::new_v4(),tool_call_id:"document-reference".into(),
        tool_name:"memory_remember".into(),policy:definition.policy,
        arguments:json!({"fact":{"subject_ref":format!("document://{document}"),"predicate":"review_day","value":"friday"}}).as_object().unwrap().clone()};
    let binding = &definition.binding;
    let Outcome::Completed(value) = invoke(&mut probe, context, binding, &action).await? else {
        panic!("Document link not saved")
    };
    verify_receipt(&mut probe, context, binding, &action, &value).await?;
    let linked:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.memory_items m
        JOIN public.memory_links l ON l.source_item_id=m.id AND l.relation_type='fact_subject'
        WHERE l.target_item_id=$1 AND m.owner_agent_id=$2 AND m.content LIKE '%Document%' AND m.content NOT LIKE '%Calendrier%')")
        .bind(document).bind(agent).fetch_one(&mut *probe).await?;
    assert!(linked);
    sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1 AND agent_id=$2")
        .bind(share)
        .bind(agent)
        .execute(&mut *probe)
        .await?;
    assert!(
        verify_receipt(&mut probe, context, binding, &action, &value)
            .await
            .is_err()
    );
    probe.rollback().await?;
    Ok(())
}
