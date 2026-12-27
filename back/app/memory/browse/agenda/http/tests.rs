use super::*;
use crate::{
    app::memory::router::tests::seed_agent,
    core::{
        database,
        params::{self, crypto::Encryption},
        settings::Settings,
    },
};
use chrono::{TimeDelta, TimeZone};
use serde_json::Value;
use jsonwebtoken::{EncodingKey, Header, encode};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_memory_agenda_http() -> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (agent, user, email) = seed_agent(&mut tx).await?;
    let (peer, _, _) = seed_agent(&mut tx).await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("agenda-{}", Uuid::new_v4().simple()))
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
                 SELECT $1,id FROM public.privileges WHERE code='MEMORY_ACCESS'",
    )
    .bind(role)
    .execute(&mut *tx)
    .await?;
    let day = Uuid::new_v4();
    let recurring = Uuid::new_v4();
    for (id, owner, anchor, expired) in [
        (day, agent, json!({"month":3,"day":29}), false),
        (recurring, agent, json!({"hour":14,"minute":15}), false),
        (Uuid::new_v4(), peer, json!({"day":29}), false),
        (Uuid::new_v4(), agent, json!({"day":29}), true),
    ] {
        sqlx::query(
            "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash,temporal,search_text,valid_until)
             VALUES($1,$2,$1::uuid::text,'Sample date',repeat('0',64),$3,repeat('é',1300),
                    CASE WHEN $4 THEN now()-interval '1 minute' END)",
        ).bind(id).bind(owner).bind(anchor).bind(expired).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")?;
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let key = params::auth_key(&pool, &encryption).await?;
    let token = encode(
        &Header::default(),
        &json!({"sub":email,"user_id":user,"role_id":role,
        "exp":Utc::now().timestamp()+120}),
        &EncodingKey::from_secret(key.as_bytes()).expect("valid test signing key"),
    )?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/api/memory/agenda", listener.local_addr()?);
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: Some(encryption),
        shutdown: CancellationToken::new(),
    };
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            crate::app::memory::routes().with_state(state),
        )
        .await
    });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder().no_proxy().build()?;
    let zone = timezone_name().parse::<Tz>()?;
    let start = zone
        .with_ymd_and_hms(2026, 3, 29, 0, 0, 0)
        .single()
        .unwrap()
        .to_utc();
    let end = zone
        .with_ymd_and_hms(2026, 3, 31, 0, 0, 0)
        .single()
        .unwrap()
        .to_utc();
    let request = |owner: i32, until: DateTime<Utc>| {
        client.get(&url).bearer_auth(&token).query(&[
            ("agent_id", owner.to_string()),
            ("start", start.to_rfc3339()),
            ("end", until.to_rfc3339()),
        ])
    };
    assert_eq!(
        request(peer, end).send().await?.status(),
        StatusCode::NOT_FOUND
    );
    for invalid in [start, start - TimeDelta::days(1)] {
        assert_eq!(
            request(agent, invalid).send().await?.status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let full: Value = request(agent, end)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(full["complete"], true);
    let rows = full["items"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["memory_id"], json!(day));
    let identity = format!("memory://{day}/occurrences/{}", start.to_rfc3339());
    assert_eq!(
        rows[0]["id"],
        json!(Uuid::new_v5(&Uuid::NAMESPACE_URL, identity.as_bytes()))
    );
    assert_eq!(
        rows[0]["end"],
        json!(
            zone.with_ymd_and_hms(2026, 3, 30, 0, 0, 0)
                .single()
                .unwrap()
                .to_utc()
        )
    );
    assert_eq!(rows[0]["all_day"], true);
    assert_eq!(rows[0]["excerpt"], "é".repeat(1200));
    assert_eq!(rows[1]["memory_id"], json!(recurring));
    assert_eq!(rows[2]["memory_id"], json!(recurring));
    assert_ne!(rows[1]["id"], rows[2]["id"]);
    let compact: Value = request(agent, end)
        .query(&[("include_excerpt", "false")])
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    for (compact, full) in compact["items"].as_array().unwrap().iter().zip(rows) {
        assert_eq!(compact["excerpt"], "");
        assert_eq!(compact["id"], full["id"]);
    }
    sqlx::query("UPDATE public.memory_items SET deleted_at=now() WHERE id=$1")
        .bind(day)
        .execute(&pool)
        .await?;
    let reopened: Value = request(agent, end)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(reopened["items"].as_array().unwrap().len(), 2);
    sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash,temporal)
        SELECT gen_random_uuid(),$1,gen_random_uuid()::text,'Dense date',repeat('0',64),jsonb_build_object('minute',30)
        FROM generate_series(1,14)")
        .bind(agent).execute(&pool).await?;
    let dense: Value = request(agent, start + TimeDelta::days(33))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    assert_eq!(dense["complete"], true);
    let events = dense["items"].as_array().unwrap();
    assert!(events.len() > 10_000);
    assert!(
        events.windows(2).all(|pair| {
            pair[0]["start"].as_str().unwrap() <= pair[1]["start"].as_str().unwrap()
        })
    );
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
        .bind(role)
        .execute(&pool)
        .await?;
    assert_eq!(
        request(agent, end).send().await?.status(),
        StatusCode::FORBIDDEN
    );
    server.abort();
    Ok(())
}
