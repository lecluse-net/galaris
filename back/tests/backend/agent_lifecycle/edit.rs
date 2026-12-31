use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use axum::http::StatusCode;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::app::agent::{edit::routes, management_read};
use crate::core::http::AppState;

static LATE_FAILURE_REACHED: AtomicBool = AtomicBool::new(false);

async fn principal(
    db: &mut PgConnection,
    tag: &str,
    privileges: &[&str],
) -> Result<(i32, String), sqlx::Error> {
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("agent-edit-{tag}@example.invalid"))
    .fetch_one(&mut *db)
    .await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO roles(code) VALUES($1) RETURNING id")
        .bind(format!("agent-edit-{tag}"))
        .fetch_one(&mut *db)
        .await?;
    let grants = sqlx::query(
        "INSERT INTO role_privileges(role_id,privilege_id)
        SELECT $1,id FROM privileges WHERE code=ANY($2)",
    )
    .bind(role)
    .bind(privileges)
    .execute(&mut *db)
    .await?;
    assert_eq!(grants.rows_affected(), privileges.len() as u64);
    sqlx::query("INSERT INTO assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(id)
        .bind(role)
        .execute(&mut *db)
        .await?;
    let token = format!("ut_agent_edit_{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO user_tokens(user_id,label,token_encrypted,token_hash,enabled)
        VALUES($1,'Synthetic Agent edit','synthetic',$2,true)",
    )
    .bind(id)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(db)
    .await?;
    Ok((id, token))
}

fn late_skill_failure(db: &mut PgConnection, id: i32) -> BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(async move {
        let must_fail: bool =
            sqlx::query_scalar("SELECT first_name='Synthetic fail' FROM public.agents WHERE id=$1")
                .bind(id)
                .fetch_one(db)
                .await?;
        if must_fail {
            LATE_FAILURE_REACHED.store(true, Ordering::SeqCst);
            return Err(sqlx::Error::Protocol(
                "synthetic replayable failure after Agent projections".into(),
            ));
        }
        Ok(())
    })
}

async fn expect(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, expected, "{body}");
    serde_json::from_str(&body).unwrap()
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_agent_edit_http_keeps_omissions_and_rolls_back_manager_and_memberships()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let tag = Uuid::new_v4().simple().to_string();
    let mut tx = pool.begin().await?;
    let (owner, owner_token) = principal(&mut tx, &format!("old-{tag}"), &["AGENT_EDIT"]).await?;
    let (next, next_token) = principal(&mut tx, &format!("next-{tag}"), &["AGENT_EDIT"]).await?;
    let (admin, admin_token) = principal(
        &mut tx,
        &format!("admin-{tag}"),
        &[
            "AGENT_EDIT",
            "AGENT_MANAGE_ALL",
            "TEAM_ACCESS",
            "TEAM_MEMBERS_EDIT",
        ],
    )
    .await?;
    let (_, reader_token) = principal(&mut tx, &format!("reader-{tag}"), &["AGENT_ACCESS"]).await?;
    let title: i32 =
        sqlx::query_scalar("INSERT INTO titles(label,gender) VALUES('Synthetic','F') RETURNING id")
            .fetch_one(&mut *tx)
            .await?;
    let profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,created_at,updated_at)
        VALUES($1,'Synthetic profile',now(),now()) RETURNING id",
    )
    .bind(format!("edit-{tag}"))
    .fetch_one(&mut *tx)
    .await?;
    let team: i32 = sqlx::query_scalar("INSERT INTO agent_groups(name) VALUES($1) RETURNING id")
        .bind(format!("Synthetic Agent editor team {tag}"))
        .fetch_one(&mut *tx)
        .await?;
    let code = format!("edit-{tag}");
    let id: i32 = sqlx::query_scalar("INSERT INTO agents(user_id,authorization_version,title_id,code,first_name,last_name,
        personality,job_description,job_title,profile_id,fallback_profile_id,agent_driver)
        VALUES($1,9,$2,$3,'Synthetic first','Original','<p>Baseline</p>','<p>Job</p>','Title',$4,$4,'internal') RETURNING id")
        .bind(owner).bind(title).bind(&code).bind(profile).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO agent_teams(agent_id,team_id) VALUES($1,$2)")
        .bind(id)
        .bind(team)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    use crate::app::agent::lifecycle::{CHANGES, UPDATED};
    crate::subscribe_agent_events();
    let failure = CHANGES.on(UPDATED, move |event| {
        if event.data == id {
            event.apply(late_skill_failure);
        }
    });
    let state = AppState {
        pool: pool.clone(),
        secure_cookies: false,
        encryption: None,
        shutdown: CancellationToken::new(),
    };
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}/api/agents/{id}", listener.local_addr()?);
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            routes()
                .merge(management_read::routes())
                .with_state(state),
        )
        .await
    });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()?;
    let edit = |token: &str, body: Value| client.put(&origin).bearer_auth(token).json(&body);
    let get = |token: &str| client.get(&origin).bearer_auth(token);
    let revision = || {
        sqlx::query_as::<_, (i32, i32)>(
            "SELECT user_id,authorization_version FROM agents WHERE id=$1",
        )
        .bind(id)
        .fetch_one(&pool)
    };
    expect(
        client.put(&origin).json(&json!({})),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    expect(
        edit(&reader_token, json!({"job_title":"Denied"})),
        StatusCode::FORBIDDEN,
    )
    .await;
    expect(
        edit(&next_token, json!({"job_title":"Denied"})),
        StatusCode::FORBIDDEN,
    )
    .await;
    expect(
        edit(&owner_token, json!({"user_id":next})),
        StatusCode::FORBIDDEN,
    )
    .await;
    expect(
        edit(&owner_token, json!({"team_ids":[]})),
        StatusCode::FORBIDDEN,
    )
    .await;
    expect(
        edit(&admin_token, json!({"user_id":null})),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    expect(
        edit(
            &owner_token,
            json!({"code":"another-code","last_name":"Rejected"}),
        ),
        StatusCode::BAD_REQUEST,
    )
    .await;
    expect(
        edit(&owner_token, json!({"agent_driver":"claude_embedded"})),
        StatusCode::BAD_REQUEST,
    )
    .await;
    expect(
        edit(&owner_token, json!({"personality":null})),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(revision().await?, (owner, 9));

    let changed = expect(
        edit(
            &owner_token,
            json!({
                "code":format!(" {code} "),"last_name":null,"profile_id":null,
                "personality":null,"job_title":"","agent_driver":" internal ",
            }),
        )
        .header("x-editorial-profile-version", "1"),
        StatusCode::OK,
    )
    .await;
    assert_eq!(changed["code"], code);
    assert_eq!(changed["last_name"], "");
    assert_eq!(changed["profile_id"], Value::Null);
    assert_eq!(changed["personality"], Value::Null);
    assert_eq!(changed["job_title"], Value::Null);
    assert_eq!(changed["fallback_profile_id"], profile);
    assert_eq!(changed["job_description"], "<p>Job</p>");
    assert_eq!(changed["team_ids"], json!([team]));
    assert_eq!(revision().await?, (owner, 9));
    assert_eq!(expect(get(&owner_token), StatusCode::OK).await, changed);

    let profile_jobs = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM memory_automation_jobs
             WHERE kind='source_projection' AND payload->>'source_kind'='agent'
               AND payload->>'source_id'=$1 AND payload->>'action'='upsert'",
        )
        .bind(id.to_string())
        .fetch_one(&pool)
    };
    assert_eq!(profile_jobs().await?, 1);

    let late_skill: i32 = sqlx::query_scalar(
        "INSERT INTO skills(code,label) VALUES($1,'Synthetic late skill') RETURNING id",
    )
    .bind(format!("edit-{tag}"))
    .fetch_one(&pool)
    .await?;
    let failed = expect(edit(&admin_token, json!({
        "first_name":"Synthetic fail","user_id":next,"team_ids":[],"fallback_profile_id":null,
    })), StatusCode::INTERNAL_SERVER_ERROR).await;
    CHANGES.off(failure);
    assert!(LATE_FAILURE_REACHED.load(Ordering::SeqCst));
    assert!(!failed.to_string().contains("replayable"));
    assert_eq!(revision().await?, (owner, 9));
    assert_eq!(expect(get(&owner_token), StatusCode::OK).await, changed);
    let rolled_back: (i64, i64) = sqlx::query_as(
        "SELECT
        (SELECT count(*) FROM agent_skills WHERE agent_id=$1 AND skill_id=$2),
        (SELECT count(*) FROM team_audit WHERE action='team.agent' AND created_by=$3)",
    )
    .bind(id)
    .bind(late_skill)
    .bind(admin)
    .fetch_one(&pool)
    .await?;
    assert_eq!(rolled_back, (0, 0));
    assert_eq!(profile_jobs().await?, 1);

    let transferred = expect(
        edit(&admin_token, json!({"user_id":next,"team_ids":[]})),
        StatusCode::OK,
    )
    .await;
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM agent_skills WHERE agent_id=$1 AND skill_id=$2)",
    )
    .bind(id)
    .bind(late_skill)
    .fetch_one(&pool)
    .await?);
    assert_eq!(profile_jobs().await?, 2);
    assert_eq!(transferred["user_id"], next);
    assert_eq!(transferred["team_ids"], json!([]));
    assert_eq!(revision().await?, (next, 10));
    let projections = || sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM memory_automation_jobs
         WHERE kind='source_projection' AND payload->>'source_kind'='agent' AND payload->>'source_id'=$1",
    )
    .bind(id.to_string())
    .fetch_one(&pool);
    let staged = projections().await?;
    assert!(staged > 0);
    assert_eq!(
        expect(edit(&admin_token, json!({"user_id":next})), StatusCode::OK).await,
        transferred
    );
    assert_eq!(revision().await?, (next, 10));
    assert_eq!(projections().await?, staged);
    expect(
        edit(&owner_token, json!({"first_name":"Stale owner"})),
        StatusCode::FORBIDDEN,
    )
    .await;
    expect(
        edit(&next_token, json!({"first_name":"New manager"})),
        StatusCode::OK,
    )
    .await;
    sqlx::query("UPDATE assignments SET deleted_at=now() WHERE user_id=$1")
        .bind(next)
        .execute(&pool)
        .await?;
    expect(
        edit(&next_token, json!({"first_name":"Revoked manager"})),
        StatusCode::FORBIDDEN,
    )
    .await;
    expect(edit(&admin_token, json!({"user_id":owner})), StatusCode::OK).await;
    assert_eq!(revision().await?, (owner, 11));
    let recovered = expect(get(&owner_token), StatusCode::OK).await;
    assert_eq!(recovered["first_name"], "New manager");
    assert_eq!(recovered["fallback_profile_id"], profile);
    assert_eq!(recovered["team_ids"], json!([]));
    assert!(
        !recovered
            .as_object()
            .unwrap()
            .contains_key("authorization_version")
    );
    server.abort();
    Ok(())
}
