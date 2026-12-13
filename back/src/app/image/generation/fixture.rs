//! Local OpenAI image transport for synthetic Agent approval journeys.
use axum::{Json, Router, http::HeaderMap, routing::post};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use std::{
    io::Cursor,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::net::TcpListener;

use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::task::JoinHandle;
use uuid::Uuid;

pub(crate) struct Portrait {
    pub(crate) provider: i32,
    pub(crate) model: i32,
    profile: i32,
    previous: Option<i32>,
    agent: i32,
    manager: i32,
    server: JoinHandle<std::io::Result<()>>,
    calls: Arc<AtomicUsize>,
}

impl Drop for Portrait {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Portrait {
    pub(crate) async fn start(
        pool: &PgPool,
        agent: i32,
        manager: i32,
        work: Option<(Uuid, Uuid, Uuid)>,
    ) -> Result<Self, sqlx::Error> {
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", socket.local_addr().unwrap());
        let calls = Arc::new(AtomicUsize::new(0));
        let upstream = calls.clone();
        let db = pool.clone();
        let mut picture = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(1024, 1024, Rgba([0, 0, 255, 255])))
            .write_to(&mut picture, ImageFormat::Png)
            .unwrap();
        let png = STANDARD.encode(picture.into_inner());
        let respond = move |headers: HeaderMap, Json(body): Json<Value>| {
            let (calls, png, db) = (upstream.clone(), png.clone(), db.clone());
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                assert_eq!(headers["authorization"], "Bearer synthetic-avatar-key");
                assert_eq!(body["model"], "gpt-image-1");
                assert_eq!(body["size"], "1024x1024");
                let prompt = body["prompt"].as_str().unwrap();
                assert!(prompt.ends_with("Appearance, framing and atmosphere: Natural light"));
                let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM llm_calls c JOIN llm_provider_permits p ON p.call_id=c.id
                 WHERE c.agent_id=$1 AND c.requester_user_id=$2 AND purpose='image.generation'
                   AND c.status='running' AND c.media_generation_id IS NULL
                   AND c.work_id IS NOT DISTINCT FROM $3 AND c.work_attempt_id IS NOT DISTINCT FROM $4
                   AND c.agent_run_id IS NOT DISTINCT FROM $5",
            )
            .bind(agent)
            .bind(manager).bind(work.map(|w|w.0)).bind(work.map(|w|w.1)).bind(work.map(|w|w.2))
            .fetch_one(&db)
            .await
            .unwrap();
                assert_eq!(count, 1);
                (
                    [("x-request-id", "synthetic-image-transport-receipt")],
                    Json(
                        json!({"data":[{"b64_json":png}],"usage":{"input_tokens":11,"output_tokens":7,"total_tokens":18}}),
                    ),
                )
            }
        };
        let app = Router::new().route("/v1/images/generations", post(respond));
        let server = tokio::spawn(async move { axum::serve(socket, app).await });
        let tag = Uuid::new_v4().simple().to_string();
        let provider:i32=sqlx::query_scalar(
        "INSERT INTO llm_providers(name,base_url,api_key) VALUES($1,$2,'synthetic-avatar-key') RETURNING id"
    ).bind(format!("Synthetic portrait {tag}")).bind(base).fetch_one(pool).await?;
        let model:i32=sqlx::query_scalar(
        "INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,output_image,
                          cost_per_input_token,cost_per_output_token)
         VALUES($1,$2,'gpt-image-1','Synthetic caller image','image_generation',true,1,2) RETURNING id"
    ).bind(provider).bind(format!("portrait-{tag}")).fetch_one(pool).await?;
        let profile: i32 = sqlx::query_scalar(
            "INSERT INTO llm_profiles(code,label,image_llm_id,created_at,updated_at)
         VALUES($1,$1,$2,now(),now()) RETURNING id",
        )
        .bind(format!("portrait-caller-{tag}"))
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

        Ok(Self {
            provider,
            model,
            profile,
            previous,
            agent,
            manager,
            server,
            calls,
        })
    }
    pub(crate) fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
    pub(crate) async fn verify(&self, pool: &PgPool, peer: i32) -> Result<(), sqlx::Error> {
        let (model, agent, manager) = (self.model, self.agent, self.manager);
        let stored: Vec<u8> = sqlx::query_scalar("SELECT avatar FROM agents WHERE id=$1")
            .bind(peer)
            .fetch_one(pool)
            .await?;
        let jpeg = image::load_from_memory_with_format(&stored, ImageFormat::Jpeg)
            .unwrap()
            .into_rgb8();
        assert_eq!(jpeg.dimensions(), (500, 500));
        assert!(jpeg.get_pixel(250, 250)[2] > 230);

        assert_eq!(self.calls(), 1);
        let journal:Vec<(String,i32,i32,i32,i32,f64,String)>=sqlx::query_as(
        "SELECT status,agent_id,requester_user_id,input_tokens,output_tokens,cost::double precision,
                usage#>>'{_galaris_cost,source}' FROM llm_calls WHERE llm_id=$1"
    ).bind(model).fetch_all(pool).await?;
        assert_eq!(journal.len(), 1);
        let call = &journal[0];
        assert_eq!(
            (call.0.as_str(), call.1, call.2, call.3, call.4),
            ("completed", agent, manager, 11, 7)
        );
        assert!((call.5 - 0.000025).abs() < 1e-10);
        assert_eq!(call.6, "pricing");

        Ok(())
    }
    pub(crate) async fn cleanup(&self, pool: &PgPool) -> Result<(), sqlx::Error> {
        let (model, agent, profile, provider, previous) = (
            self.model,
            self.agent,
            self.profile,
            self.provider,
            self.previous,
        );
        let mut tx = pool.begin().await?;
        sqlx::query("UPDATE agents SET profile_id=$2 WHERE id=$1")
            .bind(agent)
            .bind(previous)
            .execute(&mut *tx)
            .await?;

        sqlx::query("DELETE FROM llm_calls WHERE llm_id=$1")
            .bind(model)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM llm_profiles WHERE id=$1")
            .bind(profile)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM llms WHERE id=$1")
            .bind(model)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM llm_providers WHERE id=$1")
            .bind(provider)
            .execute(&mut *tx)
            .await?;
        tx.commit().await
    }
}
