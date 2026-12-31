use axum::{http::{HeaderMap, StatusCode}, response::IntoResponse};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::app::agent::manager_transfer::{Manager, ProjectTransfer, transfer_in};
use crate::{
    app::services::deferred::{self, Context, Function, Phase, Scope},
    core::{crypto::Encryption, http::AppState, user::Actor},
};

async fn user(
    db: &mut Transaction<'_, Postgres>, label: &str, active: bool, privileges: &[&str],
) -> Result<(i32, String), sqlx::Error> {
    let user = sqlx::query_scalar("INSERT INTO public.users(email,hashed_password,is_active)
        VALUES($1,'synthetic',$2) RETURNING id")
        .bind(format!("{label}@example.invalid")).bind(active).fetch_one(&mut **db).await?;
    if !privileges.is_empty() {
        let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
            .bind(label).fetch_one(&mut **db).await?;
        let grants = sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id)
            SELECT $1,id FROM public.privileges WHERE code=ANY($2)")
            .bind(role).bind(privileges).execute(&mut **db).await?;
        assert_eq!(grants.rows_affected(), privileges.len() as u64);
        sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
            .bind(user).bind(role).execute(&mut **db).await?;
    }
    let token = format!("ut_synthetic_transfer_{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO public.user_tokens(user_id,label,token_encrypted,token_hash,enabled)
        VALUES($1,'Synthetic manager transfer','synthetic',$2,true)")
        .bind(user).bind(hex::encode(Sha256::digest(token.as_bytes())))
        .execute(&mut **db).await?;
    Ok((user, token))
}

const PROOF: &str = "fixture.agent-manager-projection";

fn record_projection(
    db: &mut PgConnection, agent: i32, before: i32, after: i32,
) -> BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(async move {
        let version: i32 = sqlx::query_scalar(
            "SELECT authorization_version FROM public.agents WHERE id=$1 AND user_id=$2",
        ).bind(agent).bind(after).fetch_one(&mut *db).await?;
        sqlx::query("INSERT INTO public.team_audit(action,details,created_by) VALUES($1,$2,$3)")
            .bind(PROOF).bind(json!({"agent":agent,"before":before,"after":after,"version":version}))
            .bind(after).execute(db).await?;
        Ok(())
    })
}

fn failed_projection(
    db: &mut PgConnection, agent: i32, before: i32, after: i32,
) -> BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(async move {
        record_projection(db, agent, before, after).await?;
        Err(sqlx::Error::Protocol("synthetic manager projection failure".into()))
    })
}

async fn edit(
    pool: &PgPool, actor: &Actor, agent: i32, manager: i32, project: ProjectTransfer,
) -> Result<Manager, StatusCode> {
    let mut db = pool.begin().await.unwrap();
    match transfer_in(&mut db, actor, &HeaderMap::new(), agent, manager, project).await {
        Ok(value) => { db.commit().await.unwrap(); Ok(value) }
        Err(error) => { db.rollback().await.unwrap(); Err(error.into_response().status()) }
    }
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_agent_manager_transfer_rejects_stale_services_permits_after_aba()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let database: String = sqlx::query_scalar("SELECT current_database()").fetch_one(&pool).await?;
    assert_eq!(database, "rust_test");
    let tag = Uuid::new_v4().simple().to_string();
    let mut db = pool.begin().await?;
    let (manager, manager_token) = user(&mut db, &format!("mgr-{tag}"), true, &["AGENT_EDIT"]).await?;
    let (global, global_token) = user(&mut db, &format!("global-{tag}"), true,
        &["AGENT_EDIT","AGENT_MANAGE_ALL"]).await?;
    let (new, new_token) = user(&mut db, &format!("new-{tag}"), true, &["AGENT_EDIT"]).await?;
    let (inactive, _) = user(&mut db, &format!("inactive-{tag}"), false, &[]).await?;
    let title: i32 = sqlx::query_scalar("INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id")
        .fetch_one(&mut *db).await?;
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(user_id,title_id,code,first_name,last_name,authorization_version)
        VALUES($1,$2,$3,'Synthetic','Managed',7) RETURNING id",
    ).bind(manager).bind(title).bind(format!("transfer-{tag}")).fetch_one(&mut *db).await?;
    let service_code = format!("transfer-service-{tag}");
    let service: i32 = sqlx::query_scalar("INSERT INTO public.services(code,label,description,connection_schema)
        VALUES($1,'Synthetic','','{}') RETURNING id")
        .bind(&service_code).fetch_one(&mut *db).await?;
    let connection: i32 = sqlx::query_scalar("INSERT INTO public.connections(service_id,agent_id,active)
        VALUES($1,$2,true) RETURNING id")
        .bind(service).bind(agent).fetch_one(&mut *db).await?;
    let encryption = Encryption::from_master_key(Some("synthetic manager permit secret for integration tests"), false)?;
    let permit = Uuid::new_v4();
    let context = format!("synthetic:{tag}");
    let proof = hex::encode(encryption.authenticate(b"galaris-action-v1:", b"{}"));
    sqlx::query("INSERT INTO public.service_action_authorizations(id,operation_key,agent_id,approver_user_id,
        service_id,connection_id,source,capability_kind,capability_name,runtime,context_key,fingerprint,
        configuration_fingerprint,policy_source,mode,status,decision_source,policy_version,preview,claimed_at,expires_at)
        VALUES($1,$2,$3,$4,$5,$6,'mcp','tool','sound_generate','internal',$7,$2,$8,'software','ask',
        'executing','human',7,'Synthetic approved sound',now(),now()+interval '10 minutes')")
        .bind(permit).bind(&tag).bind(agent).bind(manager).bind(service).bind(connection)
        .bind(&context).bind(&proof).execute(&mut *db).await?;
    db.commit().await?;

    let state = AppState { pool: pool.clone(), secure_cookies: false, encryption: None,
        shutdown: CancellationToken::new() };
    let manager_actor = Actor::authenticate(&state,&HeaderMap::new(),&manager_token).await
        .map_err(|error| error.into_response().status().to_string())?;
    let global_actor = Actor::authenticate(&state,&HeaderMap::new(),&global_token).await
        .map_err(|error| error.into_response().status().to_string())?;
    let new_actor = Actor::authenticate(&state,&HeaderMap::new(),&new_token).await
        .map_err(|error| error.into_response().status().to_string())?;
    let configuration = json!({});
    let context = Context { runtime: "internal", context_key: &context, runtime_grant: None,
        configuration: &configuration };
    let scope = Scope { agent, context: &context, function: Function {
        service: &service_code, name:"sound_generate", default_mode:"ask",
    } };
    let permits = || async {
        let mut db = pool.begin().await.unwrap();
        let result = deferred::check_in(&mut db,&encryption,permit,scope,
            &json!({"input":{"operation":"sound_generate"}}),Phase::Bind).await;
        db.rollback().await.unwrap();
        result
    };
    let versions = || sqlx::query_as::<_, Manager>("SELECT user_id,authorization_version FROM public.agents WHERE id=$1")
        .bind(agent).fetch_one(&pool);
    let projections = || sqlx::query_scalar::<_, Value>("SELECT details FROM public.team_audit
        WHERE action=$1 AND details->>'agent'=$2 ORDER BY id")
        .bind(PROOF).bind(agent.to_string()).fetch_all(&pool);

    assert!(permits().await.is_ok());
    assert_eq!(edit(&pool,&manager_actor,agent,new,record_projection).await, Err(StatusCode::FORBIDDEN));
    assert_eq!(edit(&pool,&new_actor,agent,new,record_projection).await, Err(StatusCode::FORBIDDEN));
    assert_eq!(edit(&pool,&global_actor,agent,inactive,record_projection).await, Err(StatusCode::BAD_REQUEST));
    assert_eq!(edit(&pool,&manager_actor,agent,manager,record_projection).await,
        Ok(Manager { user_id:manager, authorization_version:7 }));
    assert!(projections().await?.is_empty());
    assert_eq!(edit(&pool,&global_actor,agent,new,failed_projection).await, Err(StatusCode::INTERNAL_SERVER_ERROR));
    assert_eq!(versions().await?, Manager { user_id:manager, authorization_version:7 });
    assert!(projections().await?.is_empty());
    assert!(permits().await.is_ok());

    let (first, repeated) = tokio::join!(
        edit(&pool,&global_actor,agent,new,record_projection),
        edit(&pool,&global_actor,agent,new,record_projection),
    );
    assert_eq!(first, Ok(Manager { user_id:new, authorization_version:8 }));
    assert_eq!(first,repeated);
    assert!(matches!(permits().await, Err(deferred::Error::Closed)));
    assert_eq!(edit(&pool,&manager_actor,agent,manager,record_projection).await, Err(StatusCode::FORBIDDEN));
    assert_eq!(edit(&pool,&global_actor,agent,manager,record_projection).await,
        Ok(Manager { user_id:manager, authorization_version:9 }));
    assert!(matches!(permits().await, Err(deferred::Error::Closed)));
    assert_eq!(projections().await?, [
        json!({"agent":agent,"before":manager,"after":new,"version":8}),
        json!({"agent":agent,"before":new,"after":manager,"version":9}),
    ]);

    let mut db = pool.begin().await?;
    sqlx::query("DELETE FROM public.team_audit WHERE action=$1 AND details->>'agent'=$2")
        .bind(PROOF).bind(agent.to_string()).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.service_action_authorizations WHERE id=$1").bind(permit).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.connections WHERE id=$1").bind(connection).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.services WHERE id=$1").bind(service).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.agents WHERE id=$1").bind(agent).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.titles WHERE id=$1").bind(title).execute(&mut *db).await?;
    let users = [manager,global,new,inactive];
    sqlx::query("DELETE FROM public.user_tokens WHERE user_id=ANY($1)").bind(&users[..]).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.assignments WHERE user_id=ANY($1)").bind(&users[..]).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.roles WHERE code=ANY($1)")
        .bind(vec![format!("mgr-{tag}"),format!("global-{tag}"),format!("new-{tag}")]).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.users WHERE id=ANY($1)").bind(&users[..]).execute(&mut *db).await?;
    db.commit().await?;
    Ok(())
}
