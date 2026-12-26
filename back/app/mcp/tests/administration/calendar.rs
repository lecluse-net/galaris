use super::*;

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
) -> Result<(), sqlx::Error> {
    let list = || modern(client, url, token, "tools/list", json!({}));
    let invoke = |name: &str, args: Value| {
        modern(
            client,
            url,
            token,
            "tools/call",
            json!({"name":name,"arguments":args}),
        )
    };
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema,can_disable)
        VALUES ('calendar','Calendar','','{}',false) ON CONFLICT(code) DO NOTHING",
    )
    .execute(pool)
    .await?;
    let account: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active)
        SELECT $1,id,true FROM public.services WHERE code='calendar'
        ON CONFLICT(agent_id,service_id,singleton_key) DO UPDATE SET active=true RETURNING id",
    )
    .bind(agent)
    .fetch_one(pool)
    .await?;
    let offered = response(list(), StatusCode::OK).await;
    for name in [
        "calendar_list",
        "calendar_events",
        "calendar_is_available",
        "calendar_find_free_slots",
        "calendar_event_get",
        "calendar_actions",
    ] {
        let tool = offered["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .expect(name);
        assert_eq!(tool["annotations"]["readOnlyHint"], true, "{name}");
    }
    let feeds = response(
        invoke("calendar_list", json!({"service_code":"calendar"})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(feeds["result"]["_meta"]["fastmcp"]["wrap_result"], true);
    let feed = &feeds["result"]["structuredContent"]["result"][0];
    assert_eq!(feed["agent_id"], agent);
    assert!(feed.get("connection_id").is_none());
    let mut window = json!({"start":"2030-01-07T09:00:00Z","end":"2030-01-07T11:00:00Z","calendar_ids":[feed["id"]]});
    let available = response(
        invoke("calendar_is_available", window.clone()),
        StatusCode::OK,
    )
    .await;
    assert_eq!(available["result"]["structuredContent"]["available"], true);
    window["duration_minutes"] = json!(30);
    window["timezone_name"] = json!("UTC");
    let mut missing = window.clone();
    missing["calendar_ids"] = json!([]);
    let incomplete = response(invoke("calendar_find_free_slots", missing), StatusCode::OK).await;
    assert_eq!(incomplete["result"]["isError"], true);
    assert_eq!(
        incomplete["result"]["content"][0]["text"],
        crate::app::calendar::mcp::INCOMPLETE
    );
    let slots = response(invoke("calendar_find_free_slots", window), StatusCode::OK).await;
    assert!(
        !slots["result"]["structuredContent"]["result"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let denied = response(
        invoke("calendar_list", json!({"service_code":"unknown-calendar"})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(denied["result"]["isError"], true);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    let revoked = response(invoke("calendar_list", json!({})), StatusCode::OK).await;
    assert_eq!(revoked["result"]["isError"], true);
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema,can_disable)
        VALUES ('memory','Memory','','{}',false) ON CONFLICT(code) DO NOTHING",
    )
    .execute(pool)
    .await?;
    let memory: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active)
        SELECT $1,id,true FROM public.services WHERE code='memory'
        ON CONFLICT(agent_id,service_id,singleton_key) DO UPDATE SET active=true RETURNING id",
    )
    .bind(agent)
    .fetch_one(pool)
    .await?;
    let reminder = Uuid::new_v4();
    sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash,temporal)
        VALUES ($1,$2,'test-date','Private reminder','hash',jsonb_build_object('year',extract(year FROM now())))")
        .bind(reminder).bind(agent).execute(pool).await?;
    let upcoming = response(invoke("memory_upcoming", json!({})), StatusCode::OK).await;
    let page: Value = serde_json::from_str(
        upcoming["result"]["structuredContent"]["result"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(page["items"][0]["item"]["id"], json!(reminder));
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(memory)
        .execute(pool)
        .await?;
    let revoked = response(invoke("memory_upcoming", json!({})), StatusCode::OK).await;
    assert_eq!(revoked["result"]["isError"], true);
    let hidden = response(list(), StatusCode::OK).await;
    assert!(
        !hidden["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "calendar_list" || t["name"] == "memory_upcoming")
    );
    sqlx::query("DELETE FROM public.memory_items WHERE id=$1")
        .bind(reminder)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.calendar_feeds WHERE connection_id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.connections WHERE id=ANY($1)")
        .bind(vec![account, memory])
        .execute(pool)
        .await?;
    Ok(())
}
