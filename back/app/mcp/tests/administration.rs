use super::*;
#[path = "administration/accounts.rs"]
mod accounts;
#[path = "administration/calendar.rs"]
mod calendar;
#[path = "administration/mail.rs"]
mod mail;
#[path = "administration/console.rs"]
mod console;
#[path = "administration/search.rs"]
mod search;
#[path = "administration/analysis.rs"]
mod analysis;
#[path = "administration/analyze.rs"]
mod analyze;
#[path = "administration/data.rs"]
mod data;
#[path = "administration/goals.rs"]
mod goals;
#[path = "administration/diagnostics.rs"]
mod diagnostics;
#[path = "administration/inspection.rs"]
mod inspection;
#[path = "administration/lab.rs"]
mod lab;
#[path = "administration/topics.rs"]
mod topics;
#[path = "administration/portraits.rs"]
mod portraits;
#[path = "administration/process.rs"]
mod process;
#[path = "administration/skills.rs"]
mod skills;
#[cfg(target_os="linux")]
#[path = "administration/pdf.rs"]
mod pdf;
#[cfg(target_os="linux")]
#[path = "administration/generation.rs"]
mod generation;
#[cfg(target_os="linux")]
#[path = "administration/vision.rs"]
mod vision;
#[cfg(target_os="linux")]
#[path = "administration/speech.rs"]
mod speech;

pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    peer: i32,
    manager: i32,
    team: i32,
    connection: i32,
) -> Result<(), sqlx::Error> {
    let list = || modern(client, url, token, "tools/list", json!({}));
    let invoke = |name: &str, arguments: Value| {
        modern(
            client,
            url,
            token,
            "tools/call",
            json!({"name":name,"arguments":arguments}),
        )
    };
    let get = |id: i32| invoke("agent_harness_get", json!({"agent_id":id}));
    let role: i32 = sqlx::query_scalar("INSERT INTO public.roles(code) VALUES($1) RETURNING id")
        .bind(format!("delegate-{}", Uuid::new_v4()))
        .fetch_one(pool)
        .await?;
    sqlx::query("INSERT INTO public.assignments(user_id,role_id,is_default) VALUES($1,$2,true)")
        .bind(manager)
        .bind(role)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code IN ('TEAM_ACCESS','WORK_EDIT','AGENT_EDIT','PERMISSION_DECIDE','MCP_API_ACCESS')")
        .bind(role).execute(pool).await?;
    // The operator's edit role alone does not grant the service this scope.
    assert_eq!(
        response(get(peer), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'services.management_scope','team')")
        .bind(connection).execute(pool).await?;
    assert_eq!(
        response(get(peer), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("INSERT INTO public.agent_teams(agent_id,team_id) VALUES($1,$2)")
        .bind(agent)
        .bind(team)
        .execute(pool)
        .await?;
    process::exercise(pool, client, url, token, agent, peer).await?;
    lab::exercise(pool, client, url, token, agent).await?;
    let provider:i32=sqlx::query_scalar("INSERT INTO public.llm_providers(name,base_url,api_key) VALUES($1,'https://voice.invalid','synthetic-private-voice') RETURNING id")
        .bind(format!("voice-{}",Uuid::new_v4())).fetch_one(pool).await?;
    let voice:i32=sqlx::query_scalar(r#"INSERT INTO public.llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
        VALUES($1,$2,'synthetic','Synthetic voice','speech','["speech"]') RETURNING id"#)
        .bind(provider).bind(Uuid::new_v4().simple().to_string()).fetch_one(pool).await?;
    let listed = response(list(), StatusCode::OK).await;
    for name in [
        "agent_harness_get",
        "agent_harness_blockers",
        "agent_team_list",
        "agent_options",
        "agent_title_list",
        "agent_group_list",
    ] {
        assert!(
            listed["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == name),
            "{name}"
        );
        let args = match name {
            "agent_options" => json!({"category":"managers","limit":501}),
            "agent_title_list" | "agent_group_list" => json!({"limit":1}),
            _ => json!({"agent_id":peer}),
        };
        let reply = response(invoke(name, args), StatusCode::OK).await;
        assert_eq!(reply["result"]["isError"], false, "{name}: {reply}");
        if name == "agent_options" {
            let page = &reply["result"]["structuredContent"];
            assert_eq!(page["total"], 1);
            assert_eq!(page["items"][0]["id"], manager);
            for category in ["profiles", "voices", "harnesses"] {
                let read = response(
                    invoke(name, json!({"category":category,"limit":1})),
                    StatusCode::OK,
                )
                .await;
                let choices = &read["result"]["structuredContent"];
                assert!(
                    choices["items"]
                        .as_array()
                        .is_some_and(|items| items.len() <= 1),
                    "{read}"
                );
                assert!(choices["total"].is_number());
                assert!(!choices.to_string().contains("api_token"));
            }
            assert_eq!(
                response(
                    invoke(name, json!({"category":"managers","limit":0})),
                    StatusCode::OK
                )
                .await["result"]["isError"],
                true
            );
        }
        if name == "agent_harness_get" {
            assert_eq!(reply["result"]["structuredContent"]["agent_id"], peer);
            assert_eq!(reply["result"]["structuredContent"]["internal"], true);
        }
    }
    assert_eq!(
        response(get(agent), StatusCode::OK).await["result"]["isError"],
        true
    );
    let voices = || invoke("agent_options", json!({"category":"voices","limit":500}));
    let active = response(voices(), StatusCode::OK).await;
    assert!(
        active["result"]["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["value"] == format!("tts:{voice}")),
        "{active}"
    );
    assert!(!active.to_string().contains("synthetic-private-voice"));
    sqlx::query("UPDATE public.llm_providers SET is_active=false WHERE id=$1")
        .bind(provider)
        .execute(pool)
        .await?;
    let inactive = response(voices(), StatusCode::OK).await;
    assert!(
        inactive["result"]["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["value"] != format!("tts:{voice}"))
    );
    sqlx::query("DELETE FROM public.llms WHERE id=$1")
        .bind(voice)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.llm_providers WHERE id=$1")
        .bind(provider)
        .execute(pool)
        .await?;
    accounts::run(pool, client, url, token, agent, peer, role).await?;
    Box::pin(exercise_ask(pool, url, token, agent, peer, manager, role)).await?;
    sqlx::query("DELETE FROM public.agent_teams WHERE agent_id=$1 AND team_id=$2")
        .bind(agent)
        .bind(team)
        .execute(pool)
        .await?;
    assert_eq!(
        response(get(peer), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("DELETE FROM public.assignments WHERE role_id=$1 AND user_id=$2")
        .bind(role)
        .bind(manager)
        .execute(pool)
        .await?;
    assert_eq!(
        response(
            invoke("agent_options", json!({"category":"managers"})),
            StatusCode::OK
        )
        .await["result"]["isError"],
        true
    );
    assert_eq!(
        response(invoke("agent_title_list", json!({})), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("DELETE FROM public.connection_params WHERE connection_id=$1 AND param_name='services.management_scope'")
        .bind(connection).execute(pool).await?;

    sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES('skills','Skills','','{}') ON CONFLICT(code) DO NOTHING").execute(pool).await?;
    let skills:i32=sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='skills' RETURNING id")
        .bind(agent).fetch_one(pool).await?;
    for (args, denied) in [
        (json!({}), false),
        (json!({"agent_id":peer}), true),
        (json!({"administration":true}), true),
    ] {
        assert_eq!(
            response(invoke("skills_list", args), StatusCode::OK).await["result"]["isError"],
            denied
        );
    }
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(skills)
        .execute(pool)
        .await?;
    assert_eq!(
        response(invoke("skills_list", json!({})), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query("DELETE FROM public.connections WHERE id=$1")
        .bind(skills)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
        .bind(role)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.roles WHERE id=$1")
        .bind(role)
        .execute(pool)
        .await?;
    Ok(())
}

async fn exercise_credentials(
    pool: &PgPool,
    client: &Client,
    url: &str,
    root: &str,
    agent: i32,
    session: &str,
) -> Result<(), sqlx::Error> {
    let tokens = format!("{root}/agents/{agent}/mcp-tokens");
    let issued = response(
        client.post(&tokens).bearer_auth(session).json(&json!({"label":"Synthetic credential"})),
        StatusCode::CREATED,
    )
    .await;
    let fresh = issued["id"].as_i64().unwrap() as i32;
    let secret = issued["token"].as_str().unwrap();
    assert!(secret.starts_with("mcp_"));
    let displayed = response(client.get(&tokens).bearer_auth(session), StatusCode::OK).await;
    let masked = displayed.as_array().unwrap().iter().find(|row| row["id"] == fresh).unwrap();
    assert_ne!(masked["token"], secret);
    assert!(!displayed.to_string().contains(secret));
    let version = || sqlx::query_scalar::<_, String>(
        "SELECT xmin::text FROM public.agent_mcp_tokens WHERE id=$1",
    )
    .bind(fresh)
    .fetch_one(pool);
    let before = version().await?;
    let endpoint = format!("{tokens}/{fresh}");
    let unchanged = response(
        client.put(&endpoint).bearer_auth(session)
            .json(&json!({"enabled":true,"label":"Synthetic credential"})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(&unchanged, masked);
    assert_eq!(version().await?, before);
    let removed = client.delete(&endpoint).bearer_auth(session).send().await.unwrap();
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);
    response(
        legacy(client, url, secret, "tools/list", json!({})),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    Ok(())
}

async fn exercise_ask(
    pool: &PgPool,
    url: &str,
    token: &str,
    agent: i32,
    peer: i32,
    manager: i32,
    role: i32,
) -> Result<(), sqlx::Error> {
    use crate::core::params::{self, crypto::Encryption};
    use std::sync::Arc;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .unwrap_or_else(|_| "synthetic legacy master passphrase 01".to_owned());
    let key = Arc::new(Encryption::from_master_key(Some(&master), false).unwrap());
    let (client, base, server) =
        listener_with_encryption(pool.clone(), None, Some(key.clone())).await;
    let url = format!("{}/{}", base, url.rsplit('/').next().unwrap());
    Box::pin(calendar::exercise(pool, &client, &url, token, agent)).await?;
    let listed = response(
        modern(&client, &url, token, "tools/list", json!({})),
        StatusCode::OK,
    )
    .await;
    for name in ["agent_harness_set", "agent_harness_reset"] {
        assert!(
            listed["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == name && t["annotations"]["readOnlyHint"] == false)
        );
    }
    let endpoint = Uuid::new_v4();
    sqlx::query("INSERT INTO public.harnesses
        (id,name,provider_code,driver_code,enabled,model,base_url,api_token_encrypted)
        VALUES ($1,$2,'openai_messages','openai_messages',true,'synthetic','https://synthetic.invalid/v1',$3)")
        .bind(endpoint).bind(format!("Synthetic {endpoint}")).bind(key.encrypt("synthetic-private")).execute(pool).await?;
    sqlx::query(
        "INSERT INTO public.agent_harnesses(id,agent_id,harness_id,provider_code,lifecycle_status)
        VALUES(gen_random_uuid(),$1,$2,'openai_messages','ready')",
    )
    .bind(peer)
    .bind(endpoint)
    .execute(pool)
    .await?;
    sqlx::query(
        "UPDATE public.agents SET agent_driver='openai_messages',work_harness_id=$2 WHERE id=$1",
    )
    .bind(peer)
    .bind(endpoint)
    .execute(pool)
    .await?;
    let signing = params::auth_key(pool, &key).await.unwrap();
    let email: String = sqlx::query_scalar("SELECT email FROM public.users WHERE id=$1")
        .bind(manager)
        .fetch_one(pool)
        .await?;
    let session = jsonwebtoken::encode(
        &jsonwebtoken::Header::default(),
        &json!({"sub":email,"user_id":manager,"role_id":role,
        "exp":chrono::Utc::now().timestamp()+120}),
        &jsonwebtoken::EncodingKey::from_secret(signing.as_bytes()).expect("valid test signing key"),
    )
    .unwrap();
    let root = base.strip_suffix("/mcp").unwrap();
    let approvals = format!("{root}/services/action-authorizations");
    Box::pin(console::exercise(pool, &client, &url, token, agent, &key)).await?;
    Box::pin(search::exercise(pool, &client, &url, token, agent)).await?;
    Box::pin(mail::exercise(pool, &client, &url, token, agent, &key, &session, &approvals, role)).await?;
    let call = |target: i32, meta: Value| {
        legacy(
            &client,
            &url,
            token,
            "tools/call",
            json!({"name":"agent_harness_reset","arguments":{"agent_id":target},"_meta":meta}),
        )
    };
    let pending = response(call(peer, json!({})), StatusCode::OK).await;
    let meta = &pending["result"]["_meta"];
    let control = &meta["galaris.authorization/v1"];
    assert_eq!(control["status"], "pending", "{pending}");
    let request: Uuid = serde_json::from_value(control["request_id"].clone()).unwrap();
    let driver = || {
        sqlx::query_scalar::<_, String>("SELECT agent_driver FROM public.agents WHERE id=$1")
            .bind(peer)
            .fetch_one(pool)
    };
    assert_eq!(driver().await?, "openai_messages");
    let token_id: i32 = sqlx::query_scalar(
        "SELECT id FROM public.agent_mcp_tokens WHERE agent_id=$1 AND NOT hidden",
    )
    .bind(agent)
    .fetch_one(pool)
    .await?;
    Box::pin(exercise_credentials(pool, &client, &url, root, agent, &session)).await?;
    let toggle = |enabled: bool| {
        client
            .put(format!("{root}/agents/{agent}/mcp-tokens/{token_id}"))
            .bearer_auth(&session)
            .json(&json!({"enabled":enabled}))
    };
    let list = || {
        client
            .get(format!("{approvals}?agent_id={agent}"))
            .bearer_auth(&session)
    };
    let summary = response(list(), StatusCode::OK).await;
    assert_eq!(summary["items"][0]["id"], json!(request), "{summary}");
    assert!(
        summary["items"][0]["preview"]
            .as_str()
            .unwrap()
            .contains(&format!("#{} → internal", peer))
    );
    response(toggle(false), StatusCode::OK).await;
    response(toggle(true), StatusCode::OK).await;
    assert_eq!(response(list(), StatusCode::OK).await["items"], json!([]));
    let answer = |id: Uuid| {
        client
            .post(format!("{approvals}/{id}/answer"))
            .bearer_auth(&session)
            .json(&json!({"approved":true}))
    };
    assert!(!answer(request).send().await.unwrap().status().is_success());
    assert_eq!(
        response(call(peer, meta.clone()), StatusCode::OK).await["result"]["isError"],
        true
    );
    sqlx::query(
        "DELETE FROM public.service_action_authorizations WHERE id=$1 AND status='invalidated'",
    )
    .bind(request)
    .execute(pool)
    .await?;
    let unexpected = response(legacy(
        &client, &url, token, "tools/call",
        json!({"name":"agent_harness_reset","arguments":{"agent_id":peer,"dry_run":true}}),
    ), StatusCode::OK).await;
    assert_eq!(unexpected["result"]["isError"], true, "{unexpected}");
    assert!(unexpected["result"]["content"][0]["text"].as_str().unwrap().contains("unknown"));
    assert!(unexpected["result"].get("_meta").is_none());
    assert_eq!(response(list(), StatusCode::OK).await["items"], json!([]));
    assert_eq!(driver().await?, "openai_messages");
    // The approval belongs to the typed target, including when a client
    // resubmits the same ID as a JSON number after initially sending text.
    let pending = response(legacy(
        &client, &url, token, "tools/call",
        json!({"name":"agent_harness_reset","arguments":{"agent_id":peer.to_string()}}),
    ), StatusCode::OK).await;
    let meta = &pending["result"]["_meta"];
    let request: Uuid =
        serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone()).unwrap();
    assert_eq!(
        response(answer(request), StatusCode::OK).await["accepted"],
        true
    );
    assert_eq!(
        response(call(agent, meta.clone()), StatusCode::OK).await["result"]["isError"],
        true
    );
    assert_eq!(driver().await?, "openai_messages");
    let completed = response(call(peer, meta.clone()), StatusCode::OK).await;
    assert_eq!(completed["result"]["isError"], false, "{completed}");
    assert_eq!(completed["result"]["structuredContent"]["internal"], true);
    assert_eq!(driver().await?, "internal");
    let replay = response(call(peer, meta.clone()), StatusCode::OK).await;
    assert_eq!(replay["result"], completed["result"]);
    let state:(String,bool,bool)=sqlx::query_as("SELECT status,encrypted_arguments IS NULL,encrypted_receipt IS NOT NULL FROM public.service_action_authorizations WHERE id=$1")
        .bind(request).fetch_one(pool).await?;
    assert_eq!(state, ("completed".into(), true, true));
    // Exercise the management grants independently of the default profile.
    // A configured image provider may legitimately operate without an API key.
    let previous_profile: Option<i32> =
        sqlx::query_scalar("SELECT profile_id FROM agents WHERE id=$1")
            .bind(agent)
            .fetch_one(pool)
            .await?;
    let text_profile: i32 = sqlx::query_scalar(
        "INSERT INTO llm_profiles(code,label,created_at,updated_at)
         VALUES($1,'Synthetic profile without images',now(),now()) RETURNING id",
    )
    .bind(Uuid::new_v4().simple().to_string())
    .fetch_one(pool)
    .await?;
    let set_profile = "UPDATE agents SET profile_id=$1 WHERE id=$2";
    sqlx::query(set_profile)
        .bind(text_profile)
        .bind(agent)
        .execute(pool)
        .await?;
    references::run(
        pool, &client, &url, token, agent, peer, role, &session, &approvals,
    )
    .await?;
    sqlx::query(set_profile)
        .bind(previous_profile)
        .bind(agent)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM llm_profiles WHERE id=$1")
        .bind(text_profile)
        .execute(pool)
        .await?;
    Box::pin(inspection::run(
        pool, &client, &url, token, agent, peer, role, &session, &approvals,
    ))
    .await?;
    accounts::mutations(
        pool, &client, &url, token, agent, peer, role, &session, &approvals,
    )
    .await?;
    lab::commands(pool,&client,&url,token,agent,role,&session,&approvals).await?;
    topics::exercise(pool,&client,&url,token,agent,role,&session,&approvals).await?;
    skills::exercise(pool,&client,&url,token,agent,role,&session,&approvals).await?;
    process::change::exercise(
        pool, &client, &url, token, agent, peer, role, &session, &approvals,
    )
    .await?;
    goals::exercise(pool,&client,&url,token,agent,peer,manager,role,&session,&approvals).await?;
    analysis::exercise(pool, &client, &url, token, agent, role, &session, &approvals).await?;
    portraits::run(
        pool, &client, &url, token, agent, peer, manager, &session, &approvals,
    )
    .await?;
    super::external::exercise(
        pool, &client, &url, token, agent, &session, &approvals, &key,
    )
    .await?;
    server.abort();
    sqlx::query("DELETE FROM public.service_action_authorizations WHERE id=$1")
        .bind(request)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.agent_harnesses WHERE harness_id=$1")
        .bind(endpoint)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.harnesses WHERE id=$1")
        .bind(endpoint)
        .execute(pool)
        .await?;
    Ok(())
}
#[path = "administration/references.rs"]
mod references;
