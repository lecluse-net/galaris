use std::{sync::Arc, time::Duration};

use chrono::Utc;
use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use axum::http::StatusCode;
use futures_util::future::BoxFuture;
use sqlx::PgConnection;
use crate::app::agent::{team_membership::routes, lifecycle::membership_changed};
use crate::core::http::AppState;

const ACCESS: &str = "TEAM_ACCESS";
const MEMBERS_EDIT: &str = "TEAM_MEMBERS_EDIT";
use crate::core::{crypto::Encryption, params};

async fn principal(
    db: &mut Transaction<'_, Postgres>, label: &str, privileges: &[&str],
) -> Result<(i32, String), sqlx::Error> {
    let user = sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("{label}@example.invalid"))
    .fetch_one(&mut **db)
    .await?;
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(label).fetch_one(&mut **db).await?;
    let inserted = sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code=ANY($2)")
        .bind(role).bind(privileges).execute(&mut **db).await?;
    assert_eq!(inserted.rows_affected(), privileges.len() as u64);
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user).bind(role).execute(&mut **db).await?;
    let token = format!("ut_synthetic_agent_team_{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO public.user_tokens(user_id,label,token_encrypted,token_hash,enabled)
        VALUES($1,'Synthetic agent membership','synthetic',$2,true)")
        .bind(user).bind(hex::encode(Sha256::digest(token.as_bytes())))
        .execute(&mut **db).await?;
    Ok((user, token))
}

async fn document(
    db: &mut Transaction<'_, Postgres>, owner: Option<i32>, agent: Option<i32>, group_access: i32,
) -> Result<Uuid, sqlx::Error> {
    let share = Uuid::new_v4();
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO public.share_configs(id,resource_kind,group_access) VALUES($1,'document',$2)")
        .bind(share).bind(group_access).execute(&mut **db).await?;
    sqlx::query("INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,owner_agent_id,
        provider_code,resource_id,content_hash)
        VALUES($1,$2,'document','Synthetic agent team brief',$3,$4,'native',$5,$6)")
        .bind(id).bind(share).bind(owner).bind(agent).bind(id.to_string())
        .bind(hex::encode(Sha256::digest([])))
        .execute(&mut **db).await?;
    Ok(share)
}

async fn expect(request: reqwest::RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, expected, "{body}");
    if body.is_empty() { Value::Null } else { serde_json::from_str(&body).unwrap() }
}

fn failed_projection(db: &mut PgConnection) -> BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(async move {
        membership_changed(db).await?;
        Err(sqlx::Error::Protocol("synthetic Agent membership projection failure".into()))
    })
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_agent_team_membership_http_preserves_roles_projection_and_audit()
-> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_agent_events();
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    let db_name: String = sqlx::query_scalar("SELECT current_database()").fetch_one(&pool).await?;
    assert_eq!(db_name, "rust_test");
    let tag = Uuid::new_v4().simple().to_string();
    let mut db = pool.begin().await?;
    let (writer, privileged) = principal(&mut db, &format!("writer-{tag}"), &[ACCESS, MEMBERS_EDIT]).await?;
    let (reader, access_only) = principal(&mut db, &format!("reader-{tag}"), &[ACCESS]).await?;
    let (owner, edit_only) = principal(&mut db, &format!("edit-{tag}"), &[MEMBERS_EDIT]).await?;
    let restricted_role: i32 = sqlx::query_scalar("SELECT role_id FROM public.assignments WHERE user_id=$1")
        .bind(reader).fetch_one(&mut *db).await?;
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,false)")
        .bind(writer).bind(restricted_role).execute(&mut *db).await?;
    let teams: Vec<i32> = sqlx::query_scalar("INSERT INTO public.agent_groups(name,deleted_at)
        VALUES('Synthetic active team',NULL),('Synthetic archived team',now()) RETURNING id")
        .fetch_all(&mut *db).await?;
    let (team, archived_team) = (teams[0], teams[1]);
    sqlx::query("INSERT INTO public.team_users(team_id,user_id) VALUES($1,$2)")
        .bind(team).bind(reader).execute(&mut *db).await?;
    let title: i32 = sqlx::query_scalar("INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id")
        .fetch_one(&mut *db).await?;
    let agent_code = format!("agent-team-{tag}");
    let agent: i32 = sqlx::query_scalar("INSERT INTO public.agents(
        user_id,title_id,code,first_name,last_name,avatar,voice,job_description
        ) VALUES($1,$2,$3,'Émile','Synthetic',decode('89504e470d0a1a0a','hex'),'tts:15','<p>Not in the directory</p>')
        RETURNING id")
        .bind(owner).bind(title).bind(&agent_code).fetch_one(&mut *db).await?;
    let archived_agent: i32 = sqlx::query_scalar("INSERT INTO public.agents(
        user_id,title_id,code,first_name,last_name,deleted_at
        ) VALUES($1,$2,$3,'Aardvark','Archived',now()) RETURNING id")
        .bind(owner).bind(title).bind(format!("archived-{tag}")).fetch_one(&mut *db).await?;
    sqlx::query("INSERT INTO public.agent_teams(team_id,agent_id) VALUES($1,$2)")
        .bind(archived_team).bind(agent).execute(&mut *db).await?;
    let explicit = document(&mut db, Some(writer), None, 0).await?;
    let inherited = document(&mut db, None, Some(agent), 2).await?;
    sqlx::query("INSERT INTO public.share_grants(id,share_id,team_id,agent_id,can_write)
        VALUES($1,$3,$4,NULL,true),($2,$3,NULL,$5,false)")
        .bind(Uuid::new_v4()).bind(Uuid::new_v4()).bind(explicit).bind(team).bind(agent)
        .execute(&mut *db).await?;
    db.commit().await?;

    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Arc::new(Encryption::from_master_key(Some(&master), false)?);
    let signing_key = params::auth_key(&pool,&encryption).await?;
    let restricted = encode(&Header::default(), &json!({"sub":format!("writer-{tag}@example.invalid"),
        "user_id":writer,"role_id":restricted_role,"exp":Utc::now().timestamp() + 120}),
        &EncodingKey::from_secret(signing_key.as_bytes()).expect("valid test signing key"))?;
    let state = AppState { pool: pool.clone(), secure_cookies: false, encryption: Some(encryption),
        shutdown: CancellationToken::new() };
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}/api/agents", listener.local_addr()?);
    let router = routes(membership_changed)
        .merge(crate::app::agent::management_read::routes()).with_state(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    crate::core::tls::install_default();
    let client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(8)).build()?;
    let crate::core::websocket::Wakeup::Observer(_, connected) = crate::core::websocket::store_wakeup()
        else { unreachable!() };
    crate::signal_integration::test_catalogues(&pool).await;
    let catalogue = format!("{origin}/teams/agents");
    let team_options = || client.get(format!("{origin}/selection?scope=teams")).bearer_auth(&access_only);
    let change = |team_id, agent_id, token: &str, present: bool| {
        client.put(format!("{origin}/teams/{team_id}/members/{agent_id}"))
            .bearer_auth(token).json(&json!({"present":present}))
    };
    let directory = |token: &str| client.get(&catalogue).bearer_auth(token);
    let dialogue = || client.get(format!("{origin}/selection?scope=dialogue")).bearer_auth(&access_only);
    let rights = |share, user: Option<i32>, subject: Option<i32>| {
        sqlx::query_scalar::<_, bool>("SELECT can_write FROM public.share_effective_access
            WHERE share_id=$1 AND user_id IS NOT DISTINCT FROM $2::integer AND agent_id IS NOT DISTINCT FROM $3::integer")
            .bind(share).bind(user).bind(subject).fetch_optional(&pool)
    };
    let audits = || sqlx::query_scalar::<_, Value>("SELECT details FROM public.team_audit
        WHERE action='team.agent' AND created_by=$1 ORDER BY id").bind(writer).fetch_all(&pool);

    expect(client.get(&catalogue), StatusCode::UNAUTHORIZED).await;
    expect(directory(&edit_only), StatusCode::FORBIDDEN).await;
    let listed = expect(directory(&access_only), StatusCode::OK).await;
    let row = listed.as_array().unwrap().iter().find(|row| row["id"] == agent).unwrap();
    assert_eq!(*row, json!({"id":agent,"label":"Émile Synthetic","code":agent_code,
        "manager_user_id":owner,"team_ids":[],"has_avatar":true}));
    assert!(!listed.as_array().unwrap().iter().any(|row| row["id"] == archived_agent));
    assert_eq!(expect(dialogue(), StatusCode::OK).await, json!([]));
    expect(change(team,agent,&access_only,true), StatusCode::FORBIDDEN).await;
    expect(change(team,agent,&edit_only,true), StatusCode::FORBIDDEN).await;
    expect(directory(&restricted), StatusCode::OK).await;
    expect(change(team,agent,&restricted,true), StatusCode::FORBIDDEN).await;
    expect(change(archived_team,agent,&privileged,true), StatusCode::NOT_FOUND).await;
    expect(change(team,archived_agent,&privileged,true), StatusCode::NOT_FOUND).await;
    expect(client.put(format!("{origin}/teams/{team}/members/{agent}"))
        .bearer_auth(&privileged).json(&json!({})), StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(audits().await?.is_empty());
    assert_eq!(rights(inherited,Some(reader),None).await?, None);

    for (present, expected) in [(true,true),(true,true),(false,false),(false,false)] {
        expect(change(team,agent,&privileged,present), StatusCode::NO_CONTENT).await;
        let changed = expect(directory(&access_only), StatusCode::OK).await;
        let row = changed.as_array().unwrap().iter().find(|row| row["id"] == agent).unwrap();
        assert_eq!(row["team_ids"], if present { json!([team]) } else { json!([]) });
        let options = expect(team_options(), StatusCode::OK).await;
        let option = options.as_array().unwrap().iter().find(|row| row["id"] == agent).unwrap();
        assert_eq!(option["teams"].as_array().unwrap().len(), usize::from(present));
        if present {
            assert_eq!(option["teams"][0]["id"], team);
        }
        assert!(option.get("code").is_none() && option.get("manager_user_id").is_none());
        assert!(option["driver"].is_null() && option["updated_at"].is_null());
        let visible = expect(dialogue(), StatusCode::OK).await;
        assert_eq!(visible.as_array().unwrap().iter().any(|row| row["id"] == agent), present);
        assert_eq!(rights(explicit,None,Some(agent)).await?, Some(expected));
        assert_eq!(rights(inherited,Some(reader),None).await?, if present { Some(true) } else { None });
    }
    let audit = |before,after| json!({"agent":agent,"team":team,"before":before,"after":after});
    assert_eq!(audits().await?, [audit(false,true),audit(true,true),audit(true,false),audit(false,false)]);
    let mut notice = sqlx::postgres::PgListener::connect_with(&pool).await?;
    notice.listen("galaris_realtime").await?;
    let faulty = TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/api/agents/teams/{team}/members/{agent}", faulty.local_addr()?);
    let faulty_server = tokio::spawn(async move { axum::serve(faulty, routes(failed_projection).with_state(state)).await });
    expect(client.put(endpoint).bearer_auth(&privileged).json(&json!({"present":true})),
        StatusCode::INTERNAL_SERVER_ERROR).await;
    assert_eq!(audits().await?.len(), 4);
    assert_eq!(expect(dialogue(), StatusCode::OK).await, json!([]));
    assert_eq!(rights(explicit,None,Some(agent)).await?, Some(false));
    assert_eq!(rights(inherited,Some(reader),None).await?, None);
    assert!(tokio::time::timeout(Duration::from_millis(100), notice.recv()).await.is_err());
    // The failed projection did not change either cached presentation.
    assert_eq!(expect(directory(&access_only), StatusCode::OK).await, listed);

    // Let this reader start a cold load, then revoke access while its
    // directory query is waiting. The completed data remains usable by a
    // different authorized reader, never by the original principal.
    crate::core::store::invalidate(&pool, &["agent_groups"]);
    let mut blocker = pool.begin().await?;
    sqlx::query("LOCK TABLE public.agent_groups IN ACCESS EXCLUSIVE MODE NOWAIT")
        .execute(&mut *blocker).await?;
    let pending = tokio::spawn(directory(&access_only).send());
    tokio::time::timeout(Duration::from_secs(5), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted
             AND relation='public.agent_groups'::regclass
             AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
        )
        .fetch_one(&mut *blocker).await? {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok::<_, sqlx::Error>(())
    }).await??;
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
        .bind(restricted_role).execute(&mut *blocker).await?;
    blocker.commit().await?;
    assert_eq!(pending.await??.status(), StatusCode::FORBIDDEN);
    assert_eq!(expect(directory(&privileged), StatusCode::OK).await, listed);
    expect(team_options(), StatusCode::FORBIDDEN).await;
    expect(directory(&access_only), StatusCode::FORBIDDEN).await;
    connected(&pool, false);
    faulty_server.abort();
    server.abort();
    let mut db = pool.begin().await?;
    let shares = [explicit,inherited];
    sqlx::query("DELETE FROM public.documents WHERE share_id=ANY($1)").bind(&shares[..])
        .execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.share_configs WHERE id=ANY($1)").bind(&shares[..])
        .execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.agents WHERE id=ANY($1)").bind(vec![agent,archived_agent])
        .execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.agent_groups WHERE id=ANY($1)").bind(teams)
        .execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.titles WHERE id=$1").bind(title).execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.team_audit WHERE created_by=$1 AND action='team.agent'").bind(writer)
        .execute(&mut *db).await?;
    let users = [writer,reader,owner];
    sqlx::query("DELETE FROM public.user_tokens WHERE user_id=ANY($1)").bind(&users[..])
        .execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.assignments WHERE user_id=ANY($1)").bind(&users[..])
        .execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.roles WHERE code=ANY($1)")
        .bind(vec![format!("writer-{tag}"),format!("reader-{tag}"),format!("edit-{tag}")])
        .execute(&mut *db).await?;
    sqlx::query("DELETE FROM public.users WHERE id=ANY($1)").bind(&users[..])
        .execute(&mut *db).await?;
    db.commit().await?;
    Ok(())
}
