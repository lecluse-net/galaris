use super::*;
use axum::{Json, Router, routing::post};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    file: Uuid,
) -> Result<(), sqlx::Error> {
    let uri = format!("file://{file}");
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", socket.local_addr()?);
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let db = pool.clone();
    let model_handler = move |Json(body): Json<Value>| {
        let (db, calls) = (db.clone(), calls.clone());
        async move {
            let turn = &body["messages"][0]["content"];
            assert_eq!(turn[0]["text"], "Describe the fixture.");
            assert!(
                turn[1]["image_url"]["url"]
                    .as_str()
                    .unwrap()
                    .starts_with("data:image/png;base64,")
            );
            assert!(!body.to_string().contains("file://"));
            let observed:i64=sqlx::query_scalar("SELECT count(*) FROM llm_calls c JOIN llm_provider_permits p ON p.call_id=c.id
                WHERE c.agent_id=$1 AND c.status='running' AND c.purpose='image.analysis' AND c.correlation_ref IS NOT NULL")
                .bind(agent).fetch_one(&db).await.unwrap();
            assert_eq!(observed, 1);
            calls.fetch_add(1, Ordering::SeqCst);
            Json(
                json!({"choices":[{"message":{"content":"A single green tile."}}],"usage":{"cost":0.001}}),
            )
        }
    };
    let speech = Arc::new(AtomicUsize::new(0));
    let sent = speech.clone();
    let app = Router::new().route("/v1/chat/completions", post(model_handler))
    .route("/v1/audio/transcriptions",post(move|Json(body):Json<Value>|{
        let sent=sent.clone();
        async move{
            assert_eq!(body["model"],"synthetic-asr");
            assert_eq!(body["input_audio"]["format"],"mp3");
            let size=body["input_audio"]["data"].as_str().unwrap().len();
            assert!((8000..12500).contains(&size));
            assert_eq!(body["language"],"en");
            sent.fetch_add(1,Ordering::SeqCst);
            Json(json!({"text":"Synthetic speech.","usage":{"input_tokens":8,"output_tokens":4}}))
        }
    }));
    let server = tokio::spawn(async move { axum::serve(socket, app).await });
    let tag = Uuid::new_v4().simple().to_string();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,api_key,is_active)
        VALUES($1,'openrouter','openrouter',$2,'synthetic-only',true) RETURNING id",
    )
    .bind(format!("Synthetic vision {tag}"))
    .bind(base)
    .fetch_one(pool)
    .await?;
    let model:i32=sqlx::query_scalar("INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,input_text,input_image,output_text)
        VALUES($1,$2,'synthetic-vision','Synthetic vision','chat',true,true,true) RETURNING id").bind(provider).bind(format!("vision-{tag}")).fetch_one(pool).await?;
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,vision_llm_id,created_at,updated_at)
        VALUES($1,$1,$2,now(),now()) RETURNING id",
    )
    .bind(format!("vision-{tag}"))
    .bind(model)
    .fetch_one(pool)
    .await?;
    let previous: Option<i32> = sqlx::query_scalar("SELECT profile_id FROM agents WHERE id=$1")
        .bind(agent)
        .fetch_one(pool)
        .await?;
    sqlx::query("UPDATE agents SET profile_id=$2 WHERE id=$1")
        .bind(agent)
        .bind(profile)
        .execute(pool)
        .await?;
    let call = || {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":"image_read","arguments":{"file":uri,"prompt":"Describe the fixture."}}),
        )
    };
    for _ in 0..2 {
        let reply = response(call(), StatusCode::OK).await;
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        assert_eq!(
            reply["result"]["structuredContent"]["result"],
            "A single green tile."
        );
    }
    let item: Uuid = sqlx::query_scalar(
        "SELECT m.id FROM memory_items m JOIN files f ON f.id=$2
        JOIN llm_calls c ON c.correlation_ref=m.managed_source_ref AND c.llm_id=$4
        WHERE m.owner_agent_id=$1 AND m.source_managed AND m.managed_source_kind='media_analysis'
        AND m.metadata->'sources'->>$3::text=f.sha256 AND m.search_text='A single green tile.'
        AND (SELECT count(*) FROM memory_revisions r WHERE r.item_id=m.id)=1",
    )
    .bind(agent)
    .bind(file)
    .bind(&uri)
    .bind(model)
    .fetch_one(pool)
    .await?;
    sqlx::query("DELETE FROM file_owners WHERE file_id=$1")
        .bind(file)
        .execute(pool)
        .await?;
    assert_eq!(
        response(call(), StatusCode::OK).await["result"]["isError"],
        true
    );
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let transcription = Box::pin(super::speech::exercise(
        pool, client, url, token, agent, provider, profile,
    ))
    .await?;
    assert_eq!(speech.load(Ordering::SeqCst), 1);
    server.abort();
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE agents SET profile_id=$2 WHERE id=$1")
        .bind(agent)
        .bind(previous)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM memory_automation_jobs WHERE payload->>'item_id'=$1")
        .bind(item.to_string())
        .execute(&mut *tx)
        .await?;
    for sql in [
        "DELETE FROM memory_sources WHERE item_id=$1",
        "DELETE FROM memory_revisions WHERE item_id=$1",
        "DELETE FROM memory_items WHERE id=$1",
    ] {
        sqlx::query(sql).bind(item).execute(&mut *tx).await?;
    }
    for (sql, id) in [
        ("DELETE FROM llm_calls WHERE llm_id=$1", model),
        ("DELETE FROM llm_profiles WHERE id=$1", profile),
        ("DELETE FROM llms WHERE id=$1", model),
        ("DELETE FROM llms WHERE id=$1", transcription),
        ("DELETE FROM llm_providers WHERE id=$1", provider),
    ] {
        sqlx::query(sql).bind(id).execute(&mut *tx).await?;
    }
    tx.commit().await
}
