//! Local image transports for synthetic Agent approval journeys.
use axum::{
    Json, Router,
    http::HeaderMap,
    routing::{get, post},
};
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

#[derive(Clone, Copy)]
pub(crate) enum Sample {
    Portrait,
    Landscape4K,
    Catalog4K,
}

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
        Self::with_sample(pool, agent, manager, work, Sample::Portrait).await
    }

    pub(crate) async fn with_sample(
        pool: &PgPool,
        agent: i32,
        manager: i32,
        work: Option<(Uuid, Uuid, Uuid)>,
        sample: Sample,
    ) -> Result<Self, sqlx::Error> {
        let (driver, model_name, endpoint, (width, height)) = match sample {
            Sample::Portrait => (
                "openai_compatible",
                "gpt-image-1",
                "/v1/images/generations",
                (1024, 1024),
            ),
            Sample::Landscape4K => (
                "openrouter",
                "google/Studio_NanoBanana-v3-preview:variant",
                "/v1/images",
                (5440, 3060),
            ),
            Sample::Catalog4K => (
                "openrouter",
                "synthetic-studio/model:variant",
                "/v1/images",
                (4096, 2304),
            ),
        };
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", socket.local_addr().unwrap());
        let calls = Arc::new(AtomicUsize::new(0));
        let upstream = calls.clone();
        let db = pool.clone();
        let mut picture = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(width, height, Rgba([0, 0, 255, 255])))
            .write_to(&mut picture, ImageFormat::Png)
            .unwrap();
        let png = STANDARD.encode(picture.into_inner());
        let respond = move |headers: HeaderMap, Json(body): Json<Value>| {
            let (calls, png, db) = (upstream.clone(), png.clone(), db.clone());
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                assert_eq!(headers["authorization"], "Bearer synthetic-avatar-key");
                assert_eq!(body["model"], model_name);
                match sample {
                    Sample::Portrait => assert_eq!(body["size"], "1024x1024"),
                    Sample::Landscape4K | Sample::Catalog4K => {
                        assert_eq!(body["resolution"], "4K");
                        assert_eq!(body["aspect_ratio"], "16:9");
                        assert!(body.get("size").is_none());
                    }
                }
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
        let mut app = Router::new().route(endpoint, post(respond));
        if matches!(sample, Sample::Catalog4K) {
            let catalog = format!("{endpoint}/models/synthetic-studio/model/endpoints");
            app = app.route(
                &catalog,
                get(|headers: HeaderMap| async move {
                    assert_eq!(headers["authorization"], "Bearer synthetic-avatar-key");
                    Json(json!({
                        "id":"synthetic-studio/model",
                        "endpoints":[{"supported_parameters":{
                            "resolution":{"type":"enum","values":["1K","2K","4K"]},
                            "aspect_ratio":{"type":"enum","values":["1:1","16:9","9:16"]}
                        }}]
                    }))
                }),
            );
        }
        let server = tokio::spawn(async move { axum::serve(socket, app).await });
        let tag = Uuid::new_v4().simple().to_string();
        let provider: i32 = sqlx::query_scalar(
            "INSERT INTO llm_providers(name,base_url,api_key,provider_type)
             VALUES($1,$2,'synthetic-avatar-key',$3) RETURNING id",
        )
        .bind(format!("Synthetic portrait {tag}"))
        .bind(base)
        .bind(driver)
        .fetch_one(pool)
        .await?;
        let model: i32 = sqlx::query_scalar(
            "INSERT INTO llms(llm_provider_id,code,llm_name,label,primary_capability,output_image,
                              cost_per_input_token,cost_per_output_token)
             VALUES($1,$2,$3,'Synthetic caller image','image_generation',true,1,2) RETURNING id",
        )
        .bind(provider)
        .bind(format!("portrait-{tag}"))
        .bind(model_name)
        .fetch_one(pool)
        .await?;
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
    /// A catalogue must neither hold a reservation nor wait for another
    /// user's reservation when checking which image tools are available.
    pub(crate) async fn check_catalogue_locks(
        &self,
        pool: &PgPool,
        listing: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        key: &crate::core::params::crypto::Encryption,
    ) -> Result<(), sqlx::Error> {
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut **listing)
            .await?;
        let mut other = pool.begin().await?;
        sqlx::query(
            "SELECT p.id FROM public.llms m JOIN public.llm_providers p ON p.id=m.llm_provider_id
             WHERE p.id=$1 AND m.id=$2 FOR NO KEY UPDATE OF p,m NOWAIT",
        )
        .bind(self.provider)
        .bind(self.model)
        .fetch_one(&mut *other)
        .await?;
        let check = crate::app::services::team_directory::approval::dispatch::check_available(
            listing, key, self.agent,
        );
        tokio::pin!(check);
        loop {
            tokio::select! {
                result = &mut check => {
                    result.expect("image catalogue lookup");
                    break;
                }
                blocked = sqlx::query_scalar::<_, bool>(
                    "SELECT pg_backend_pid()=ANY(pg_blocking_pids($1))",
                ).bind(pid).fetch_one(&mut *other) => {
                    assert!(!blocked?, "catalogue waited for provider admission");
                    tokio::task::yield_now().await;
                }
            }
        }
        other.rollback().await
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
