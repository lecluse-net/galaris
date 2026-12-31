use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use axum::{Json, response::IntoResponse};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use std::{io::Cursor, time::Duration};
use axum::{Router, extract::State, http::{HeaderMap, StatusCode}, routing::post};
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use crate::core::http::AppState;
use super::creation::principal;

struct Provider {
    pool: PgPool,
    user: i32,
    agent: i32,
    calls: AtomicUsize,
    mode: AtomicUsize,
    png: String,
}

async fn provider(
    State(fixture): State<Arc<Provider>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    fixture.calls.fetch_add(1, Ordering::SeqCst);
    assert_eq!(headers["authorization"], "Bearer synthetic-avatar-key");
    assert_eq!(body["model"], "gpt-image-1");
    assert_eq!(body["size"], "1024x1024");
    let prompt = body["prompt"].as_str().unwrap();
    assert!(prompt.ends_with(&format!(
        "Appearance, framing and atmosphere: {}Natural light",
        "x".repeat(64_001)
    )));
    let portrait: Value = serde_json::from_str(prompt.lines().nth(1).unwrap()).unwrap();
    assert_eq!(portrait["personality"], "Patient observer.");
    assert_eq!(portrait["gender"], "F");
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM llm_calls c JOIN llm_provider_permits p ON p.call_id=c.id
         WHERE c.agent_id=$1 AND c.requester_user_id=$2 AND purpose='image.generation'
           AND c.status='running' AND c.work_id IS NULL AND c.media_generation_id IS NULL",
    )
    .bind(fixture.agent)
    .bind(fixture.user)
    .fetch_one(&fixture.pool)
    .await
    .unwrap();
    assert_eq!(
        count, 1,
        "provider called without a committed physical permit"
    );
    match fixture.mode.load(Ordering::SeqCst) {
        1 => {
            sqlx::query("UPDATE agents SET updated_at=updated_at+interval '1 second' WHERE id=$1")
                .bind(fixture.agent)
                .execute(&fixture.pool)
                .await
                .unwrap();
        }
        2 => {
            sqlx::query("UPDATE assignments SET deleted_at=clock_timestamp() WHERE user_id=$1")
                .bind(fixture.user)
                .execute(&fixture.pool)
                .await
                .unwrap();
        }
        3 => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error":"private test body"})),
            )
                .into_response();
        }
        _ => {}
    }
    (
        [("x-request-id", "synthetic-image-transport-receipt")],
        Json(json!({
            "data":[{"b64_json":fixture.png}],
            "usage":{"input_tokens":11,"output_tokens":7,"total_tokens":18}
        })),
    )
        .into_response()
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_public_portrait_generation_admits_journals_and_guards_publication()
-> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_agent_events();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test",
    );
    crate::core::tls::install_default();
    let provider_socket = TcpListener::bind("127.0.0.1:0").await?;
    let provider_url = format!("http://{}/v1", provider_socket.local_addr()?);
    let tag = Uuid::new_v4().simple().to_string();
    let mut db = pool.begin().await?;
    let (owner, owner_api_token) = principal(
        &mut db,
        &format!("generation-owner-{tag}"),
        &["AGENT_EDIT", "AGENT_ACCESS", "LLM_CALL_ACCESS"],
    )
    .await?;
    let (outsider, _) = principal(&mut db, &format!("generation-outsider-{tag}"), &["AGENT_EDIT"]).await?;
    let password = "Synthetic avatar test+42";
    let email: String =
        sqlx::query_scalar("UPDATE users SET hashed_password=$2 WHERE id=$1 RETURNING email")
            .bind(owner)
            .bind(bcrypt::hash(password, 4)?)
            .fetch_one(&mut *db)
            .await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO titles(label,gender) VALUES('Synthetic portrait','F') RETURNING id",
    )
    .fetch_one(&mut *db)
    .await?;
    let provider_id: i32 = sqlx::query_scalar(
        "INSERT INTO llm_providers(name,base_url,api_key) VALUES($1,$2,'synthetic-avatar-key') RETURNING id",
    )
    .bind(format!("Synthetic portrait {tag}"))
    .bind(provider_url)
    .fetch_one(&mut *db)
    .await?;
    let model: i32 = sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,output_image,
                         cost_per_input_token,cost_per_output_token)
         VALUES($1,$2,'gpt-image-1','Synthetic default image','image_generation',true,1,2) RETURNING id",
    )
    .bind(provider_id)
    .bind(format!("portrait-{tag}"))
    .fetch_one(&mut *db)
    .await?;
    let insert_profile = "INSERT INTO llm_profiles(code,label,image_llm_id,created_at,updated_at)
                          VALUES($1,$1,$2,now(),now()) RETURNING id";
    let default: i32 = sqlx::query_scalar(insert_profile)
        .bind(format!("portrait-default-{tag}"))
        .bind(model)
        .fetch_one(&mut *db)
        .await?;
    let different: i32 = sqlx::query_scalar(insert_profile)
        .bind(format!("portrait-agent-{tag}"))
        .bind(None::<i32>)
        .fetch_one(&mut *db)
        .await?;
    assert_eq!(
        sqlx::query("UPDATE params SET value=$1 WHERE name='llm_profile_id'")
            .bind(default.to_string())
            .execute(&mut *db)
            .await?
            .rows_affected(),
        1,
    );
    let mut previous = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(RgbaImage::from_pixel(8, 8, Rgba([255, 0, 0, 255])))
        .write_to(&mut previous, ImageFormat::Png)?;
    let previous = crate::app::agent::avatar::tests::normalized_fixture(&previous.into_inner());
    let insert_agent = "INSERT INTO agents(user_id,title_id,code,first_name,last_name,personality,profile_id,avatar)
                        VALUES($1,$2,$3,'Lyra','Synthetic','<p>Patient <b>observer</b>.</p>',$4,$5) RETURNING id";
    let agent: i32 = sqlx::query_scalar(insert_agent)
        .bind(owner)
        .bind(title)
        .bind(format!("portrait-owner-{tag}"))
        .bind(different)
        .bind(&previous)
        .fetch_one(&mut *db)
        .await?;
    let outside: i32 = sqlx::query_scalar(insert_agent)
        .bind(outsider)
        .bind(title)
        .bind(format!("portrait-outsider-{tag}"))
        .bind(different)
        .bind(&previous)
        .fetch_one(&mut *db)
        .await?;
    db.commit().await?;
    let mut picture = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(RgbaImage::from_pixel(1024, 1024, Rgba([0, 0, 255, 255])))
        .write_to(&mut picture, ImageFormat::Png)?;
    let fixture = Arc::new(Provider {
        pool: pool.clone(),
        user: owner,
        agent,
        calls: AtomicUsize::new(0),
        mode: AtomicUsize::new(0),
        png: STANDARD.encode(picture.into_inner()),
    });
    let provider_router = Router::new()
        .route("/v1/images/generations", post(provider))
        .with_state(fixture.clone());
    let provider_server =
        tokio::spawn(async move { axum::serve(provider_socket, provider_router).await });
    let web = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", web.local_addr()?);
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption =
        crate::core::crypto::Encryption::from_master_key(Some(&master), false)?;
    let app = crate::portrait_test_routes().with_state(AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(Arc::new(encryption)),
        shutdown: CancellationToken::new(),
    });
    let app_server = tokio::spawn(async move {
        axum::serve(web, app.into_make_service_with_connect_info::<SocketAddr>()).await
    });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()?;
    let login: Value = client
        .post(format!("{origin}/api/auth/login-json"))
        .json(&json!({"email":email,"password":password}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let token = login["access_token"].as_str().unwrap();
    let available = || {
        client
            .get(format!("{origin}/api/agents/avatar-generation"))
            .bearer_auth(token)
    };
    let generate = |id, auth: &str| {
        client
            .post(format!("{origin}/api/agents/{id}/avatar/generate"))
            .bearer_auth(auth)
            .json(&json!({"instructions":format!("{}Natural light", "x".repeat(64_001))}))
    };
    let avatar = || {
        client
            .get(format!("{origin}/api/agents/{agent}/avatar"))
            .bearer_auth(token)
    };
    let capability = available().send().await?;
    assert_eq!(
        capability.status(),
        StatusCode::OK,
        "avatar capability endpoint is missing"
    );
    assert_eq!(capability.json::<Value>().await?, json!({"available":true}));
    assert_eq!(
        generate(agent, &owner_api_token).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        generate(outside, token).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        generate(agent, token)
            .json(&json!({"instructions":"invalid\0instruction"}))
            .send()
            .await?
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    sqlx::query("UPDATE llms SET output_image=false WHERE id=$1")
        .bind(model)
        .execute(&pool)
        .await?;
    assert_eq!(
        available().send().await?.json::<Value>().await?,
        json!({"available":false})
    );
    assert_eq!(
        generate(agent, token).send().await?.status(),
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE llms SET output_image=true WHERE id=$1")
        .bind(model)
        .execute(&pool)
        .await?;
    sqlx::query("INSERT INTO llm_user_budgets(user_id,weekly_limit) VALUES($1,0)")
        .bind(owner)
        .execute(&pool)
        .await?;
    assert_eq!(
        generate(agent, token).send().await?.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    sqlx::query("DELETE FROM llm_user_budgets WHERE user_id=$1")
        .bind(owner)
        .execute(&pool)
        .await?;
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 0);

    fixture.mode.store(3, Ordering::SeqCst);
    let rejected = generate(agent, token).send().await?;
    assert_eq!(rejected.status(), StatusCode::BAD_GATEWAY);
    assert!(!rejected.text().await?.contains("private test body"));
    assert_eq!(
        avatar()
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?
            .as_ref(),
        previous
    );

    fixture.mode.store(0, Ordering::SeqCst);
    let receipt: Value = generate(agent, token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(
        receipt,
        json!({"agent_id":agent,"resource_uri":format!("galaris://agent/{agent}"),"status":"success","registered":true})
    );
    let stored = avatar().send().await?.error_for_status()?.bytes().await?;
    let jpeg = image::load_from_memory_with_format(&stored, ImageFormat::Jpeg)?.into_rgb8();
    assert_eq!(jpeg.dimensions(), (500, 500));
    assert!(jpeg.get_pixel(250, 250)[2] > 230);
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 2);

    // The inspector can still reconstruct the user turn, even though no
    // copy of the prompt is left in the physical call or its event log.
    let (call, compact): (uuid::Uuid, bool) = sqlx::query_as(
        "SELECT id, prompt='' AND request_messages='[]' AND NOT EXISTS (
               SELECT FROM llm_call_events e WHERE e.call_id=c.id AND e.payload::text LIKE '%Natural light%')
         FROM llm_calls c WHERE purpose='image.generation' AND agent_id=$1 AND requester_user_id=$2
                            AND status='completed'",
    ).bind(agent).bind(owner).fetch_one(&pool).await?;
    assert!(compact);
    let trace: Value = client.get(format!("{origin}/api/llm-calls/{call}"))
        .bearer_auth(token).send().await?.error_for_status()?.json().await?;
    assert!(!trace.to_string().contains("synthetic-avatar-key"));
    assert!(trace["prompt"].as_str().unwrap().ends_with("Natural light"));
    assert_eq!(trace["request_messages"], json!([{"role":"user","content":trace["prompt"]}]));
    assert!(trace["response_text"].as_str().unwrap().contains("1024x1024"));

    for (mode, expected) in [(1, StatusCode::CONFLICT), (2, StatusCode::FORBIDDEN)] {
        fixture.mode.store(mode, Ordering::SeqCst);
        assert_eq!(generate(agent, token).send().await?.status(), expected);
        let current: Vec<u8> = sqlx::query_scalar("SELECT avatar FROM agents WHERE id=$1")
            .bind(agent)
            .fetch_one(&pool)
            .await?;
        assert_eq!(current.as_slice(), stored.as_ref());
    }
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 4);
    let journal: Vec<(String, i32, i32, Option<String>, f64, Option<String>)> = sqlx::query_as(
        "SELECT status,input_tokens,output_tokens,upstream_request_id,cost::double precision,usage#>>'{_galaris_cost,source}' FROM llm_calls
         WHERE purpose='image.generation' AND agent_id=$1 AND requester_user_id=$2 ORDER BY started_at",
    )
    .bind(agent).bind(owner).fetch_all(&pool).await?;
    assert_eq!(journal.len(), 4);
    assert_eq!(
        journal[0],
        ("failed".into(), 0, 0, None, 0.0, Some("unknown".into()))
    );
    for call in &journal[1..] {
        assert_eq!((call.0.as_str(), call.1, call.2), ("completed", 11, 7));
        assert_eq!(call.3.as_deref(), Some("synthetic-image-transport-receipt"));
        assert!((call.4 - 0.000025).abs() < 1e-10);
        assert_eq!(call.5.as_deref(), Some("pricing"));
    }
    let permits: i64 =
        sqlx::query_scalar("SELECT count(*) FROM llm_provider_permits WHERE provider_id=$1")
            .bind(provider_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(permits, 0);
    app_server.abort();
    provider_server.abort();
    Ok(())
}
