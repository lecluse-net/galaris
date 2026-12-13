use super::*;
use crate::app::memory::graph_roots::tests::fixture;

#[test]
fn freshness_uses_written_dates_and_ignores_imports_of_annual_reports() {
    let now = DateTime::parse_from_rfc3339("2026-03-01T04:30:00Z")
        .unwrap()
        .to_utc();
    assert_eq!(dates::freshness("Annual report 2021", now, now), 0.);
    assert_eq!(dates::freshness("Notes for 2021", now, now), 0.);
    assert_eq!(
        dates::freshness("2025-03-01 Minutes", now, now),
        (-1.0_f64).exp()
    );
    assert_eq!(dates::freshness("Meeting notes", now, now), 1.);
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_search_ranks_only_scoped_evidence()
-> Result<(), Box<dyn std::error::Error>> {
    let f = fixture().await?;
    let mut keys = [Uuid::new_v4(), Uuid::new_v4()];
    keys.sort();
    let [a, b] = keys;
    let unrelated = Uuid::new_v4();
    let hidden = Uuid::new_v4();
    let mut tx = f.pool.begin().await?;
    for (id, agent, title) in [
        (a, f.agent, "Rivermark Amber"),
        (b, f.agent, "Rivermark Cedar"),
        (unrelated, f.agent, "Other subject"),
        (hidden, f.peer, "Rivermark Private"),
    ] {
        sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,search_text,content_hash)
            VALUES($1,$2,$1::uuid::text,$3,$3,repeat('0',64))")
            .bind(id).bind(agent).bind(title).execute(&mut *tx).await?;
    }
    sqlx::query(
        "INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type)
        VALUES(gen_random_uuid(),$1,$2,'related_to')",
    )
    .bind(a)
    .bind(hidden)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let search = || async {
        let hits: Value = f
            .client
            .post(f.url.replace("/graph", "/search"))
            .bearer_auth(&f.token)
            .json(&json!({"query":"rivermark","agent_id":f.agent,
                "exclude_source_managed":true,"node_kinds":["memory"]}))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let expected = hits
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| hit["id"].clone())
            .collect::<Vec<_>>();
        let page: Value = f
            .client
            .post(f.url.replace("/graph", "/browse"))
            .bearer_auth(&f.token)
            .json(
                &json!({"query":"rivermark","agent_id":f.agent, "hybrid":true,
                "exclude_source_managed":true,"node_kinds":["memory"]}),
            )
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        assert_eq!(page["total"], expected.len());
        let actual: Vec<_> = page["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| hit["item"]["id"].clone())
            .collect();
        assert_eq!(actual, expected);
        Ok::<_, reqwest::Error>(expected)
    };
    // A hidden neighbor cannot break a tie. A readable one can, even
    // though its own text does not qualify as an answer to this query.
    assert_eq!(search().await?, vec![json!(b), json!(a)]);
    sqlx::query(
        "INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type)
        VALUES(gen_random_uuid(),$1,$2,'related_to')",
    )
    .bind(unrelated)
    .bind(a)
    .execute(&f.pool)
    .await?;
    assert_eq!(search().await?, vec![json!(a), json!(b)]);
    sqlx::query("UPDATE public.memory_links SET deleted_at=now() WHERE source_item_id=$1")
        .bind(unrelated)
        .execute(&f.pool)
        .await?;
    assert_eq!(search().await?, vec![json!(b), json!(a)]);
    sqlx::query("INSERT INTO public.memory_links(id,source_item_id,target_item_id,relation_type,suggested,confidence)
        VALUES(gen_random_uuid(),$1,$2,'topic_membership_candidate',true,0.8)")
        .bind(unrelated).bind(a).execute(&f.pool).await?;
    assert_eq!(search().await?, vec![json!(a), json!(b)]);
    sqlx::query("DELETE FROM public.memory_links WHERE source_item_id=$1")
        .bind(unrelated)
        .execute(&f.pool)
        .await?;
    // Two receipts from one Work carry the same authority as a single receipt.
    let origin = format!("work:{}", Uuid::new_v4());
    sqlx::query("INSERT INTO public.memory_sources(id,item_id,source_kind,source_ref)
        VALUES(gen_random_uuid(),$1,'work',$3::text),(gen_random_uuid(),$1,'work_outcome',$3::text||':receipt'),
        (gen_random_uuid(),$2,'work',$3::text)")
        .bind(a).bind(b).bind(origin).execute(&f.pool).await?;
    assert_eq!(search().await?, vec![json!(b), json!(a)]);
    sqlx::query(
        "INSERT INTO public.memory_sources(id,item_id,source_kind,source_ref)
        VALUES(gen_random_uuid(),$1,'work','work:'||gen_random_uuid()::text)",
    )
    .bind(a)
    .execute(&f.pool)
    .await?;
    assert_eq!(search().await?, vec![json!(a), json!(b)]);
    f.server.abort();
    Ok(())
}
