use super::*;
use crate::app::file_share::managed;
use axum::{Router, routing::post};

pub(super) async fn exercise(
    pool: &PgPool,
    client: &reqwest::Client,
    base: &str,
    agent: i32,
    token: &str,
    slot: Arc<Mutex<String>>,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO services(code,label,description,connection_schema) VALUES('multimedia','Multimedia','','{}') ON CONFLICT(code) DO NOTHING").execute(pool).await?;
    let account:i32=sqlx::query_scalar("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='multimedia' RETURNING id").bind(agent).fetch_one(pool).await?;
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/v1", socket.local_addr()?);
    let db = pool.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(input): Json<Value>| {
            let db = db.clone();
            async move {
                let turn = &input["messages"][0]["content"];
                assert!(
                    turn[1]["image_url"]["url"]
                        .as_str()
                        .unwrap()
                        .starts_with("data:image/png;base64,")
                );
                let observed: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM llm_calls c JOIN llm_provider_permits p ON p.call_id=c.id
                JOIN work_attempts a ON a.id=c.work_attempt_id AND a.work_id=c.work_id
                WHERE c.agent_id=$1 AND c.status='running' AND c.purpose='image.analysis'
                AND c.agent_run_id IS NOT NULL AND c.correlation_ref IS NOT NULL",
                )
                .bind(agent)
                .fetch_one(&db)
                .await
                .unwrap();
                assert_eq!(observed, 1);
                let text = if turn[0]["text"] == "Revoke." {
                    sqlx::query("UPDATE connections SET active=false WHERE id=$1")
                        .bind(account)
                        .execute(&db)
                        .await
                        .unwrap();
                    "Withheld."
                } else {
                    "A blue tile."
                };
                Json(json!({"choices":[{"message":{"content":text}}],"usage":{"cost":0.001}}))
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(socket, app).await });
    let tag = Uuid::new_v4().simple().to_string();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,catalog_code,provider_type,base_url,api_key,is_active)
        VALUES($1,'openrouter','openrouter',$2,'synthetic-only',true)
        ON CONFLICT (catalog_code) WHERE deleted_at IS NULL AND catalog_code <> 'openai-codex' AND catalog_code <> 'openai-chatgpt'
        DO UPDATE SET base_url=excluded.base_url,api_key=excluded.api_key,is_active=true RETURNING id",
    )
    .bind(format!("Synthetic vision {tag}"))
    .bind(url)
    .fetch_one(pool)
    .await?;
    let model:i32=sqlx::query_scalar("INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,input_text,input_image,output_text)
        VALUES($1,$2,'synthetic-vision','Synthetic vision','chat',true,true,true) RETURNING id").bind(provider).bind(format!("vision-{tag}")).fetch_one(pool).await?;
    sqlx::query("UPDATE llm_profiles SET vision_llm_id=$2 WHERE id=(SELECT profile_id FROM agents WHERE id=$1)").bind(agent).bind(model).execute(pool).await?;
    let root = crate::core::storage::configured_file_root().unwrap();
    let mut buffer = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(120, 60, image::Rgba([70, 16, 200, 128]))
        .write_to(&mut buffer, image::ImageFormat::Png)
        .unwrap();
    let mut tx = pool.begin().await?;
    let uri = managed::create(
        &mut tx,
        &root,
        managed::Create {
            id: Uuid::new_v4(),
            agent_id: agent,
            name: "tile.png",
            media_type: "image/png",
            content: buffer.into_inner(),
        },
    )
    .await
    .unwrap();
    tx.commit().await?;
    for (revoke, calls) in [(false, 1i64), (false, 1), (true, 2)] {
        let prompt = if revoke {
            "Revoke."
        } else {
            "Describe the fixture."
        };
        *slot.lock().unwrap() =
            json!({"name":"image_read","args":{"file":uri,"prompt":prompt}}).to_string();
        let draft=response(client.post(base).bearer_auth(token).header(CONTENT_TYPE,"application/json").header("X-Editorial-Profile-Version","1")
            .body(json!({"label":"Synthetic image","objective":"<p>Describe the tile.</p>","agent_id":agent,"forced_route":"EXEC","forced_effort":"standard"}).to_string()), StatusCode::CREATED).await;
        let work: Uuid = serde_json::from_value(draft["id"].clone()).unwrap();
        response(
            client.post(format!("{base}/{work}/run")).bearer_auth(token),
            StatusCode::OK,
        )
        .await;
        tokio::time::timeout(Duration::from_secs(18), async {
            loop {
                let full = response(
                    client.get(format!("{base}/{work}/full")).bearer_auth(token),
                    StatusCode::OK,
                )
                .await;
                if full["status"] != "EXEC" {
                    assert_eq!(
                        full["status"],
                        if revoke { "ERROR" } else { "SUCCESS" },
                        "{full}"
                    );
                    assert!(!full.to_string().contains("Withheld."));
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM llm_calls WHERE llm_id=$1")
                .bind(model)
                .fetch_one(pool)
                .await?,
            calls
        );
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM memory_items WHERE owner_agent_id=$1 AND managed_source_kind='media_analysis'").bind(agent).fetch_one(pool).await?,1);
        assert_eq!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM work_attempts WHERE work_id=$1 AND data ? 'native_media')").bind(work).fetch_one(pool).await?,!revoke);
    }
    server.abort();
    Ok(())
}
