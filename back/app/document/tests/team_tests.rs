use std::{sync::Arc, time::Duration};

use axum::http::StatusCode;
use futures_util::future::BoxFuture;
use reqwest::{Client, Method, RequestBuilder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    app::document,
    core::{http::AppState, crypto::Encryption, user},
};

const PASSWORD: &str = "Synthetic Team Password 8061!";

async fn human(pool: &PgPool, email: &str, active: bool, invited: bool) -> i32 {
    sqlx::query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active,invitation_pending)
         VALUES($1,$2,$3,$4) RETURNING id",
    )
    .bind(email)
    .bind(bcrypt::hash(PASSWORD, 4).unwrap())
    .bind(active)
    .bind(invited)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn privileges(pool: &PgPool, user: i32, name: &str, codes: &[&str]) -> i32 {
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap();
    let applied = sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
         SELECT $1,id FROM public.privileges WHERE code=ANY($2)",
    )
    .bind(role)
    .bind(codes)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(applied.rows_affected(), codes.len() as u64);
    sqlx::query("INSERT INTO public.assignments (user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(user)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
    role
}

async fn api_token(pool: &PgPool, user: i32) -> String {
    let token = format!("ut_synthetic_team_{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO public.user_tokens (user_id,label,token_encrypted,token_hash,enabled)
         VALUES($1,'Synthetic team qualification','synthetic',$2,true)",
    )
    .bind(user)
    .bind(hex::encode(Sha256::digest(token.as_bytes())))
    .execute(pool)
    .await
    .unwrap();
    token
}

async fn brief(pool: &PgPool, owner: i32, group_rule: i32) -> Uuid {
    let share = Uuid::new_v4();
    let doc = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.share_configs(id,resource_kind,group_access) VALUES($1,'document',$2)",
    )
    .bind(share)
    .bind(group_rule)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,provider_code,resource_id,content_hash)
         VALUES($1,$2,'document','Synthetic team brief',$3,'native',$4,$5)",
    )
    .bind(doc).bind(share).bind(owner).bind(doc.to_string())
    .bind(hex::encode(Sha256::digest([])))
    .execute(pool).await.unwrap();
    share
}

async fn assert_agent_owner_membership_projection(
    pool: &PgPool,
    team: i32,
    agent: i32,
    member: i32,
    independent_reader: i32,
) {
    let share = brief(pool, independent_reader, 2).await;
    sqlx::query(
        "UPDATE public.documents SET owner_user_id=NULL,owner_agent_id=$2 WHERE share_id=$1",
    )
    .bind(share)
    .bind(agent)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,user_id,can_write) VALUES($1,$2,$3,false)",
    )
    .bind(Uuid::new_v4())
    .bind(share)
    .bind(independent_reader)
    .execute(pool)
    .await
    .unwrap();
    let right = |recipient| {
        sqlx::query_scalar::<_, bool>(
            "SELECT can_write FROM public.share_effective_access WHERE share_id=$1 AND user_id=$2",
        )
        .bind(share)
        .bind(recipient)
        .fetch_optional(pool)
    };
    // Fixture starts with the owning agent in the team. Restore that membership
    // after proving that removing it does not revoke a separate explicit grant.
    for (mutation, expected) in [
        (None, Some(true)),
        (
            Some("DELETE FROM public.agent_teams WHERE team_id=$1 AND agent_id=$2"),
            None,
        ),
        (
            Some("INSERT INTO public.agent_teams(team_id,agent_id) VALUES($1,$2)"),
            Some(true),
        ),
    ] {
        let mut tx = pool.begin().await.unwrap();
        user::lock_account_sharing(&mut tx).await.unwrap();
        if let Some(sql) = mutation {
            sqlx::query(sql)
                .bind(team)
                .bind(agent)
                .execute(&mut *tx)
                .await
                .unwrap();
        }
        document::project_agent_team_access(&mut tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(right(member).await.unwrap(), expected);
        assert_eq!(right(independent_reader).await.unwrap(), Some(false));
    }
}

fn json_body(request: RequestBuilder, body: Value) -> RequestBuilder {
    request
        .header("content-type", "application/json")
        .body(body.to_string())
}

async fn expect(request: RequestBuilder, expected: StatusCode) -> Value {
    let response = request.send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, expected, "{body}");
    if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&body).unwrap()
    }
}

fn projection_failure(
    db: &mut PgConnection,
    team: i32,
    member: Option<i32>,
) -> BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(async move {
        crate::project_team_access(db, team, member).await?;
        Err(sqlx::Error::Protocol(
            "synthetic team permission projection failure".into(),
        ))
    })
}

#[tokio::test]
#[ignore = "requires dedicated PostgreSQL rust_test after native DbAdmin synchronization"]
async fn postgres_team_management_preserves_membership_authorization_projection_and_audits() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    // Login and API tokens exercise their production extractors. No authentication bypass.
    // The test runner's `unit` container has no master-key environment value;
    // DbAdmin has already seeded the test-only key in back/tests/compose/base.yaml.
    let key = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".into());
    let encryption = Encryption::from_master_key(Some(&key), false).unwrap();
    let state = AppState {
        pool: pool.clone(),
        encryption: Some(Arc::new(encryption)),
        secure_cookies: false,
        shutdown: CancellationToken::new(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    crate::subscribe_agent_events();
    let app = crate::core::authorize::identity_routes()
        .merge(crate::account_routes())
        .merge(crate::core::authorize::team_routes(crate::project_team_access))
        .with_state(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    crate::core::tls::install_default();
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();

    let tag = Uuid::new_v4().simple().to_string();
    let address = |who| format!("team-{who}-{tag}@example.com");
    let admin = human(&pool, &address("admin"), true, false).await;
    privileges(
        &pool,
        admin,
        &format!("team-all-{tag}"),
        &[
            "TEAM_ACCESS",
            "TEAM_EDIT",
            "TEAM_MEMBERS_EDIT",
            "CREATE_USER",
            "MANAGE_ASSIGNMENT",
        ],
    )
    .await;
    let read = human(&pool, &address("read"), true, false).await;
    let read_role = privileges(&pool, read, &format!("team-read-{tag}"), &["TEAM_ACCESS"]).await;
    let edit = human(&pool, &address("edit"), true, false).await;
    let edit_role = privileges(
        &pool,
        edit,
        &format!("team-edit-{tag}"),
        &["TEAM_EDIT", "TEAM_MEMBERS_EDIT"],
    )
    .await;
    let member = human(&pool, &address("human"), true, false).await;
    let invited = human(&pool, &address("invited"), false, true).await;
    let inactive = human(&pool, &address("inactive"), false, false).await;
    let api = api_token(&pool, admin).await;
    let read_token = api_token(&pool, read).await;
    let edit_token = api_token(&pool, edit).await;
    let member_token = api_token(&pool, member).await;
    let auth = expect(
        json_body(
            client.post(format!("{origin}/api/auth/login-json")),
            json!({"email":address("admin"),"password":PASSWORD}),
        ),
        StatusCode::OK,
    )
    .await;
    let web = auth["access_token"].as_str().unwrap();
    let endpoint = |method, path: &str, token: &str| {
        client
            .request(method, format!("{origin}/api/teams{path}"))
            .bearer_auth(token)
    };

    expect(
        endpoint(Method::GET, "", &edit_token),
        StatusCode::FORBIDDEN,
    )
    .await;
    expect(endpoint(Method::GET, "", &read_token), StatusCode::OK).await;
    let create = || json!({"name":format!("  Première équipe {tag}  "),"manager_user_id":invited,"description":"Description"});
    expect(
        json_body(endpoint(Method::POST, "", &api), create()),
        StatusCode::FORBIDDEN,
    )
    .await;
    for data in [
        json!({"name":"No manager"}),
        json!({"name":"  ","manager_user_id":member}),
        json!({"name":"Inactive","manager_user_id":inactive}),
        json!({"name":"Unknown","manager_user_id":i32::MAX}),
    ] {
        expect(
            json_body(endpoint(Method::POST, "", web), data),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    }
    let created = expect(
        json_body(endpoint(Method::POST, "", web), create()),
        StatusCode::CREATED,
    )
    .await;
    let primary = created["id"].as_i64().unwrap() as i32;
    let path = format!("/{primary}");
    assert_eq!(created["name"], format!("Première équipe {tag}"));
    assert_eq!(created["human_count"], 1);
    assert_eq!(
        created["human_members"],
        json!([{"id":invited,"label":address("invited"),"active":false,"avatar_url":null}])
    );
    assert_eq!(created["manager"], created["human_members"][0]);
    let other = expect(
        json_body(
            endpoint(Method::POST, "", web),
            json!({"name":"Other synthetic team","manager_user_id":admin}),
        ),
        StatusCode::CREATED,
    )
    .await;
    let secondary = other["id"].as_i64().unwrap() as i32;
    assert_eq!(
        other["order"].as_i64().unwrap(),
        created["order"].as_i64().unwrap() + 1
    );

    let rename = || json!({"name":"Renamed synthetic team"});
    for token in [&read_token, &edit_token] {
        expect(
            json_body(endpoint(Method::PUT, &path, token), rename()),
            StatusCode::FORBIDDEN,
        )
        .await;
    }
    let renamed = expect(
        json_body(endpoint(Method::PUT, &path, &api), rename()),
        StatusCode::OK,
    )
    .await;
    assert_eq!(renamed["description"], "");
    assert_eq!(renamed["order"], created["order"]);
    assert_eq!(renamed["manager_user_id"], invited);
    let appoint = || json!({"name":"Appoint only a member","manager_user_id":member});
    expect(
        json_body(endpoint(Method::PUT, &path, &api), appoint()),
        StatusCode::FORBIDDEN,
    )
    .await;
    expect(
        json_body(endpoint(Method::PUT, &path, web), appoint()),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    expect(
        json_body(
            endpoint(Method::PUT, &path, web),
            json!({"name":"Do not erase the manager","manager_user_id":null}),
        ),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    let listed = expect(
        endpoint(Method::GET, &format!("?user_id={invited}"), &api),
        StatusCode::OK,
    )
    .await;
    assert_eq!(listed, json!([renamed]));

    let title: i32 =
        sqlx::query_scalar("INSERT INTO public.titles(label,gender) VALUES($1,'X') RETURNING id")
            .bind(format!("Team fixture {tag}"))
            .fetch_one(&pool)
            .await
            .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(user_id,title_id,first_name,last_name,code)
         VALUES($1,$2,'Synthetic','Teammate',$3) RETURNING id",
    )
    .bind(admin)
    .bind(title)
    .bind(format!("team-fixture-{tag}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO public.agent_teams(team_id,agent_id) VALUES($1,$2)")
        .bind(primary)
        .bind(agent)
        .execute(&pool)
        .await
        .unwrap();
    let share = brief(&pool, admin, 0).await;
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,team_id,can_write) VALUES($1,$2,$3,true)",
    )
    .bind(Uuid::new_v4())
    .bind(share)
    .bind(primary)
    .execute(&pool)
    .await
    .unwrap();
    let projected = || {
        sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM public.share_effective_access WHERE share_id=$1 AND user_id=$2 AND can_write)").bind(share).bind(member).fetch_one(&pool)
    };
    let agent_right = || {
        sqlx::query_scalar::<_, bool>(
            "SELECT can_write FROM public.share_effective_access WHERE share_id=$1 AND agent_id=$2",
        )
        .bind(share)
        .bind(agent)
        .fetch_optional(&pool)
    };
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,agent_id,can_write) VALUES($1,$2,$3,false)",
    )
    .bind(Uuid::new_v4())
    .bind(share)
    .bind(agent)
    .execute(&pool)
    .await
    .unwrap();
    assert!(!projected().await.unwrap());
    let membership = format!("{path}/humans/{member}");
    expect(
        json_body(
            endpoint(Method::PUT, &membership, &api),
            json!({"present":true}),
        ),
        StatusCode::FORBIDDEN,
    )
    .await;
    expect(
        json_body(
            endpoint(Method::PUT, &membership, web),
            json!({"present":true}),
        ),
        StatusCode::NO_CONTENT,
    )
    .await;
    assert!(projected().await.unwrap());
    assert_eq!(agent_right().await.unwrap(), Some(true));
    let inherited = brief(&pool, read, 2).await;
    let owner_membership = format!("{path}/humans/{read}");
    let inherited_rights = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.share_effective_access WHERE share_id=$1 AND (user_id=$2 OR agent_id=$3) AND can_write")
            .bind(inherited).bind(member).bind(agent).fetch_one(&pool)
    };
    for (present, expected) in [(true, 2), (false, 0)] {
        expect(
            json_body(
                endpoint(Method::PUT, &owner_membership, web),
                json!({"present":present}),
            ),
            StatusCode::NO_CONTENT,
        )
        .await;
        assert_eq!(inherited_rights().await.unwrap(), expected);
    }
    assert_agent_owner_membership_projection(&pool, primary, agent, member, read).await;
    let selection = expect(
        endpoint(Method::GET, "/human-selection", &member_token),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        selection,
        json!([{"id":member,"teams":[{"id":primary,"name":renamed["name"],"order":renamed["order"]}]}])
    );
    let saved = expect(
        json_body(endpoint(Method::PUT, &path, web), appoint()),
        StatusCode::OK,
    )
    .await;
    assert_eq!(saved["manager_user_id"], member);
    assert_eq!(saved["human_count"], 2);
    expect(
        json_body(
            endpoint(Method::PUT, &membership, web),
            json!({"present":false}),
        ),
        StatusCode::CONFLICT,
    )
    .await;

    let position = format!("{path}/position");
    let crate::core::websocket::Wakeup::Observer(_, connected) = crate::core::websocket::store_wakeup()
        else { unreachable!() };
    connected(&pool, true);
    let before = crate::core::user::team::get(&pool, primary).await.unwrap().unwrap();
    assert_eq!(before.name, saved["name"]);
    assert!(before.order < crate::core::user::team::get(&pool, secondary).await.unwrap().unwrap().order);
    expect(
        json_body(
            endpoint(Method::PUT, &position, &edit_token),
            json!({"target_team_id":secondary,"after":true}),
        ),
        StatusCode::FORBIDDEN,
    )
    .await;
    for _ in 0..2 {
        expect(
            json_body(
                endpoint(Method::PUT, &position, &api),
                json!({"target_team_id":secondary,"after":true}),
            ),
            StatusCode::NO_CONTENT,
        )
        .await;
    }
    let order: Vec<i32> = sqlx::query_scalar(
        "SELECT id FROM public.agent_groups WHERE id=ANY($1) ORDER BY \"order\"",
    )
    .bind(&[primary, secondary][..])
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(order, [secondary, primary]);
    let after = crate::core::user::team::get(&pool, primary).await.unwrap().unwrap();
    let preceding = crate::core::user::team::get(&pool, secondary).await.unwrap().unwrap();
    assert!(after.order > preceding.order);
    let page = crate::core::user::team::page(&pool, i64::from(preceding.order), 2).await.unwrap();
    assert_eq!(page.iter().map(|team| team.id).collect::<Vec<_>>(), order);
    connected(&pool, false);
    let audits = |action| {
        sqlx::query_scalar::<_, Value>(
            "SELECT details FROM public.team_audit WHERE created_by=$1 AND action=$2 ORDER BY id",
        )
        .bind(admin)
        .bind(action)
        .fetch_all(&pool)
    };
    assert_eq!(audits("team.reorder").await.unwrap().len(), 1);
    assert_eq!(audits("team.manager").await.unwrap().len(), 0);
    assert_eq!(audits("team.human").await.unwrap().len(), 5);
    let saves = audits("team.save").await.unwrap();
    assert_eq!(saves.len(), 4);
    assert_eq!(saves[0]["before"], Value::Null);
    assert_eq!(saves[0]["after"]["manager_user_id"], invited);
    assert!(saves[0]["after"].get("human_members").is_none());

    let mut notices = sqlx::postgres::PgListener::connect_with(&pool)
        .await
        .unwrap();
    notices.listen("galaris_realtime").await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let failing_url = format!(
        "http://{}/api/teams/{primary}",
        listener.local_addr().unwrap()
    );
    let failing_app = crate::core::authorize::team_routes(projection_failure).with_state(state);
    let failing_server =
        tokio::spawn(async move { axum::serve(listener, failing_app).await.unwrap() });
    expect(
        client.delete(failing_url).bearer_auth(&api),
        StatusCode::INTERNAL_SERVER_ERROR,
    )
    .await;
    assert!(audits("team.delete").await.unwrap().is_empty());
    assert!(projected().await.unwrap());
    assert_eq!(agent_right().await.unwrap(), Some(true));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), notices.recv())
            .await
            .is_err()
    );
    expect(
        endpoint(Method::GET, &format!("{path}/humans"), &api),
        StatusCode::OK,
    )
    .await;
    failing_server.abort();

    expect(
        endpoint(Method::DELETE, &path, &read_token),
        StatusCode::FORBIDDEN,
    )
    .await;
    expect(
        endpoint(Method::DELETE, &path, &api),
        StatusCode::NO_CONTENT,
    )
    .await;
    assert!(!projected().await.unwrap());
    assert_eq!(
        agent_right().await.unwrap(),
        Some(false),
        "unrelated direct read must survive team archival"
    );
    let notification = tokio::time::timeout(Duration::from_secs(3), notices.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(notification.payload()).unwrap(),
        json!({"name":"document.invalidate","room":null,"data":{}})
    );
    let memory = tokio::time::timeout(Duration::from_secs(3), notices.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(memory.payload()).unwrap(),
        json!({"name":"memory.invalidate","room":null,"data":{"scope":"teams"}})
    );
    let references = tokio::time::timeout(Duration::from_secs(3), notices.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(references.payload()).unwrap(),
        json!({
            "name": crate::core::websocket::REFERENCE_INVALIDATE,
            "room": null,
            "data": ["agent_groups", "agent_teams"]
        })
    );
    assert_eq!(audits("team.delete").await.unwrap().len(), 1);
    expect(endpoint(Method::DELETE, &path, &api), StatusCode::NOT_FOUND).await;
    expect(
        endpoint(Method::GET, &format!("{path}/humans"), &api),
        StatusCode::NOT_FOUND,
    )
    .await;
    expect(
        json_body(
            endpoint(Method::PUT, &position, &api),
            json!({"target_team_id":primary}),
        ),
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(
        expect(
            endpoint(Method::GET, "/human-selection", &member_token),
            StatusCode::OK
        )
        .await,
        json!([{"id":member,"teams":[]} ])
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.team_users WHERE team_id=$1")
            .bind(primary)
            .fetch_one(&pool)
            .await
            .unwrap(),
        2
    );
    let additional: i32 = sqlx::query_scalar(
        "INSERT INTO public.agent_groups(name) VALUES($1) RETURNING id",
    )
    .bind(format!("Synthetic membership {tag}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    let register = |body| json_body(
        client.post(format!("{origin}/api/auth/users")).bearer_auth(web), body,
    );
    // Both partial role sets and a group archived since selection must roll
    // back the entire account and the ordered audit, including prior inserts.
    for (roles, teams) in [
        (vec![read_role, i32::MAX], vec![secondary]),
        (vec![read_role, edit_role], vec![secondary, primary]),
    ] {
        expect(register(json!({"email":address("initial"),"password":PASSWORD,
            "role_ids":roles,"team_ids":teams})), StatusCode::NOT_FOUND).await;
    }
    assert_eq!(audits("team.human").await.unwrap().len(), 5);
    let account = expect(
        json_body(
            client
                .post(format!("{origin}/api/auth/users"))
                .bearer_auth(web),
            json!({"email":address("initial"),"password":PASSWORD,
                "team_ids":[additional,secondary,secondary],"managed_team_ids":[secondary],
                "role_ids":[edit_role,read_role,edit_role],"default_role_id":edit_role}),
        ),
        StatusCode::CREATED,
    )
    .await;
    let manager: i32 = sqlx::query_scalar("SELECT manager_user_id FROM agent_groups WHERE id=$1")
        .bind(secondary)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(account["id"], manager);
    let roles = sqlx::query_as::<_, (i32, bool)>(
        "SELECT role_id,is_default FROM public.assignments WHERE user_id=$1 ORDER BY role_id",
    )
    .bind(manager)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(roles, [(read_role, false), (edit_role, true)]);
    let joined = audits("team.human").await.unwrap();
    assert_eq!(joined.len(), 7);
    assert_eq!(joined[5]["team"], secondary);
    assert_eq!(joined[6]["team"], additional);
    assert_eq!(audits("team.manager").await.unwrap(), [json!({"team":secondary,"before":admin,"after":manager})]);
    for expected in ["document.invalidate", "memory.invalidate"] {
        let event = tokio::time::timeout(Duration::from_secs(3), notices.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(event.payload()).unwrap()["name"],
            expected
        );
    }
    server.abort();
}
