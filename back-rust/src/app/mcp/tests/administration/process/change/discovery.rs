use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    role: i32,
    session: &str,
    approvals: &str,
) -> Result<(), sqlx::Error> {
    const URL: &str = "PROCESS_N8N_BASE_URL";
    const KEY: &str = "PROCESS_N8N_API_TOKEN";
    const TOKEN: &str = "synthetic-discovery-secret";
    let original = crate::core::params::stored_values_in(pool, &[URL, KEY]).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let host = format!("http://{}", listener.local_addr()?);
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let router=axum::Router::new().route("/api/v1/workflows",axum::routing::get(move |headers:axum::http::HeaderMap|async move{
        assert_eq!(headers["x-n8n-api-key"],TOKEN);
        calls.fetch_add(1,Ordering::SeqCst);
        axum::Json(json!({"data":[{"name":"External workflow","id":"synthetic","active":true,"private":TOKEN}]}))
    }));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    for (name, value) in [(URL, host.as_str()), (KEY, TOKEN)] {
        sqlx::query("INSERT INTO public.params(name,value) VALUES($1,$2) ON CONFLICT(name) DO UPDATE SET value=excluded.value")
           .bind(name).bind(value).execute(pool).await?;
    }
    let inserted=sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='AGENT_MANAGE_ALL' ON CONFLICT DO NOTHING").bind(role).execute(pool).await?.rows_affected();
    let call = |meta: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"process_admin_sync","arguments":{"service_code":"n8n"},"_meta":meta}),
        )
    };
    let pending = response(call(json!({})), StatusCode::OK).await;
    let meta = &pending["result"]["_meta"];
    assert_eq!(
        meta["galaris.authorization/v1"]["status"], "pending",
        "{pending}"
    );
    let ticket: Uuid =
        serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone()).unwrap();
    assert_eq!(
        response(
            client
                .post(format!("{approvals}/{ticket}/answer"))
                .bearer_auth(session)
                .json(&json!({"approved":true})),
            StatusCode::OK
        )
        .await["accepted"],
        true
    );
    assert_eq!(count.load(Ordering::SeqCst), 0);
    let done = response(call(meta.clone()), StatusCode::OK).await;
    assert_eq!(done["result"]["isError"], false, "{done}");
    assert_eq!(
        done["result"]["structuredContent"]["result"],
        json!([{"engine_process_id":"synthetic","label":"External workflow","description":null,"active":true}])
    );
    assert!(!done.to_string().contains(TOKEN));
    assert_eq!(
        response(call(meta.clone()), StatusCode::OK).await["result"],
        done["result"]
    );
    sqlx::query("UPDATE public.params SET value='changed-test-token' WHERE name=$1")
        .bind(KEY)
        .execute(pool)
        .await?;
    assert_eq!(
        response(call(meta.clone()), StatusCode::OK).await["result"]["isError"],
        true
    );
    assert_eq!(count.load(Ordering::SeqCst), 1);
    server.abort();
    for name in [URL, KEY] {
        if let Some(value) = original.get(name) {
            sqlx::query("UPDATE public.params SET value=$2 WHERE name=$1")
                .bind(name)
                .bind(value)
                .execute(pool)
                .await?;
        } else {
            sqlx::query("DELETE FROM public.params WHERE name=$1")
                .bind(name)
                .execute(pool)
                .await?;
        }
    }
    if inserted == 1 {
        sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id IN (SELECT id FROM public.privileges WHERE code='AGENT_MANAGE_ALL')").bind(role).execute(pool).await?;
    }
    Ok(())
}
