use chrono::{DateTime, TimeDelta, TimeZone};
use chrono_tz::Tz;

use super::{library_state::seed_reader, media_sources::assert_hits, *};

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_browse_counts_calendar_ranges_before_offset_and_keeps_context()
-> TestResult<()> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, owner, email) = seed_agent(&mut tx).await?;
    let (foreign, _, _) = seed_agent(&mut tx).await?;
    let role = seed_reader(&mut tx, owner, &["MEMORY_ACCESS"]).await?;
    let initial_hours: Option<String> = sqlx::query_scalar(
        "SELECT value FROM public.params WHERE name='MEMORY_TEMPORAL_LOOKAHEAD_HOURS'",
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("UPDATE public.params SET value='2' WHERE name='MEMORY_TEMPORAL_LOOKAHEAD_HOURS'")
        .execute(&mut *tx)
        .await?;
    let topic = seed_memory(&mut tx, agent).await?;
    for (owner, title, anchor, in_topic, recency) in [
        (agent, "A ordinary", None, true, 14),
        (
            agent,
            "B later appointment",
            Some(json!({"hour":11,"minute":10})),
            true,
            12,
        ),
        (
            agent,
            "C earlier appointment",
            Some(json!({"weekday":4,"hour":10,"minute":30})),
            true,
            11,
        ),
        (
            agent,
            "D beyond the window",
            Some(json!({"hour":11,"minute":11})),
            true,
            10,
        ),
        (
            agent,
            "E other topic",
            Some(json!({"hour":10,"minute":20})),
            false,
            9,
        ),
        (
            foreign,
            "0 foreign",
            Some(json!({"hour":10,"minute":25})),
            true,
            8,
        ),
        (
            agent,
            "F expired",
            Some(json!({"hour":10,"minute":26})),
            true,
            7,
        ),
    ] {
        let id = seed_memory(&mut tx, owner).await?;
        let keywords = if anchor.is_none() {
            json!(["range-fixture"])
        } else {
            json!([])
        };
        sqlx::query(
            "UPDATE public.memory_items SET title=$2,temporal=$3,keywords=$4,
                last_accessed_at=to_timestamp($5),
                valid_until=CASE WHEN $2='F expired' THEN '2000-01-01'::timestamptz ELSE NULL END
             WHERE id=$1",
        )
        .bind(id)
        .bind(title)
        .bind(anchor)
        .bind(keywords)
        .bind(f64::from(recency))
        .execute(&mut *tx)
        .await?;
        if in_topic {
            sqlx::query(
                "INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type)
                 VALUES(gen_random_uuid(),$1,$2,'topic_contains')",
            )
            .bind(topic)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")?;
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await?;
    let token = encode(
        &Header::default(),
        &json!({"sub":email,"user_id":owner,"role_id":role,"exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
    )?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/api/memory/browse", listener.local_addr()?);
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::app::memory::routes().with_state(state)).await
    });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let zone = std::env::var("TZ")
        .ok()
        .and_then(|zone| zone.trim().parse::<Tz>().ok())
        .unwrap_or(chrono_tz::UTC);
    let local = |hour, minute, second| {
        zone.with_ymd_and_hms(2027, 1, 7, hour, minute, second)
            .single()
            .unwrap()
            .with_timezone(&Utc)
    };
    let start = local(9, 10, 17);
    let end = start + TimeDelta::hours(2);
    let request = json!({"agent_id":agent,"query":"","hybrid":false,
        "topic_item_id":topic,"keyword":"range-fixture","exclude_temporal":true,
        "temporal":{"target_at":start},"sort_by":"title","sort_desc":false,"limit":1});
    let send = |body: Value| {
        client
            .post(&endpoint)
            .bearer_auth(&token)
            .json(&body)
            .send()
    };
    for (offset, title, instant) in [
        (0, "A ordinary", None),
        (1, "B later appointment", Some(local(11, 10, 0))),
        (2, "C earlier appointment", Some(local(10, 30, 0))),
    ] {
        let mut page_request = request.clone();
        page_request["offset"] = json!(offset);
        let page: Value = send(page_request).await?.error_for_status()?.json().await?;
        assert_hits(&page, 3, &[title], offset != 2);
        assert_eq!(
            serde_json::from_value::<DateTime<Utc>>(page["temporal_window"]["start"].clone())?,
            start
        );
        assert_eq!(
            serde_json::from_value::<DateTime<Utc>>(page["temporal_window"]["end"].clone())?,
            end
        );
        let matched = serde_json::from_value::<Option<DateTime<Utc>>>(
            page["hits"][0]["temporal_match_at"].clone(),
        )?;
        assert_eq!(matched, instant);
    }
    let mut defaults = request.clone();
    defaults["sort_by"] = Value::Null;
    defaults["limit"] = json!(3);
    let page: Value = send(defaults).await?.error_for_status()?.json().await?;
    assert_hits(
        &page,
        3,
        &["B later appointment", "C earlier appointment", "A ordinary"],
        false,
    );

    let mut beyond = request.clone();
    beyond["offset"] = json!(10);
    let empty: Value = send(beyond).await?.error_for_status()?.json().await?;
    assert_hits(&empty, 3, &[], false);
    let mut hybrid = request;
    hybrid["hybrid"] = json!(true);
    hybrid["temporal"]["lookahead_hours"] = json!(2);
    let range: Value = send(hybrid).await?.error_for_status()?.json().await?;
    assert!(range["hits"].is_array());
    assert_ne!(
        range["temporal_window"]["start"],
        range["temporal_window"]["end"]
    );
    sqlx::query("UPDATE public.params SET value=$1 WHERE name='MEMORY_TEMPORAL_LOOKAHEAD_HOURS'")
        .bind(initial_hours)
        .execute(&pool)
        .await?;
    server.abort();
    Ok(())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_upcoming_filters_before_paging_and_rechecks_distinct_conflicts()
-> TestResult<()> {
    use crate::app::memory::upcoming::call;

    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, _, _) = seed_agent(&mut tx).await?;
    let (foreign, _, _) = seed_agent(&mut tx).await?;
    let anchor = seed_memory(&mut tx, agent).await?;
    let topic = seed_memory(&mut tx, agent).await?;
    let private = seed_memory(&mut tx, foreign).await?;
    sqlx::query("UPDATE public.params SET value='2' WHERE name='MEMORY_TEMPORAL_LOOKAHEAD_HOURS'")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE public.memory_items SET temporal='{\"minute\":15}',
            metadata=CASE WHEN id=$2 THEN '{\"memory_role\":\"topic\"}'::jsonb ELSE metadata END
         WHERE id IN ($1,$2,$3)",
    )
    .bind(anchor)
    .bind(topic)
    .bind(private)
    .execute(&mut *tx)
    .await?;

    let first = seed_memory(&mut tx, agent).await?;
    let second = seed_memory(&mut tx, agent).await?;
    let third = seed_memory(&mut tx, agent).await?;
    let fourth = seed_memory(&mut tx, agent).await?;
    sqlx::query(
        "INSERT INTO public.memory_sources(id,item_id,source_kind,source_ref,created_at)
         SELECT gen_random_uuid(),$1,'synthetic','source-'||n,now()+n*interval '1 second'
         FROM generate_series(1,4) AS n",
    )
    .bind(fourth)
    .execute(&mut *tx)
    .await?;
    // Both directions describe the same conflict. Only visible memories count.
    let mut edges = [(); 7].map(|_| Uuid::new_v4());
    edges.sort();
    for (edge, (source, target)) in edges.into_iter().zip([
        (anchor, topic),
        (anchor, private),
        (anchor, first),
        (first, anchor),
        (anchor, second),
        (third, anchor),
        (anchor, fourth),
    ]) {
        sqlx::query(
            "INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type)
             VALUES($1,$2,$3,'contradicts')",
        )
        .bind(edge)
        .bind(source)
        .bind(target)
        .execute(&mut *tx)
        .await?;
    }

    let master = std::env::var("ENCRYPTION_MASTER_KEY")?;
    let key = Encryption::from_master_key(Some(&master), false).unwrap();
    let args = json!({"limit":1});
    let receipt = call(&mut tx, &key, agent, None, args.clone(), None)
        .await
        .unwrap();
    let page: Value = serde_json::from_str(receipt.as_str().unwrap())?;
    assert_eq!(page["has_more"], false);
    assert!(page["next_offset"].is_null());
    assert_eq!(page["items"][0]["item"]["id"], json!(anchor));
    let conflicts = |page: &Value| {
        page["items"][0]["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["uri"].clone())
            .collect::<Vec<_>>()
    };
    let uri = |id| Value::String(format!("memory://{id}"));
    assert_eq!(conflicts(&page), [uri(first), uri(second), uri(third), uri(fourth)]);
    assert_eq!(
        page["items"][0]["conflicts"][3]["source_refs"],
        json!(["source-1", "source-2", "source-3", "source-4"])
    );
    use crate::app::memory::upcoming::authorize_observation;
    sqlx::query("UPDATE public.memory_items SET title='Updated' WHERE id=$1")
        .bind(anchor).execute(&mut *tx).await?;
    authorize_observation(&mut tx, &key, agent, None, &receipt).await.unwrap();

    sqlx::query("UPDATE public.memory_items SET valid_until='2000-01-01' WHERE id=$1")
        .bind(second)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(
        authorize_observation(&mut tx, &key, agent, None, &receipt).await,
        Err(crate::app::inference::contracts::InferenceError::Forbidden)
    ));
    let replay = call(&mut tx, &key, agent, None, args.clone(), Some(&receipt))
        .await
        .unwrap();
    let refreshed: Value = serde_json::from_str(replay.as_str().unwrap())?;
    assert_eq!(refreshed["calculated_at"], page["calculated_at"]);
    assert_eq!(conflicts(&refreshed), [uri(first), uri(third), uri(fourth)]);

    let contact = seed_memory(&mut tx, agent).await?;
    let other = seed_memory(&mut tx, agent).await?;
    for (owner, item) in [(contact, anchor), (other, first), (other, fourth)] {
        sqlx::query("INSERT INTO public.memory_contact_items(id,owner_agent_id,contact_item_id,item_id,source_kind,source_ref)
            VALUES(gen_random_uuid(),$1,$2,$3,'synthetic',$3::uuid::text)")
            .bind(agent).bind(owner).bind(item).execute(&mut *tx).await?;
    }
    for scope in [None, Some(other), Some(contact)] {
        let result = call(&mut tx, &key, agent, scope, args.clone(), Some(&receipt))
            .await
            .unwrap();
        let scoped: Value = serde_json::from_str(result.as_str().unwrap())?;
        if scope == Some(contact) {
            assert_eq!(scoped["items"][0]["item"]["id"], json!(anchor));
            assert_eq!(conflicts(&scoped), [uri(third)]);
        } else {
            assert_eq!(scoped["items"], json!([]));
        }
    }
    tx.rollback().await?;
    Ok(())
}
