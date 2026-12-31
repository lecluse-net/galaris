use std::{sync::Arc, time::Duration};

use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::json;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use axum::http::{StatusCode, header};
use chrono::Utc;
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use crate::app::agent::{dialogue, management_read::routes};
use crate::core::{authorize, http::AppState};
use crate::core::{crypto::Encryption, params};

async fn role(
    db: &mut Transaction<'_, Postgres>, name: &str, user: i32, codes: &[&str],
) -> Result<i32, sqlx::Error> {
    let id = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(name)
        .fetch_one(&mut **db)
        .await?;
    let added = sqlx::query("INSERT INTO public.role_privileges(role_id, privilege_id)
        SELECT $1,id FROM public.privileges WHERE code=ANY($2)")
        .bind(id).bind(codes).execute(&mut **db).await?;
    assert_eq!(added.rows_affected(), codes.len() as u64);
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,false)")
        .bind(user).bind(id).execute(&mut **db).await?;
    Ok(id)
}

fn ids(value: &Value) -> Vec<i32> {
    value.as_array().unwrap().iter()
        .map(|row| row["id"].as_i64().unwrap() as i32)
        .collect()
}

async fn payload(request: reqwest::RequestBuilder) -> Result<Value, reqwest::Error> {
    request.send().await?.error_for_status()?.json().await
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_agent_management_http_separates_owner_dialogue_and_live_role_scope()
-> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_agent_events();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let database: String = sqlx::query_scalar("SELECT current_database()").fetch_one(&pool).await?;
    assert_eq!(database, "rust_test");
    let marker = Uuid::new_v4().simple().to_string();
    let owner_email = format!("agent-owner-{marker}@example.invalid");
    let other_email = format!("agent-other-{marker}@example.invalid");
    let driver = format!("isolated-{marker}");
    let mut db = pool.begin().await?;
    let users: Vec<i32> = sqlx::query_scalar("INSERT INTO public.users(email,hashed_password,is_active)
         VALUES($1,'synthetic',true),($2,'synthetic',true) RETURNING id")
        .bind(&owner_email).bind(&other_email).fetch_all(&mut *db).await?;
    let (owner, other) = (users[0], users[1]);
    let local = role(&mut db, &format!("agent-local-{marker}"), owner, &["AGENT_ACCESS"]).await?;
    let global = role(&mut db, &format!("agent-global-{marker}"), owner,
        &["AGENT_EDIT", "AGENT_MANAGE_ALL", "TEAM_ACCESS"]).await?;
    let title: i32 = sqlx::query_scalar("INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id")
        .fetch_one(&mut *db).await?;
    let profiles: Vec<i32> = sqlx::query_scalar("INSERT INTO public.llm_profiles(code,label,created_at,updated_at)
        VALUES($1,'Synthetic profile',now(),now()),($2,'Synthetic alternate',now(),now()) RETURNING id")
        .bind(format!("main-{marker}")).bind(format!("alt-{marker}")).fetch_all(&mut *db).await?;
    let mut agents = Vec::new();
    for (index, (manager, first, last, runtime, archived)) in [
        (owner, "Zoé", "Example", "internal", false),
        (owner, "zoé", "Alpha", "internal", false),
        (other, "Émile", "Peer", &driver, false),
        (other, "Aardvark", "Outside", &driver, false),
        (owner, "Aaron", "Archived", "internal", true),
    ].into_iter().enumerate() {
        let id = sqlx::query_scalar("INSERT INTO public.agents(
            user_id,title_id,code,first_name,last_name,agent_driver,profile_id,fallback_profile_id,
            avatar,personality,job_description,job_title,voice,updated_at,deleted_at
        ) VALUES($1,$2,$3,$4,$5,$6,$7,$8,decode('89504e470d0a1a0a','hex'),
            '<p>Synthetic personality</p>','<p>Synthetic duties</p>','Synthetic operator',
            'tts:15','2025-01-02T03:04:05.120000+01:00',CASE WHEN $9 THEN now() END) RETURNING id")
            .bind(manager).bind(title).bind(format!("agent-{marker}-{index}"))
            .bind(first).bind(last).bind(runtime).bind(profiles[0]).bind(profiles[1]).bind(archived)
            .fetch_one(&mut *db).await?;
        agents.push(id);
    }
    let (own, own_first, peer, hidden, archived) = (agents[0],agents[1],agents[2],agents[3],agents[4]);
    let teams: Vec<i32> = sqlx::query_scalar("INSERT INTO public.agent_groups(name,\"order\",deleted_at)
        VALUES('Shared team',20,NULL),('Earlier team',10,NULL),('Archived team',0,now()) RETURNING id")
        .fetch_all(&mut *db).await?;
    sqlx::query("INSERT INTO public.team_users(team_id,user_id) VALUES($1,$2)")
        .bind(teams[0]).bind(owner).execute(&mut *db).await?;
    for team in &teams {
        sqlx::query("INSERT INTO public.agent_teams(team_id,agent_id) VALUES($1,$2)")
            .bind(team).bind(peer).execute(&mut *db).await?;
    }
    // Background delivery can use only a role that was admitted for the
    // originating action, in the caller's preference order.
    use crate::app::agent::dialogue::lock_contact_role;
    let roles = [local, global];
    assert_eq!(lock_contact_role(&mut db, own, owner, &[]).await?, None);
    assert_eq!(lock_contact_role(&mut db, peer, owner, &roles).await?, Some(local));
    assert_eq!(lock_contact_role(&mut db, hidden, owner, &[local]).await?, None);
    assert_eq!(lock_contact_role(&mut db, hidden, owner, &roles).await?, Some(global));
    assert_eq!(lock_contact_role(&mut db, archived, owner, &roles).await?, None);
    let subset = dialogue::human_dialogue_subset(
        &mut db, owner, Some(local), &[peer, hidden, archived, peer],
    ).await?;
    assert_eq!(subset, [peer]);
    db.commit().await?;

    let encryption = Arc::new(Encryption::from_master_key(Some("synthetic legacy master passphrase 01"), false)?);
    let signing_key = EncodingKey::from_secret(params::auth_key(&pool, &encryption).await?.as_bytes()).expect("valid test signing key");
    let token = |user, email, role: Option<i32>| encode(&Header::default(), &json!({
        "user_id":user,"sub":email,"role_id":role,"exp":Utc::now().timestamp()+120,
    }), &signing_key);
    let owner_token = token(owner, &owner_email, Some(local))?;
    let global_token = token(owner, &owner_email, Some(global))?;
    let other_token = token(other, &other_email, None)?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/api/agents", listener.local_addr()?);
    let shutdown = CancellationToken::new();
    let stop = shutdown.clone();
    let state = AppState { pool: pool.clone(), secure_cookies: false, encryption: Some(encryption), shutdown };
    let server = tokio::spawn(async move {
        axum::serve(listener, routes().with_state(state)).with_graceful_shutdown(stop.cancelled_owned()).await
    });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(8)).build()?;
    let read = |suffix: &str, token: &str| client.get(format!("{base}{suffix}")).bearer_auth(token);

    assert_eq!(client.get(&base).send().await?.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(read("", &other_token).send().await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(read(&format!("/{peer}"), &other_token).send().await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(read("?limit=0", &owner_token).send().await?.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(read("?skip=-1", &owner_token).send().await?.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(ids(&payload(read("?limit=501", &owner_token)).await?), [peer, own_first, own]);
    let first = payload(read("?limit=1", &owner_token)).await?;
    assert_eq!(ids(&first), [peer]);
    assert_eq!(ids(&payload(read("?skip=1&limit=1", &owner_token)).await?), [own_first]);
    assert_eq!(ids(&payload(read("?skip=2&limit=1", &owner_token)).await?), [own]);
    let peer_response = payload(read(&format!("/{peer}"), &owner_token)).await?;
    assert_eq!(peer_response, first[0]);
    assert_eq!(peer_response["team_ids"], json!([teams[0], teams[1]]));
    assert_eq!(peer_response["job_description"], "<p>Synthetic duties</p>");
    assert_eq!(peer_response["is_owner"], false);
    for private in ["user", "user_id", "agent_driver", "task_harness_id", "work_harness_id",
        "memory_item_id", "profile", "profile_id", "fallback_profile", "fallback_profile_id", "voice", "avatar"] {
        assert!(peer_response.get(private).is_none(), "peer profile exposes {private}");
    }
    let owned = payload(read(&format!("/{own}"), &owner_token)).await?;
    assert_eq!(owned["is_owner"], true);
    assert_eq!(owned["updated_at"], "2025-01-02T02:04:05.120000Z");
    assert_eq!(owned["user"]["email"], owner_email);
    assert_eq!(owned["profile"], json!({"id":profiles[0],"label":"Synthetic profile"}));
    assert_eq!(owned["fallback_profile"], json!({"id":profiles[1],"label":"Synthetic alternate"}));
    assert_eq!(owned["resource_uri"], format!("galaris://agent/{own}"));
    assert_eq!(owned["agent_driver"], "internal");
    assert_eq!(owned.get("work_harness_id"), Some(&Value::Null));
    assert!(owned.get("task_harness_id").is_none());
    assert_eq!(owned["voice"], "tts:15");
    assert_eq!(read(&format!("/{hidden}"), &owner_token).send().await?.status(), StatusCode::NOT_FOUND);
    assert_eq!(read(&format!("/{archived}"), &global_token).send().await?.status(), StatusCode::NOT_FOUND);
    let managed_peer = payload(read(&format!("/{peer}"), &global_token)).await?;
    assert_eq!(managed_peer["user_id"], other);
    assert_eq!(managed_peer["agent_driver"], driver);
    assert_eq!(managed_peer["is_owner"], false);
    let filter = format!("?agent_driver={driver}");
    assert_eq!(payload(read(&filter, &owner_token)).await?, json!([]));
    assert_eq!(ids(&payload(read(&filter, &global_token)).await?), [hidden, peer]);

    let catalogue = payload(read("/selection", &owner_token)).await?;
    assert_eq!(ids(&catalogue), [peer, own_first, own]);
    assert_eq!(catalogue[0].as_object().unwrap().len(), 7);
    assert_eq!(catalogue[0]["agent_id"], peer);
    assert_eq!(catalogue[0]["driver"], Value::Null);
    assert_eq!(catalogue[0]["updated_at"], "2025-01-02T02:04:05.120000Z");
    assert_eq!(catalogue[0]["teams"], json!([
        {"id":teams[1],"name":"Earlier team","order":10},
        {"id":teams[0],"name":"Shared team","order":20},
    ]));
    let dialogue = payload(read("/selection?scope=dialogue", &owner_token)).await?;
    assert_eq!(ids(&dialogue), ids(&catalogue));
    assert_eq!(dialogue[0]["updated_at"], Value::Null);
    let owner_options = payload(read("/selection?scope=management", &owner_token)).await?;
    assert_eq!(ids(&owner_options), [own_first, own]);
    assert_eq!(owner_options[0]["driver"], "internal");
    assert_eq!(ids(&payload(read("/selection", &other_token)).await?), [hidden, peer]);
    assert_eq!(read("/selection?scope=teams", &owner_token).send().await?.status(), StatusCode::FORBIDDEN);
    let all_options = ids(&payload(read("/selection?scope=teams", &global_token)).await?);
    assert!(all_options.contains(&hidden) && !all_options.contains(&archived));
    assert_eq!(read("/selection?scope=unknown", &owner_token).send().await?.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let peer_avatar = format!("/{peer}/avatar?updated_at=synthetic");
    let portrait = read(&peer_avatar, &owner_token).send().await?.error_for_status()?;
    assert_eq!(portrait.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(portrait.headers()[header::CACHE_CONTROL], "private, no-cache");
    assert_eq!(portrait.bytes().await?.as_ref(), b"\x89PNG\r\n\x1a\n");
    let hidden_avatar = format!("/{hidden}/avatar");
    assert_eq!(read(&hidden_avatar, &owner_token).send().await?.status(), StatusCode::NOT_FOUND);
    assert_eq!(read(&hidden_avatar, &global_token).send().await?.status(), StatusCode::OK);

    // A global caller's authority is independent of the target manager's
    // activity. Background actions on behalf of that manager must stop.
    let mut db = pool.begin().await?;
    let granted = authorize::lock_any(&mut db, owner, Some(global), &["AGENT_MANAGE_ALL"]).await?;
    assert!(granted);
    use crate::app::agent::{lock_active_profile, lock_requester_driver, lock_scheduled_requester};
    assert_eq!(lock_scheduled_requester(&mut db, peer, None).await?.unwrap().0, other);
    sqlx::query("UPDATE public.users SET is_active=false WHERE id=$1")
        .bind(other).execute(&mut *db).await?;
    assert!(lock_active_profile(&mut db, peer).await?.is_none());
    assert!(lock_requester_driver(&mut db, peer, owner, granted).await?.is_some());
    assert!(lock_requester_driver(&mut db, peer, other, false).await?.is_none());
    assert!(lock_scheduled_requester(&mut db, peer, Some(owner)).await?.is_none());
    assert!(lock_scheduled_requester(&mut db, own, Some(other)).await?.is_none());
    db.rollback().await?;

    sqlx::query("DELETE FROM public.team_users WHERE team_id=$1 AND user_id=$2")
        .bind(teams[0]).bind(owner).execute(&pool).await?;
    assert_eq!(read(&format!("/{peer}"), &owner_token).send().await?.status(), StatusCode::NOT_FOUND);
    assert_eq!(read(&peer_avatar, &owner_token).send().await?.status(), StatusCode::NOT_FOUND);
    assert_eq!(ids(&payload(read("/selection", &owner_token)).await?), [own_first, own]);
    sqlx::query("DELETE FROM public.role_privileges rp USING public.privileges p
        WHERE rp.role_id=$1 AND p.id=rp.privilege_id AND p.code='AGENT_MANAGE_ALL'")
        .bind(global).execute(&pool).await?;
    assert_eq!(read(&format!("/{peer}"), &global_token).send().await?.status(), StatusCode::NOT_FOUND);
    assert_eq!(ids(&payload(read("/selection?scope=management", &global_token)).await?), [own_first, own]);

    server.abort();
    let mut db = pool.begin().await?;
    assert_eq!(lock_contact_role(&mut db, peer, owner, &roles).await?, None);
    sqlx::query("DELETE FROM public.agents WHERE id=ANY($1)").bind(agents).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.agent_groups WHERE id=ANY($1)").bind(teams).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.titles WHERE id=$1").bind(title).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.llm_profiles WHERE id=ANY($1)").bind(profiles).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.assignments WHERE role_id=ANY($1)").bind(vec![local,global]).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.roles WHERE id=ANY($1)").bind(vec![local,global]).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.users WHERE id=ANY($1)").bind(users).execute(&mut *db).await?;
    db.commit().await?;
    Ok(())
}
