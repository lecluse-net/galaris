use super::*;
use graph_roots::tests::fixture;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_graph_expand_http() -> Result<(), Box<dyn std::error::Error>> {
    let f = fixture().await?;
    let agent = f.agent;
    let [focus, first, second, hidden, context, foreign] = std::array::from_fn(|_| Uuid::new_v4());
    let mut links = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    links.sort();
    let mut tx = f.pool.begin().await?;
    // One transaction keeps activity timestamps equal so the edge identifier breaks ties.
    for (id, owner) in [
        (focus, agent),
        (first, agent),
        (second, agent),
        (hidden, f.peer),
    ] {
        sqlx::query(
            "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash)
                     VALUES($1,$2,$1::uuid::text,'Sample note',repeat('0',64))",
        )
        .bind(id)
        .bind(owner)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,suggested)
        VALUES ($1,$4,$5,'parent_of',false),($2,$5,$4,'mentions',false),
               ($3,$4,$6,'parent_of',false),(gen_random_uuid(),$4,$7,'parent_of',false),
               (gen_random_uuid(),$6,$4,'parent_of',true)",
    )
    .bind(links[0])
    .bind(links[1])
    .bind(links[2])
    .bind(focus)
    .bind(first)
    .bind(second)
    .bind(hidden)
    .execute(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO public.memory_context_nodes(id,owner_agent_id,context_kind,context_key,title)
                 VALUES($1,$2,'conversation','expand','Fixture'),($3,$4,'conversation','expand','Other')")
        .bind(context).bind(agent).bind(foreign).bind(f.peer).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.memory_context_edges(id,context_node_id,item_id)
                 VALUES(gen_random_uuid(),$1,$2),(gen_random_uuid(),$1,$3),
                       (gen_random_uuid(),$1,$4),(gen_random_uuid(),$5,$2)",
    )
    .bind(context)
    .bind(focus)
    .bind(first)
    .bind(hidden)
    .bind(foreign)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let post = |body: Value| {
        f.client
            .post(format!("{}/expand", f.url))
            .bearer_auth(&f.token)
            .json(&body)
    };
    let read = async |body: Value| {
        post(body)
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await
    };
    let mut request = json!({"agent_id":agent,"item_id":focus,"limit":1,"children_only":true});
    let page = read(request.clone()).await?;
    assert_eq!(page["nodes"][0]["id"], json!(focus));
    assert_eq!(page["nodes"][0]["children_count"], 2);
    assert_eq!(page["nodes"][1]["id"], json!(first));
    assert_eq!(page["edges"].as_array().unwrap().len(), 1);
    assert_eq!(page["next_cursor"]["id"], json!(links[0]));
    assert_eq!(page["next_cursor"]["role_rank"], 3);
    request["cursor"] = page["next_cursor"].clone();
    let last = read(request.clone()).await?;
    assert_eq!(last["nodes"][1]["id"], json!(second));
    assert_eq!(last["has_more"], false);
    assert!(last["next_cursor"].is_null());
    let leaf = read(json!({"agent_id":agent,"item_id":second,"children_only":true})).await?;
    assert_eq!(leaf["nodes"][0]["children_count"], 0);
    assert_eq!(leaf["edges"], json!([]));
    request["cursor"]["role_rank"] = Value::Null;
    assert_eq!(
        post(request).send().await?.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let page = read(json!({"agent_id":agent,"item_id":focus,"known_item_ids":[second]})).await?;
    assert_eq!(page["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(page["nodes"][0]["id"], json!(first));
    assert_eq!(page["nodes"][1]["id"], json!(context));
    assert_eq!(page["edges"].as_array().unwrap().len(), 3);
    assert_eq!(page["edges"][1]["source_item_id"], json!(first));
    let known =
        read(json!({"agent_id":agent,"item_id":focus,"known_item_ids":[first,second,context]}))
            .await?;
    assert_eq!(known["nodes"], json!([]));
    assert_eq!(known["edges"], json!([]));

    let mut request = json!({"agent_id":agent,"item_id":context,"limit":1});
    let page = read(request.clone()).await?;
    assert_eq!(page["edges"][0]["source_item_id"], json!(context));
    assert_eq!(page["next_cursor"]["id"], page["edges"][0]["id"]);
    request["cursor"] = page["next_cursor"].clone();
    let last = read(request).await?;
    assert_eq!(last["has_more"], false);
    let seen = [
        last["nodes"][0]["id"].clone(),
        page["nodes"][0]["id"].clone(),
    ];
    assert!(seen.contains(&json!(focus)) && seen.contains(&json!(first)));
    let empty = read(json!({"agent_id":agent,"item_id":context,"children_only":true})).await?;
    assert_eq!(empty["nodes"], json!([]));
    for denied in [
        json!({"agent_id":agent,"item_id":hidden}),
        json!({"agent_id":agent,"item_id":foreign}),
        json!({"agent_id":f.peer,"item_id":hidden}),
        json!({"agent_id":agent,"item_id":focus,"query":"unmatched-term"}),
    ] {
        assert_eq!(post(denied).send().await?.status(), StatusCode::NOT_FOUND);
    }
    f.server.abort();
    Ok(())
}
