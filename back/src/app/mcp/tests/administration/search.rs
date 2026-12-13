use super::*;

/// A permanent MCP token may discover an enabled Browser. It has no Work to
/// approve a disclosure, and cannot choose an alternative network endpoint.
pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
) -> Result<(), sqlx::Error> {
    let list = || async {
        response(
            modern(client, url, token, "tools/list", json!({})),
            StatusCode::OK,
        )
        .await["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == "search_web")
    };
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema)
        VALUES('browser','Browser','','{}') ON CONFLICT(code) DO NOTHING",
    )
    .execute(pool)
    .await?;
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active)
        SELECT $1,id,true FROM public.services WHERE code='browser' RETURNING id",
    )
    .bind(agent)
    .fetch_one(pool)
    .await?;
    sqlx::query("INSERT INTO public.connection_function_state(connection_id,capability_kind,function_name,state,enabled)
        VALUES($1,'tool','search_web','ask',false)").bind(connection).execute(pool).await?;
    assert!(!list().await);
    sqlx::query(
        "UPDATE public.connection_function_state SET state='enabled',enabled=true
        WHERE connection_id=$1 AND function_name='search_web'",
    )
    .bind(connection)
    .execute(pool)
    .await?;
    assert!(list().await);
    let response = response(
        modern(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"search_web","arguments":{"endpoint":"https://example.invalid"}}),
        ),
        StatusCode::OK,
    )
    .await;
    assert_eq!(response["result"]["isError"], true);
    let advice: Value = serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap())
        .expect("search_web must reach the native argument validator");
    assert_eq!(advice["available_parameters"], json!(["query"]));
    assert_eq!(advice["required_parameters"], json!(["query"]));
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(pool)
        .await?;
    assert!(!list().await);
    sqlx::query("DELETE FROM public.connections WHERE id=$1")
        .bind(connection)
        .execute(pool)
        .await?;
    Ok(())
}
