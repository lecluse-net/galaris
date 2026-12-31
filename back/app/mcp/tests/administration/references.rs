use super::*;

pub(super) async fn run(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    peer: i32,
    role: i32,
    session: &str,
    approvals: &str,
) -> Result<(), sqlx::Error> {
    crate::subscribe_agent_events();
    let listings = || modern(client, url, token, "tools/list", json!({}));
    let invoke = |name: &str, args: Value, meta: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":name,"arguments":args,"_meta":meta}),
        )
    };
    let approve = |id: Uuid| {
        client
            .post(format!("{approvals}/{id}/answer"))
            .bearer_auth(session)
            .json(&json!({"approved":true}))
    };
    let changes = crate::app::services::native_capabilities::Reference::ALL;
    let visible = |menu: &Value| {
        menu["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| changes.iter().any(|op| op.tool().name == t["name"]))
            .count()
    };
    assert_eq!(visible(&response(listings(), StatusCode::OK).await), 5);
    // A replacement while the human decides invalidates the displayed target,
    // even if an old writer failed to increment the agent revision.
    let avatar = "agent_avatar_delete";
    let args = json!({"agent_id":peer});
    let change = "UPDATE public.agents SET avatar=$2 WHERE id=$1";
    sqlx::query(change)
        .bind(peer)
        .bind(b"original".as_slice())
        .execute(pool)
        .await?;
    let pending = response(invoke(avatar, args.clone(), json!({})), StatusCode::OK).await;
    let meta = &pending["result"]["_meta"];
    let control = &meta["galaris.authorization/v1"];
    assert_eq!(control["status"], "pending", "{pending}");
    let id: Uuid = serde_json::from_value(control["request_id"].clone()).unwrap();
    sqlx::query(change)
        .bind(peer)
        .bind(b"replacement".as_slice())
        .execute(pool)
        .await?;
    assert!(!approve(id).send().await.unwrap().status().is_success());
    sqlx::query(change)
        .bind(peer)
        .bind(b"original".as_slice())
        .execute(pool)
        .await?;
    assert_eq!(
        response(approve(id), StatusCode::OK).await["accepted"],
        true
    );
    let result = response(invoke(avatar, args.clone(), meta.clone()), StatusCode::OK).await;
    let data = &result["result"]["structuredContent"];
    assert_eq!(data["id"], peer, "{result}");
    assert_eq!(data["has_avatar"], false);
    let replay = response(invoke(avatar, args, meta.clone()), StatusCode::OK).await;
    assert_eq!(replay["result"], result["result"]);
    sqlx::query(
        "DELETE FROM public.service_action_authorizations WHERE id=$1 AND status='completed'",
    )
    .bind(id)
    .execute(pool)
    .await?;
    // A known URI cannot authorize different bytes after approval.
    let mut image = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(620, 310)
        .write_to(&mut image, image::ImageFormat::Png)
        .unwrap();
    let source = image.into_inner();
    sqlx::query(change)
        .bind(agent)
        .bind(&source)
        .execute(pool)
        .await?;
    let set = "agent_avatar_set";
    let args = json!({"agent_id":peer,"uri":format!("galaris://agent/{agent}/avatar")});
    let pending = response(invoke(set, args.clone(), json!({})), StatusCode::OK).await;
    let meta = &pending["result"]["_meta"];
    let id: Uuid =
        serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone()).unwrap();
    sqlx::query(change)
        .bind(agent)
        .bind(b"changed".as_slice())
        .execute(pool)
        .await?;
    assert!(!approve(id).send().await.unwrap().status().is_success());
    sqlx::query(change)
        .bind(agent)
        .bind(&source)
        .execute(pool)
        .await?;
    assert_eq!(
        response(approve(id), StatusCode::OK).await["accepted"],
        true
    );
    let result = response(invoke(set, args.clone(), meta.clone()), StatusCode::OK).await;
    assert_eq!(
        result["result"]["structuredContent"]["has_avatar"], true,
        "{result}"
    );
    let stored = "SELECT avatar,updated_at::text FROM public.agents WHERE id=$1";
    let after: (Vec<u8>, String) = sqlx::query_as(stored).bind(peer).fetch_one(pool).await?;
    assert!(after.0.starts_with(&[0xff, 0xd8]));
    assert_eq!(image::load_from_memory(&after.0).unwrap().width(), 500);
    let replay = response(invoke(set, args, meta.clone()), StatusCode::OK).await;
    assert_eq!(replay["result"], result["result"]);
    assert_eq!(
        sqlx::query_as::<_, (Vec<u8>, String)>(stored)
            .bind(peer)
            .fetch_one(pool)
            .await?,
        after
    );
    sqlx::query(
        "DELETE FROM public.service_action_authorizations WHERE id=$1 AND status='completed'",
    )
    .bind(id)
    .execute(pool)
    .await?;
    // Leave the directory fixtures without portraits for the subsequent
    // tests of generation and nullable resource URIs.
    sqlx::query("UPDATE public.agents SET avatar=NULL WHERE id IN ($1,$2)")
        .bind(agent)
        .bind(peer)
        .execute(pool)
        .await?;
    for changes in [
        json!({"agent_driver":"internal"}),
        json!({"code":"another"}),
        json!({"team_ids":[]}),
        json!({"user_id":1}),
    ] {
        let refused = response(
            invoke(
                "agent_update",
                json!({"agent_id":peer,"changes":changes}),
                json!({}),
            ),
            StatusCode::OK,
        )
        .await;
        assert!(
            refused["result"]["_meta"]["galaris.authorization/v1"].is_null(),
            "{refused}"
        );
        assert_eq!(refused["result"]["isError"], true, "{refused}");
    }
    let (victim,team):(i32,i32)=sqlx::query_as(
        "WITH created AS (INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
        SELECT $1,user_id,title_id,'Archive','Fixture' FROM public.agents WHERE id=$2 RETURNING id)
        SELECT created.id,t.team_id FROM created CROSS JOIN public.agent_teams t WHERE t.agent_id=$2 LIMIT 1")
        .bind(format!("archive-{}",Uuid::new_v4().simple())).bind(agent).fetch_one(pool).await?;
    let (manager, title): (i32, i32) =
        sqlx::query_as("SELECT user_id,title_id FROM public.agents WHERE id=$1")
            .bind(agent)
            .fetch_one(pool)
            .await?;
    for (manager, driver, teams) in [
        (Value::Null, "internal", vec![team]),
        (json!(manager), "internal", vec![]),
        (json!(manager), "openai_messages", vec![team]),
        (json!(manager), "internal", vec![team]),
    ] {
        let refused=response(invoke("agent_create",json!({"configuration":{"user_id":manager,"title_id":title,"code":"new-agent","first_name":"New","agent_driver":driver,"team_ids":teams}}),json!({})),StatusCode::OK).await;
        assert!(
            refused["result"]["_meta"]["galaris.authorization/v1"].is_null(),
            "{refused}"
        );
        assert_eq!(refused["result"]["isError"], true, "{refused}");
    }
    let archive =
        |target: i32, meta: Value| invoke("agent_delete", json!({"agent_id":target}), meta);
    for target in [agent, victim] {
        let refused = response(archive(target, json!({})), StatusCode::OK).await;
        assert!(
            refused["result"]["_meta"]["galaris.authorization/v1"].is_null(),
            "{refused}"
        );
        assert_eq!(refused["result"]["isError"], true, "{refused}");
    }
    let join = "INSERT INTO public.agent_teams(agent_id,team_id) VALUES($1,$2)";
    let leave = "DELETE FROM public.agent_teams WHERE agent_id=$1 AND team_id=$2";
    sqlx::query(join)
        .bind(victim)
        .bind(team)
        .execute(pool)
        .await?;
    let edit = json!({"agent_id":victim,"changes":{"job_title":"Synthetic profile edit","job_description":null}});
    let pending = response(
        invoke("agent_update", edit.clone(), json!({})),
        StatusCode::OK,
    )
    .await;
    let meta = &pending["result"]["_meta"];
    let control = &meta["galaris.authorization/v1"];
    assert_eq!(control["status"], "pending", "{pending}");
    let id: Uuid = serde_json::from_value(control["request_id"].clone()).unwrap();
    assert_eq!(
        response(approve(id), StatusCode::OK).await["accepted"],
        true
    );
    let result = response(
        invoke("agent_update", edit.clone(), meta.clone()),
        StatusCode::OK,
    )
    .await;
    let data = &result["result"]["structuredContent"];
    assert_eq!(data["id"], victim, "{result}");
    assert_eq!(data["job_title"], "Synthetic profile edit");
    assert_eq!(data["job_description"], Value::Null);
    let replay = response(invoke("agent_update", edit, meta.clone()), StatusCode::OK).await;
    assert_eq!(replay["result"], result["result"]);
    let jobs=sqlx::query("DELETE FROM public.memory_automation_jobs WHERE kind='source_projection' AND payload->>'source_kind'='agent' AND payload->>'source_id'=$1 AND payload->>'action'='upsert'").bind(victim.to_string()).execute(pool).await?;
    assert_eq!(jobs.rows_affected(), 1);
    sqlx::query(
        "DELETE FROM public.service_action_authorizations WHERE id=$1 AND status='completed'",
    )
    .bind(id)
    .execute(pool)
    .await?;
    let pending = response(archive(victim, json!({})), StatusCode::OK).await;
    let meta = &pending["result"]["_meta"];
    let control = &meta["galaris.authorization/v1"];
    assert_eq!(control["status"], "pending", "{pending}");
    let id: Uuid = serde_json::from_value(control["request_id"].clone()).unwrap();
    assert_eq!(
        response(approve(id), StatusCode::OK).await["accepted"],
        true
    );
    sqlx::query(leave)
        .bind(victim)
        .bind(team)
        .execute(pool)
        .await?;
    let refused = response(archive(victim, meta.clone()), StatusCode::OK).await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT deleted_at IS NULL FROM public.agents WHERE id=$1")
            .bind(victim)
            .fetch_one(pool)
            .await?
    );
    sqlx::query(join)
        .bind(victim)
        .bind(team)
        .execute(pool)
        .await?;
    let result = response(archive(victim, meta.clone()), StatusCode::OK).await;
    let data = &result["result"]["structuredContent"];
    assert_eq!(data["agent_id"], victim, "{result}");
    assert_eq!(data["deleted"], true);
    let replay = response(archive(victim, meta.clone()), StatusCode::OK).await;
    assert_eq!(replay["result"], result["result"]);
    let jobs=sqlx::query("DELETE FROM public.memory_automation_jobs WHERE kind='source_projection' AND payload->>'source_kind'='agent' AND payload->>'source_id'=$1 AND payload->>'action'='delete'").bind(victim.to_string()).execute(pool).await?;
    assert_eq!(jobs.rows_affected(), 1);
    sqlx::query(
        "DELETE FROM public.service_action_authorizations WHERE id=$1 AND status='completed'",
    )
    .bind(id)
    .execute(pool)
    .await?;
    sqlx::query(leave)
        .bind(victim)
        .bind(team)
        .execute(pool)
        .await?;
    assert_eq!(sqlx::query("DELETE FROM public.agents WHERE id=$1 AND deleted_at IS NOT NULL AND deleted_by IS NOT NULL").bind(victim).execute(pool).await?.rows_affected(),1);
    sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code IN ('TEAM_EDIT','AGENT_MANAGE_ALL')").bind(role).execute(pool).await?;
    assert_eq!(visible(&response(listings(), StatusCode::OK).await), 5);
    let account:i32=sqlx::query_scalar("UPDATE public.connection_params p SET param_value='all' FROM public.connections c JOIN public.services s ON s.id=c.service_id
       WHERE c.agent_id=$1 AND c.id=p.connection_id AND s.code='agent' AND p.param_name='services.management_scope' RETURNING c.id").bind(agent).fetch_one(pool).await?;
    let menu = response(listings(), StatusCode::OK).await;
    assert_eq!(visible(&menu), 11, "{menu}");
    let allow_team = "INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='TEAM_MEMBERS_EDIT'";
    let block_team = "DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id IN (SELECT id FROM public.privileges WHERE code='TEAM_MEMBERS_EDIT')";
    sqlx::query(allow_team).bind(role).execute(pool).await?;
    assert_eq!(visible(&response(listings(), StatusCode::OK).await), 12);
    let title: i32 = sqlx::query_scalar("SELECT title_id FROM public.agents WHERE id=$1")
        .bind(agent)
        .fetch_one(pool)
        .await?;
    for (name, args) in [
        (
            "agent_title_update",
            json!({"title_id":title,"changes":{"label":"Self"}}),
        ),
        (
            "agent_title_create",
            json!({"configuration":{"gender":"N","label":"Wrong"}}),
        ),
        (
            "agent_group_update",
            json!({"group_id":1,"changes":{"name":null}}),
        ),
    ] {
        let refused = response(invoke(name, args, json!({})), StatusCode::OK).await;
        assert!(
            refused["result"]["_meta"]["galaris.authorization/v1"].is_null(),
            "{refused}"
        );
        assert_eq!(refused["result"]["isError"], true, "{refused}");
    }
    for (family, configuration, changes) in [
        (
            "title",
            json!({"label":"Synthetic reference","gender":"F"}),
            json!({"gender":"M"}),
        ),
        (
            "group",
            json!({"name":"Synthetic group","order":8}),
            json!({"order":14}),
        ),
    ] {
        let mut target = Value::Null;
        for operation in ["create", "update", "delete"] {
            if family == "group" && operation == "delete" {
                let name = "agent_team_set";
                let own = json!({"agent_id":agent,"team_id":target,"present":true});
                let refused = response(invoke(name, own, json!({})), StatusCode::OK).await;
                assert!(
                    refused["result"]["_meta"]["galaris.authorization/v1"].is_null(),
                    "{refused}"
                );
                assert_eq!(refused["result"]["isError"], true, "{refused}");
                for present in [true, false] {
                    let args = json!({"agent_id":peer,"team_id":target,"present":present});
                    let pending =
                        response(invoke(name, args.clone(), json!({})), StatusCode::OK).await;
                    let meta = &pending["result"]["_meta"];
                    let control = &meta["galaris.authorization/v1"];
                    assert_eq!(control["status"], "pending", "{pending}");
                    let id: Uuid = serde_json::from_value(control["request_id"].clone()).unwrap();
                    sqlx::query(block_team).bind(role).execute(pool).await?;
                    assert!(!approve(id).send().await.unwrap().status().is_success());
                    sqlx::query(allow_team).bind(role).execute(pool).await?;
                    assert_eq!(
                        response(approve(id), StatusCode::OK).await["accepted"],
                        true
                    );
                    let result =
                        response(invoke(name, args.clone(), meta.clone()), StatusCode::OK).await;
                    assert_eq!(result["result"]["isError"], false, "{result}");
                    let data = &result["result"]["structuredContent"];
                    assert_eq!(data["id"], peer);
                    assert_eq!(
                        data["team_ids"].as_array().unwrap().contains(&target),
                        present
                    );
                    let replay = response(invoke(name, args, meta.clone()), StatusCode::OK).await;
                    assert_eq!(replay["result"], result["result"]);
                    sqlx::query("DELETE FROM public.service_action_authorizations WHERE id=$1 AND status='completed'").bind(id).execute(pool).await?;
                }
            }
            let tool = format!("agent_{family}_{operation}");
            let key = format!("{family}_id");
            let args = match operation {
                "create" => json!({"configuration":configuration}),
                "update" => json!({(key.as_str()):target,"changes":changes}),
                _ => json!({(key.as_str()):target}),
            };
            let pending = response(invoke(&tool, args.clone(), json!({})), StatusCode::OK).await;
            let meta = &pending["result"]["_meta"];
            let control = &meta["galaris.authorization/v1"];
            assert_eq!(control["status"], "pending", "{tool} {pending}");
            let id: Uuid = serde_json::from_value(control["request_id"].clone()).unwrap();
            if operation == "update" && family == "title" {
                let target = target.as_i64().unwrap() as i32;
                sqlx::query("UPDATE public.titles SET label='Changed' WHERE id=$1")
                    .bind(target)
                    .execute(pool)
                    .await?;
                assert!(!approve(id).send().await.unwrap().status().is_success());
                sqlx::query("UPDATE public.titles SET label='Synthetic reference' WHERE id=$1")
                    .bind(target)
                    .execute(pool)
                    .await?;
            }
            assert_eq!(
                response(approve(id), StatusCode::OK).await["accepted"],
                true
            );
            let result = response(invoke(&tool, args.clone(), meta.clone()), StatusCode::OK).await;
            let data = &result["result"]["structuredContent"];
            assert_eq!(result["result"]["isError"], false, "{tool} {result}");
            match operation {
                "create" => {
                    target = data["id"].clone();
                    assert!(target.is_number());
                }
                "update" => {
                    assert_eq!(data["id"], target);
                    for (key, value) in changes.as_object().unwrap() {
                        assert_eq!(data[key], *value);
                    }
                }
                _ => {
                    assert_eq!(data["deleted"], true);
                    assert_eq!(data[&key], target);
                }
            }
            let replay = response(invoke(&tool, args, meta.clone()), StatusCode::OK).await;
            assert_eq!(replay["result"], result["result"], "{tool}");
            let removed=sqlx::query("DELETE FROM public.service_action_authorizations WHERE id=$1 AND status='completed' AND encrypted_receipt IS NOT NULL").bind(id).execute(pool).await?;
            assert_eq!(removed.rows_affected(), 1);
        }
    }
    sqlx::query(block_team).bind(role).execute(pool).await?;
    sqlx::query("UPDATE public.connection_params SET param_value='team' WHERE connection_id=$1 AND param_name='services.management_scope'").bind(account).execute(pool).await?;
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id IN (SELECT id FROM public.privileges WHERE code IN ('TEAM_EDIT','AGENT_MANAGE_ALL'))").bind(role).execute(pool).await?;
    Ok(())
}
