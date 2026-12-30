use super::*;
use crate::{
    app::memory::router::tests::seed_agent,
    core::{database, settings::Settings},
};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_memory_file_search_limits_recall_to_owned_independent_items()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, user, _) = seed_agent(&mut tx).await?;
    let (other, peer, _) = seed_agent(&mut tx).await?;
    let role: i32 =
        sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
            .bind(format!("memory-{}", Uuid::new_v4().simple()))
            .fetch_one(&mut *tx)
            .await?;
    sqlx::query(
        "INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)",
    )
    .bind(user)
    .bind(role)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='MEMORY_ACCESS'")
        .bind(role).execute(&mut *tx).await?;
    let own = Uuid::new_v4();
    let scoped = Uuid::new_v4();
    let managed = Uuid::new_v4();
    let foreign = Uuid::new_v4();
    for id in [own, scoped, managed, foreign] {
        sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,search_text,content_hash,
            source_managed,read_only,managed_source_kind,managed_source_ref)
            VALUES($1,$2,$1::uuid::text,'Sample note',repeat('sample ',180)||'quartzpetal',repeat('0',64),
            $3,$3,CASE WHEN $3 THEN 'messenger_contact' END,CASE WHEN $3 THEN $1::uuid::text END)")
            .bind(id).bind(if id==foreign {other}else{agent}).bind(id==managed).execute(&mut *tx).await?;
    }
    sqlx::query("INSERT INTO public.memory_contact_items(id,owner_agent_id,contact_item_id,item_id,source_kind,source_ref)
        VALUES(gen_random_uuid(),$1,$2,$3,'synthetic','test')")
        .bind(agent).bind(managed).bind(scoped).execute(&mut *tx).await?;
    let mut console = tx.begin().await?;
    sqlx::query("UPDATE public.memory_items SET content='Private body' WHERE id=ANY($1)")
        .bind(&[own, scoped, managed, foreign][..])
        .execute(&mut *console)
        .await?;
    let page = browse_files(&mut console, agent, None, "sample", 0, 10).await?;
    assert_eq!(page.len(), 1);
    assert_eq!(page[0]["id"], json!(own));
    assert!(page[0]["content"].is_null());
    for id in [own, scoped, managed, foreign] {
        let detail = browse_files(&mut console, agent, Some(&id.to_string()), "", 0, 1).await?;
        if id == own {
            assert_eq!(detail[0]["content"], "Private body");
        } else {
            assert!(detail.is_empty());
        }
    }
    console.rollback().await?;
    let request = json!({"uri":"memory://","query":"quartzpetal","mode":"name"});
    let caps = &["search", "read"];
    assert_eq!(
        file_search(&mut tx, agent, user, None, &request, &["search"]).await,
        Err(DENIED)
    );
    assert_eq!(
        file_search(&mut tx, agent, peer, None, &request, caps).await,
        Err(DENIED)
    );
    assert!(!file_search_allowed(&mut tx, other, user, None).await?);
    let result: Value =
        serde_json::from_str(&file_search(&mut tx, agent, user, None, &request, caps).await?)?;
    assert_eq!(result["hits"].as_array().unwrap().len(), 1);
    assert_eq!(
        result["hits"][0]["resource"]["uri"],
        format!("memory://{own}")
    );
    assert!(
        result["hits"][0]["excerpt"]
            .as_str()
            .unwrap()
            .contains("quartzpetal")
    );
    assert_eq!(result["truncated"], false);
    assert_eq!(result["degraded"], true);
    let mut changed = tx.begin().await?;
    sqlx::query("UPDATE public.memory_items SET search_text='Updated' WHERE id=$1")
        .bind(own).execute(&mut *changed).await?;
    authorize_files(&mut changed, agent, user, FileOrigin::Personal, "memory://", &result).await?;
    sqlx::query("UPDATE public.memory_items SET deleted_at=now() WHERE id=$1")
        .bind(own).execute(&mut *changed).await?;
    assert_eq!(authorize_files(&mut changed, agent, user, FileOrigin::Personal, "memory://", &result).await, Err(DENIED));
    changed.rollback().await?;
    for id in [scoped, managed, foreign] {
        let request = json!({"uri":"memory://","query":format!("memory://{id}")});
        let result: Value = serde_json::from_str(
            &file_search(&mut tx, agent, user, None, &request, caps).await?,
        )?;
        assert_eq!(result["hits"], json!([]));
    }
    let work = Uuid::new_v4();
    sqlx::query("INSERT INTO public.work(id,label,agent_id,requester_user_id,ai,cost) VALUES($1,'Synthetic search',$2,$3,false,0)")
        .bind(work).bind(agent).bind(user).execute(&mut *tx).await?;
    assert!(file_search_allowed(&mut tx, agent, user, Some(work)).await?);
    let invalid = json!({"uri":"memory://","query":""});
    assert_eq!(
        file_search(&mut tx, agent, user, Some(work), &invalid, caps).await,
        Err(INVALID)
    );
    let mut delegated = tx.begin().await?;
    sqlx::query("UPDATE public.work SET requester_user_id=NULL,requester_agent_id=$2 WHERE id=$1")
        .bind(work)
        .bind(other)
        .execute(&mut *delegated)
        .await?;
    for input in [&invalid, &request] {
        assert_eq!(
            file_search(&mut delegated, agent, user, Some(work), input, caps).await,
            Err(DENIED)
        );
    }
    delegated.rollback().await?;
    let mut probe = tx.begin().await?;
    let twin = Uuid::new_v4();
    sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,search_text,content_hash)
        SELECT $2,owner_agent_id,$2::uuid::text,title,search_text,repeat('1',64)
        FROM public.memory_items WHERE id=$1")
        .bind(own).bind(twin).execute(&mut *probe).await?;
    let before: Value = serde_json::from_str(
        &file_search(&mut probe, agent, user, Some(work), &request, caps).await?,
    )?;
    let first = &before["hits"][0]["resource"]["uri"];
    let second = &before["hits"][1]["resource"]["uri"];
    let promote = if *first == format!("memory://{own}") {
        twin
    } else {
        own
    };
    assert_eq!(*second, format!("memory://{promote}"));
    let topic = Uuid::new_v4();
    sqlx::query("INSERT INTO public.topics(id,title,created_by) VALUES($1,'Botany',$2)")
        .bind(topic)
        .bind(user)
        .execute(&mut *probe)
        .await?;
    use crate::app::memory::topic_projection::{TopicProjection, sync_topic_projection};
    let projection = sync_topic_projection(
        &mut probe,
        TopicProjection {
            author: user,
            topic,
            current: None,
            title: "Botany",
            html: "<p>Botany</p>",
            search_text: "Botany",
            keywords: &[],
            language: "en",
        },
    )
    .await
    .ok()
    .unwrap();
    sqlx::query("UPDATE public.topics SET memory_item_id=$2 WHERE id=$1")
        .bind(topic)
        .bind(projection)
        .execute(&mut *probe)
        .await?;
    sqlx::query("UPDATE public.work SET topic_id=$2 WHERE id=$1")
        .bind(work)
        .bind(topic)
        .execute(&mut *probe)
        .await?;
    sqlx::query("INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,suggested)
        VALUES(gen_random_uuid(),$1,$2,'topic_contains',false)")
        .bind(projection).bind(promote).execute(&mut *probe).await?;
    let after: Value = serde_json::from_str(
        &file_search(&mut probe, agent, user, Some(work), &request, caps).await?,
    )?;
    assert_eq!(&after["hits"][0]["resource"]["uri"], second);
    assert_eq!(&after["hits"][1]["resource"]["uri"], first);
    sqlx::query("UPDATE public.topics SET deleted_at=now() WHERE id=$1")
        .bind(topic)
        .execute(&mut *probe)
        .await?;
    let reverted: Value = serde_json::from_str(
        &file_search(&mut probe, agent, user, Some(work), &request, caps).await?,
    )?;
    assert_eq!(&reverted["hits"][0]["resource"]["uri"], first);
    probe.rollback().await?;
    sqlx::query(
        "INSERT INTO public.memory_contact_identities
        (id,owner_agent_id,contact_item_id,identity_kind,namespace,external_id,galaris_user_id)
        VALUES(gen_random_uuid(),$1,$2,'galaris_user','galaris',$3::integer::text,$3)",
    )
    .bind(agent)
    .bind(managed)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE public.work SET contact_memory_item_id=$2 WHERE id=$1")
        .bind(work)
        .bind(managed)
        .execute(&mut *tx)
        .await?;
    let body = "<p>A private preference.</p>";
    sqlx::query(
        "UPDATE public.memory_items SET media_type='text/html',content_profile_version=1,
        content=$2,content_hash=encode(sha256(convert_to($2,'UTF8')),'hex') WHERE id=$1",
    )
    .bind(scoped)
    .bind(body)
    .execute(&mut *tx)
    .await?;
    let matched: Value = serde_json::from_str(
        &file_search(&mut tx, agent, user, Some(work), &request, caps).await?,
    )?;
    assert_eq!(matched["hits"].as_array().unwrap().len(), 2);
    let uri = json!({"uri":format!("memory://{scoped}")});
    assert_eq!(
        read_file(&mut tx, user, agent, None, "file_read", uri.clone(), false).await,
        Err(DENIED)
    );
    let read = read_file(
        &mut tx,
        user,
        agent,
        Some(work),
        "file_read",
        uri.clone(),
        false,
    )
    .await?;
    assert!(read.to_string().contains("A private preference."));
    // Historical notes can carry HTML without an editorial block profile.
    // The ACL remains the same for metadata, character pages and receipt checks.
    let mut legacy = tx.begin().await?;
    let old_body = format!("{}💬end", "x".repeat(8_000_001));
    sqlx::query("UPDATE public.memory_items SET media_type='text/html',content_profile_version=NULL,
            content=$2,content_hash=encode(sha256(convert_to($2,'UTF8')),'hex'),
            content_type='binary',metadata=metadata||'{\"memory_role\":\"topic\"}'::jsonb WHERE id=$1")
        .bind(scoped).bind(&old_body).execute(&mut *legacy).await?;
    let info = read_file(
        &mut legacy,
        user,
        agent,
        Some(work),
        "file_info",
        uri.clone(),
        false,
    )
    .await?;
    assert_eq!(info["size"], old_body.len());
    assert_eq!(info["metadata"]["offset_unit"], "character");
    let page = read_file(
        &mut legacy,
        user,
        agent,
        Some(work),
        "file_read",
        json!({"uri":uri["uri"],"offset":8_000_001,"max_chars":2}),
        false,
    )
    .await?;
    assert_eq!(page["content"], "💬e");
    assert_eq!(page["next_offset"], 8_000_003);
    authorize_files(
        &mut legacy,
        agent,
        user,
        FileOrigin::from(Some(work)),
        uri["uri"].as_str().unwrap(),
        &page,
    )
    .await?;
    assert_eq!(
        read_file(
            &mut legacy,
            user,
            agent,
            None,
            "file_read",
            uri.clone(),
            false
        )
        .await,
        Err(DENIED)
    );
    legacy.rollback().await?;
    assert_eq!(
        search_options(&json!({
            "query":"term","cursor":"index:100001","max_results":501
        }))?,
        ("name", "term", 100001, 501)
    );
    sqlx::query("DELETE FROM public.memory_contact_identities WHERE contact_item_id=$1")
        .bind(managed)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        read_file(&mut tx, user, agent, Some(work), "file_read", uri, false).await,
        Err(DENIED)
    );
    assert_eq!(
        file_search(&mut tx, agent, user, Some(work), &request, caps).await,
        Err(DENIED)
    );
    sqlx::query("UPDATE public.work SET requester_user_id=$2 WHERE id=$1")
        .bind(work)
        .bind(peer)
        .execute(&mut *tx)
        .await?;
    assert!(!file_search_allowed(&mut tx, agent, user, Some(work)).await?);
    for input in [&invalid, &request] {
        assert_eq!(
            file_search(&mut tx, agent, user, Some(work), input, caps).await,
            Err(DENIED)
        );
    }
    sqlx::query(
        "UPDATE public.memory_items SET valid_until=now()-interval '1 hour' WHERE id=$1",
    )
    .bind(own)
    .execute(&mut *tx)
    .await?;
    let exact = json!({"uri":"memory://","query":format!("memory://{own}")});
    let result: Value =
        serde_json::from_str(&file_search(&mut tx, agent, user, None, &exact, caps).await?)?;
    assert_eq!(result["hits"], json!([]));
    assert!(sqlx::query_scalar::<_,bool>("SELECT access_count=0 AND last_accessed_at IS NULL
        AND NOT EXISTS(SELECT FROM public.memory_usages WHERE item_id=$1) FROM public.memory_items WHERE id=$1")
        .bind(own).fetch_one(&mut *tx).await?);
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
        .bind(role)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        file_search(&mut tx, agent, user, None, &request, caps).await,
        Err(DENIED)
    );
    tx.rollback().await?;
    Ok(())
}
