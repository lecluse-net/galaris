use reqwest::Client;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;

async fn user(pool: &PgPool, codes: &[&str]) -> (i32, String) {
    let uid = Uuid::new_v4().simple();
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email, hashed_password, is_active)
         VALUES ($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("dashboard-{uid}@example.invalid"))
    .fetch_one(pool)
    .await
    .unwrap();
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles (code) VALUES ($1) RETURNING id")
        .bind(format!("dashboard-{uid}"))
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO public.role_privileges (role_id, privilege_id)
         SELECT $1,id FROM public.privileges WHERE code = ANY($2)",
    )
    .bind(role)
    .bind(codes)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.assignments (user_id, role_id, is_default) VALUES ($1,$2,true)",
    )
    .bind(user)
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
    let token = format!("ut_{}", Uuid::new_v4());
    sqlx::query(
        "INSERT INTO public.user_tokens (user_id, token_encrypted, token_hash, enabled)
         VALUES ($1,'synthetic',$2,true)",
    )
    .bind(user)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(pool)
    .await
    .unwrap();
    (user, token)
}

async fn agent(pool: &PgPool, owner: i32, title: i32, name: &str) -> i32 {
    sqlx::query_scalar(
        "INSERT INTO public.agents
             (user_id, title_id, code, first_name, last_name, job_title, avatar)
         VALUES ($1,$2,$3,$4,'Reporting','Synthetic role',decode('01','hex')) RETURNING id",
    )
    .bind(owner)
    .bind(title)
    .bind(format!("dashboard-{}", Uuid::new_v4().simple()))
    .bind(name)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn work(
    pool: &PgPool,
    agent: Option<i32>,
    at: &str,
    status: &str,
    details: Option<Value>,
    archived: bool,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO public.work (id, label, agent_id, created_at, ai, status, data, cost, deleted_at)
         VALUES ($1,'Synthetic work',$2,$3::text::timestamptz,false,$4::text::workstatus,
                 $5,0,CASE WHEN $6 THEN now() END)
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(agent)
    .bind(at)
    .bind(status)
    .bind(details)
    .bind(archived)
    .fetch_one(pool)
    .await
    .unwrap()
}

struct Call<'a> {
    work: Option<Uuid>,
    agent: Option<i32>,
    llm: Option<i32>,
    at: &'a str,
    status: &'a str,
    error: Option<&'a str>,
    model: &'a str,
    tokens: i32,
    cost: f64,
    duration: f64,
}

async fn call(pool: &PgPool, call: Call<'_>) {
    sqlx::query(
        "INSERT INTO public.llm_calls (
            id, work_id, agent_id, llm_id, started_at, created_at, updated_at, status, error,
            provider_name, effective_model, requested_model, stream, request_messages, prompt,
            system_prompt, response_text, reasoning, tool_calls, usage, input_tokens, output_tokens,
            total_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens, cost, inference_cost, duration
         ) VALUES (
            $1,$2,$3,$4,$5::text::timestamptz,$5::text::timestamptz,$5::text::timestamptz,$6,$7,
            'Synthetic runtime',$8,'requested-model',false,'[]','','','','','[]','{}',
            $9 - 1,1,$9,0,0,0,$10,$10 * 2,$11
         )",
    )
    .bind(Uuid::new_v4())
    .bind(call.work)
    .bind(call.agent)
    .bind(call.llm)
    .bind(call.at)
    .bind(call.status)
    .bind(call.error)
    .bind(call.model)
    .bind(call.tokens)
    .bind(call.cost)
    .bind(call.duration)
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_dashboard_reports_local_months_with_live_management_scope_and_physical_costs() {
    let pool = PgPoolOptions::new()
        .connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(database, "rust_test");
    let (owner, scoped) = user(&pool, &[ACCESS]).await;
    let (_, global) = user(&pool, &[ACCESS, "AGENT_MANAGE_ALL"]).await;
    let (_, empty) = user(&pool, &[ACCESS]).await;
    let (foreign, denied) = user(&pool, &[]).await;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles (label, gender) VALUES ('Report','N') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let first = agent(&pool, owner, title, "Primary").await;
    let zero = agent(&pool, owner, title, "Zero").await;
    let other = agent(&pool, foreign, title, "Other").await;
    let archived = agent(&pool, owner, title, "Archived").await;
    sqlx::query("UPDATE public.agents SET deleted_at = now() WHERE id = $1")
        .bind(archived)
        .execute(&pool)
        .await
        .unwrap();
    let provider: i32 = sqlx::query_scalar(
        "INSERT INTO public.llm_providers (name, base_url) VALUES ($1,'https://provider.example.invalid') RETURNING id",
    )
    .bind(format!("Dashboard {}", Uuid::new_v4()))
    .fetch_one(&pool)
    .await
    .unwrap();
    let model: i32 = sqlx::query_scalar(
        "INSERT INTO public.llms (llm_provider_id, code, llm_name, label, is_subscription)
         VALUES ($1,'dashboard-probe','dashboard-probe','Published label',true)
         RETURNING id",
    )
    .bind(provider)
    .fetch_one(&pool)
    .await
    .unwrap();

    // July in Paris starts June 30 at 22:00 UTC, not the next midnight in UTC.
    let before = "2062-06-30T21:59:59Z";
    let start = "2062-06-30T22:00:00Z";
    let end = "2062-07-31T22:00:00Z";
    let prior = work(&pool, Some(first), before, "ERROR", None, false).await;
    let success = work(&pool, Some(first), start, "SUCCESS", None, false).await;
    work(
        &pool,
        Some(first),
        start,
        "SUCCESS",
        Some(json!({"objective_blocker":"synthetic"})),
        false,
    )
    .await;
    work(
        &pool,
        Some(first),
        start,
        "ERROR",
        Some(json!({"plan_skipped":true})),
        false,
    )
    .await;
    work(
        &pool,
        Some(first),
        "2060-01-01T10:00:00Z",
        "SUCCESS",
        None,
        true,
    )
    .await;
    work(&pool, Some(other), start, "SUCCESS", None, false).await;
    work(
        &pool,
        Some(other),
        "2061-08-03T10:00:00Z",
        "SUCCESS",
        None,
        false,
    )
    .await;
    work(&pool, Some(first), end, "SUCCESS", None, false).await;
    for (work, agent, llm, at, status, error, output, tokens, cost, duration) in [
        (
            Some(prior),
            None,
            None,
            before,
            "error",
            None,
            "",
            12,
            1.0,
            4.0,
        ),
        (
            Some(success),
            None,
            Some(model),
            start,
            "completed",
            None,
            "",
            20,
            2.0,
            6.0,
        ),
        (
            None,
            Some(first),
            Some(model),
            start,
            "running",
            None,
            "",
            30,
            3.0,
            999.0,
        ),
        (
            None,
            Some(first),
            None,
            "2062-07-13T22:30:00Z",
            "completed",
            Some("synthetic"),
            "effective-fallback",
            10,
            1.0,
            2.0,
        ),
        // An explicitly attributed call never inherits the owner of the linked work.
        (
            Some(success),
            Some(other),
            None,
            start,
            "completed",
            None,
            "",
            40,
            4.0,
            8.0,
        ),
        (
            None,
            None,
            None,
            start,
            "completed",
            None,
            "",
            50,
            5.0,
            10.0,
        ),
        (
            None,
            Some(first),
            None,
            end,
            "completed",
            None,
            "",
            900,
            1000.0,
            10.0,
        ),
    ] {
        call(
            &pool,
            Call {
                work,
                agent,
                llm,
                at,
                status,
                error,
                model: output,
                tokens,
                cost,
                duration,
            },
        )
        .await;
    }

    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api/dashboard", listener.local_addr().unwrap());
    let app = routes_for(chrono_tz::Europe::Paris).with_state(state);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = Client::builder().no_proxy().build().unwrap();
    let request = |month: &str| client.get(format!("{url}?month={month}"));
    let july = "2062-07";
    assert_eq!(
        request(july).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(july)
            .bearer_auth(&denied)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        request("invalid")
            .bearer_auth(&denied)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    for malformed in ["", "2062-7", "2062-13", "0000-06", "9999-12"] {
        assert_eq!(
            request(malformed)
                .bearer_auth(&scoped)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let bad_format = request("2062-7").bearer_auth(&scoped).send().await.unwrap();
    let bad_format: Value = serde_json::from_str(&bad_format.text().await.unwrap()).unwrap();
    assert_eq!(
        bad_format,
        json!({"detail":[{
            "type":"string_pattern_mismatch",
            "loc":["query", "month"],
            "msg":r"String should match pattern '^\d{4}-(0[1-9]|1[0-2])$'"
        }]})
    );
    let bad_year = request("9999-12")
        .bearer_auth(&scoped)
        .send()
        .await
        .unwrap();
    let bad_year: Value = serde_json::from_str(&bad_year.text().await.unwrap()).unwrap();
    assert_eq!(bad_year["detail"], "year must be in 1..9999, not 10000");

    let body = request(july).bearer_auth(&scoped).send().await.unwrap();
    assert_eq!(
        body.status(),
        StatusCode::OK,
        "{}",
        body.text().await.unwrap()
    );
    let response: Value = serde_json::from_str(&body.text().await.unwrap()).unwrap();
    let unicode_month = "٢٠6٢-07";
    let unicode = request(unicode_month)
        .bearer_auth(&scoped)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let unicode: Value = serde_json::from_str(&unicode.text().await.unwrap()).unwrap();
    assert_eq!(unicode["month"], unicode_month);
    assert_eq!(unicode["totals"], response["totals"]);
    assert_eq!(unicode["previous_totals"], response["previous_totals"]);
    assert_eq!(unicode["available_months"][0], unicode_month);
    let repeated_url = format!("{url}?month=2062-13&month={july}");
    let repeated = client
        .get(repeated_url)
        .bearer_auth(&scoped)
        .send()
        .await
        .unwrap();
    assert_eq!(repeated.status(), StatusCode::OK);
    let (published, fallback) = (&response["daily_usage"][0], &response["daily_usage"][1]);
    assert_eq!(response["month"], july);
    assert_eq!(response["totals"]["work_items"], 3);
    assert_eq!(response["totals"]["successful_work_items"], 1);
    assert_eq!(response["totals"]["work_errors"], 0);
    assert_eq!(response["totals"]["llm_calls"], 3);
    assert_eq!(response["totals"]["llm_errors"], 1);
    assert_eq!(response["totals"]["incidents"], 1);
    assert_eq!(response["totals"]["tokens"], 60);
    assert_eq!(response["totals"]["cost"].as_f64(), Some(6.0));
    assert_eq!(response["totals"]["inference_cost"].as_f64(), Some(12.0));
    assert_eq!(
        response["totals"]["average_llm_duration"].as_f64(),
        Some(4.0)
    );
    assert!(
        (response["totals"]["work_success_rate"].as_f64().unwrap() - 100.0 / 3.0).abs() < 1e-10
    );
    assert!((response["totals"]["llm_success_rate"].as_f64().unwrap() - 200.0 / 3.0).abs() < 1e-10);
    assert_eq!(response["previous_totals"]["work_items"], 1);
    assert_eq!(response["previous_totals"]["incidents"], 2);
    assert_eq!(published["date"], "2062-07-01");
    assert_eq!(published["llm_key"], format!("llm:{model}"));
    assert_eq!(published["llm_label"], "Published label");
    assert!(
        published["provider_name"]
            .as_str()
            .unwrap()
            .starts_with("Dashboard ")
    );
    assert_eq!(published["calls"], 2);
    assert_eq!(published["input_tokens"], 48);
    assert_eq!(published["output_tokens"], 2);
    assert_eq!(fallback["date"], "2062-07-14");
    assert_eq!(
        fallback["llm_key"],
        "model:Synthetic runtime:effective-fallback"
    );
    assert_eq!(fallback["errors"], 1);
    assert_eq!(response["agents"].as_array().unwrap().len(), 2);
    assert_eq!(response["agents"][0]["agent_id"], first);
    assert_eq!(response["agents"][0]["agent_name"], "Primary Reporting");
    assert_eq!(response["agents"][0]["job_title"], "Synthetic role");
    assert_eq!(response["agents"][0]["has_avatar"], true);
    assert_eq!(response["agents"][1]["agent_id"], zero);
    assert_eq!(response["agents"][1]["work_items"], 0);
    let months = response["available_months"].as_array().unwrap();
    assert!(months.contains(&json!("2062-06")));
    assert!(!months.contains(&json!("2061-08")));
    assert!(!months.contains(&json!("2060-01")));
    assert!(
        months
            .windows(2)
            .all(|pair| pair[0].as_str() > pair[1].as_str())
    );

    sqlx::query("UPDATE public.llms SET is_subscription = false WHERE id = $1")
        .bind(model)
        .execute(&pool)
        .await
        .unwrap();
    let without_subscription = request(july).bearer_auth(&scoped).send().await.unwrap();
    let without_subscription: Value =
        serde_json::from_str(&without_subscription.text().await.unwrap()).unwrap();
    assert_eq!(without_subscription, response);
    sqlx::query("UPDATE public.llms SET deleted_at = now() WHERE id = $1")
        .bind(model)
        .execute(&pool)
        .await
        .unwrap();
    let without_catalogue_model = request(july).bearer_auth(&scoped).send().await.unwrap();
    let without_catalogue_model: Value =
        serde_json::from_str(&without_catalogue_model.text().await.unwrap()).unwrap();
    assert_eq!(without_catalogue_model["totals"], response["totals"]);
    assert_eq!(
        without_catalogue_model["daily_usage"][0]["llm_key"],
        format!("llm:{model}")
    );
    assert_eq!(
        without_catalogue_model["daily_usage"][0]["llm_label"],
        "requested-model"
    );
    assert_eq!(
        without_catalogue_model["daily_usage"][0]["provider_name"],
        "Synthetic runtime"
    );

    let global_body: Value = serde_json::from_str(
        &request(july)
            .bearer_auth(&global)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(global_body["totals"]["work_items"], 4);
    assert_eq!(global_body["totals"]["llm_calls"], 5);
    assert_eq!(global_body["totals"]["cost"].as_f64(), Some(15.0));
    assert!(
        global_body["available_months"]
            .as_array()
            .unwrap()
            .contains(&json!("2061-08"))
    );

    let default_body: Value = serde_json::from_str(
        &client
            .get(&url)
            .bearer_auth(&empty)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
    )
    .unwrap();
    let current = Utc::now()
        .with_timezone(&chrono_tz::Europe::Paris)
        .format("%Y-%m")
        .to_string();
    assert_eq!(default_body["month"], current);
    let empty_body: Value = serde_json::from_str(
        &request(july)
            .bearer_auth(&empty)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(empty_body["totals"], empty_body["previous_totals"]);
    assert_eq!(empty_body["totals"]["work_items"], 0);
    assert_eq!(empty_body["daily_usage"], json!([]));
    assert_eq!(empty_body["agents"], json!([]));
    assert_eq!(empty_body["available_months"], json!([july, current]));

    sqlx::query("UPDATE public.assignments SET deleted_at = now() WHERE user_id = $1")
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        request(july)
            .bearer_auth(&scoped)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    server.abort();
}
