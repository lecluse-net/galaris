use super::*;
pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    role: i32,
    session: &str,
    approvals: &str,
) -> Result<(), sqlx::Error> {
    let call = |name: &str, args: Value, meta: Value| {
        legacy(
            client,
            url,
            token,
            "tools/call",
            json!({"name":name,"arguments":args,"_meta":meta}),
        )
    };
    let account:i32=sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='skills' RETURNING id").bind(agent).fetch_one(pool).await?;
    let category: i32 =
        sqlx::query_scalar("INSERT INTO public.skill_categories(label) VALUES($1) RETURNING id")
            .bind(Uuid::new_v4().to_string())
            .fetch_one(pool)
            .await?;
    let skill: i32 = sqlx::query_scalar(
        "INSERT INTO public.skills(code,label,category_id) VALUES($1,'Synthetic',$2) RETURNING id",
    )
    .bind(format!("example-{}", Uuid::new_v4().simple()))
    .bind(category)
    .fetch_one(pool)
    .await?;
    let inserted:Vec<i32>=sqlx::query_scalar("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code IN ('SKILL_EDIT','SKILL_ASSIGN','AGENT_MANAGE_ALL') ON CONFLICT DO NOTHING RETURNING privilege_id").bind(role).fetch_all(pool).await?;
    let assignment = json!({"skill_id":skill,"agent_id":agent,"state":"enabled"});
    let refused = response(
        call("skill_set_authorization", assignment.clone(), json!({})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(refused["result"]["isError"], true);
    assert!(refused["result"]["_meta"]["galaris.authorization/v1"].is_null());
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'services.management_scope','all')").bind(account).execute(pool).await?;
    for (name, args) in [
        (
            "skill_update",
            json!({"skill_id":skill,"expected_revision":1,"label":"Updated"}),
        ),
        (
            "skill_set_enabled",
            json!({"skill_id":skill,"expected_revision":2,"enabled":false,"administration":true}),
        ),
        (
            "skill_set_category_authorization",
            json!({"category_id":category,"agent_id":agent,"state":"disabled"}),
        ),
        ("skill_set_authorization", assignment),
    ] {
        let request = response(call(name, args.clone(), json!({})), StatusCode::OK).await;
        let meta = &request["result"]["_meta"];
        assert_eq!(
            meta["galaris.authorization/v1"]["status"], "pending",
            "{name} {request}"
        );
        let ticket: Uuid =
            serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone()).unwrap();
        assert_eq!(
            response(
                client
                    .post(format!("{approvals}/{ticket}/answer"))
                    .bearer_auth(session)
                    .json(&json!({"approved":true})),
                StatusCode::OK
            )
            .await["accepted"],
            true
        );
        let done = response(call(name, args.clone(), meta.clone()), StatusCode::OK).await;
        assert_eq!(done["result"]["isError"], false, "{name} {done}");
        let body = &done["result"]["structuredContent"];
        match name {
            "skill_set_authorization" => {
                assert_eq!(body["agent_state"], "enabled");
                assert_eq!(body["category_state"], "disabled");
                assert_eq!(body["effective"], false);
            }
            "skill_set_category_authorization" => assert_eq!(body["state"], "disabled"),
            "skill_update" => assert_eq!(body["revision"], 2),
            _ => assert_eq!(body["revision"], 3),
        }
        assert_eq!(
            response(call(name, args, meta.clone()), StatusCode::OK).await["result"],
            done["result"]
        );
    }
    let stored: (String, bool, i32) =
        sqlx::query_as("SELECT label,enabled,revision FROM public.skills WHERE id=$1")
            .bind(skill)
            .fetch_one(pool)
            .await?;
    assert_eq!(stored, ("Updated".into(), false, 3));
    {
        let root = std::env::var_os("GALARIS_SKILLS_ROOT")
            .map(std::path::PathBuf::from)
            .filter(|p| p.starts_with(std::env::temp_dir()))
            .expect("MCP skill transfers require the isolated test library");
        let code = format!("private-{}", Uuid::new_v4().simple());
        let target = format!("shared-{}", Uuid::new_v4().simple());
        let private = root.join(".personal").join(agent.to_string()).join(&code);
        std::fs::create_dir_all(&private)?;
        std::fs::write(
            private.join("SKILL.md"),
            format!(
                "---\nname: {code}\ndescription: A synthetic teaching guide\n---\n# Teaching guide\n"
            ),
        )?;
        // A whole window of missing packages must not hide a later valid
        // guide or consume slots in the public skills_list page.
        let absent: Vec<i32> = sqlx::query_scalar(
            "WITH missing AS (
                INSERT INTO public.skills(code,label,owner_agent_id)
                SELECT $1::text||n::text,'Missing fixture',$2 FROM generate_series(1,65) n
                RETURNING id
             )
             INSERT INTO public.agent_skills(agent_id,skill_id,active)
             SELECT $2,id,true FROM missing RETURNING skill_id",
        )
        .bind(format!("absent-{}-", Uuid::new_v4().simple()))
        .bind(agent)
        .fetch_all(pool)
        .await?;
        let package:i32=sqlx::query_scalar("INSERT INTO public.skills(code,label,owner_agent_id) VALUES($1,'Private',$2) RETURNING id").bind(&code).bind(agent).fetch_one(pool).await?;
        sqlx::query("INSERT INTO public.agent_skills(agent_id,skill_id,active) VALUES($1,$2,true)")
            .bind(agent)
            .bind(package)
            .execute(pool)
            .await?;
        let by_name = json!({"skill_code":code,"owner_agent_id":agent});
        let by_id = json!({"skill_id":package});
        for args in [by_name.clone(), by_id.clone()] {
            let guide = response(call("skill_read", args, json!({})), StatusCode::OK).await;
            assert_eq!(guide["result"]["isError"], false, "{guide}");
            assert!(guide["result"]["content"][0]["text"].as_str().unwrap().contains("Teaching guide"));
        }
        let no_owner = response(
            call("skill_read", json!({"skill_code":code}), json!({})),
            StatusCode::OK,
        )
        .await;
        assert_eq!(no_owner["result"]["isError"], true, "{no_owner}");
        for assigned in [true, false] {
            if !assigned {
                sqlx::query("DELETE FROM public.agent_skills WHERE agent_id=$1 AND skill_id=$2")
                    .bind(agent)
                    .bind(package)
                    .execute(pool)
                    .await?;
            }
            let view = response(call("skills_list", json!({}), json!({})), StatusCode::OK).await;
            assert_eq!(view["result"]["isError"], false, "{view}");
            assert_eq!(view["result"]["content"][0]["text"].as_str().unwrap().contains(&code), assigned);
        }
        for args in [by_name, by_id] {
            let guide = response(call("skill_read", args, json!({})), StatusCode::OK).await;
            assert_eq!(guide["result"]["isError"], true, "{guide}");
        }
        sqlx::query("DELETE FROM public.agent_skills WHERE skill_id=ANY($1)")
            .bind(&absent)
            .execute(pool)
            .await?;
        sqlx::query("DELETE FROM public.skills WHERE id=ANY($1)")
            .bind(absent)
            .execute(pool)
            .await?;
        let administrative = json!({"skill_id":package,"administration":true});
        let view = response(
            call(
                "skills_list",
                json!({"agent_id":agent,"administration":true,"include_unavailable":true}),
                json!({}),
            ),
            StatusCode::OK,
        )
        .await;
        assert_eq!(view["result"]["isError"], false, "{view}");
        assert!(
            view["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains(&code)
        );
        let guide = response(
            call("skill_read", administrative.clone(), json!({})),
            StatusCode::OK,
        )
        .await;
        assert_eq!(guide["result"]["isError"], false, "{guide}");
        assert!(
            guide["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Teaching guide")
        );
        sqlx::query("UPDATE public.connection_params SET param_value='personal' WHERE connection_id=$1 AND param_name='services.management_scope'").bind(account).execute(pool).await?;
        assert_eq!(
            response(
                call("skill_read", administrative, json!({})),
                StatusCode::OK
            )
            .await["result"]["isError"],
            true
        );
        sqlx::query("UPDATE public.connection_params SET param_value='all' WHERE connection_id=$1 AND param_name='services.management_scope'").bind(account).execute(pool).await?;
        let files:i32=sqlx::query_scalar("INSERT INTO connections(agent_id,service_id,active) SELECT $1,id,true FROM services WHERE code='file_sharing' RETURNING id")
            .bind(agent).fetch_one(pool).await?;
        #[cfg(target_os="linux")]
        Box::pin(super::pdf::exercise(pool,client,url,token,agent,role,session,approvals)).await?;
        let root_uri = format!("galaris://skill/personnal/{agent}/{code}/");
        std::fs::write(private.join("original.md"), "Synthetic")?;
        for (name, arguments) in [
            ("file_delete", json!({"uri":format!("{root_uri}SKILL.md")})),
            (
                "file_delete",
                json!({"uri":format!("document://{}",Uuid::new_v4())}),
            ),
            (
                "file_move",
                json!({"source":format!("{root_uri}original.md"),"destination":format!("{root_uri}../outside.md")}),
            ),
            (
                "file_move",
                json!({"source":format!("{root_uri}original.md"),"destination":format!("galaris://skill/{code}/outside.md")}),
            ),
        ] {
            let refused = response(call(name, arguments, json!({})), StatusCode::OK).await;
            assert_eq!(refused["result"]["isError"], true, "{refused}");
            assert!(refused["result"]["_meta"]["galaris.authorization/v1"].is_null());
        }
        let operation = Uuid::new_v4();
        for (name, args) in [
            (
                "file_move",
                json!({"source":format!("{root_uri}original.md"),"destination":format!("{root_uri}references/rule.md")}),
            ),
            (
                "file_delete",
                json!({"uri":format!("{root_uri}references/rule.md")}),
            ),
            (
                "skill_release_ownership",
                json!({"skill_id":package,"expected_revision":3,"operation_id":operation,"new_code":target}),
            ),
            (
                "skill_delete",
                json!({"skill_id":package,"expected_revision":4,"administration":true}),
            ),
        ] {
            let request = response(call(name, args.clone(), json!({})), StatusCode::OK).await;
            let meta = &request["result"]["_meta"];
            assert_eq!(
                meta["galaris.authorization/v1"]["status"], "pending",
                "{name} {request}"
            );
            let ticket: Uuid =
                serde_json::from_value(meta["galaris.authorization/v1"]["request_id"].clone())
                    .unwrap();
            assert_eq!(
                response(
                    client
                        .post(format!("{approvals}/{ticket}/answer"))
                        .bearer_auth(session)
                        .json(&json!({"approved":true})),
                    StatusCode::OK
                )
                .await["accepted"],
                true
            );
            let done = response(call(name, args.clone(), meta.clone()), StatusCode::OK).await;
            assert_eq!(done["result"]["isError"], false, "{name} {done}");
            let body = &done["result"]["structuredContent"];
            if name.starts_with("file_") {
                let changed: Value =
                    serde_json::from_str(body["result"].as_str().unwrap()).unwrap();
                assert!(private.join("SKILL.md").is_file());
                assert!(!private.join("original.md").exists());
                if name == "file_move" {
                    assert_eq!(changed["revision"], 2);
                    assert_eq!(
                        std::fs::read_to_string(private.join("references/rule.md"))?,
                        "Synthetic"
                    );
                } else {
                    assert_eq!(changed["revision"], 3);
                    assert_eq!(changed["size"], 9);
                    assert!(!private.join("references/rule.md").exists());
                }
            } else if name == "skill_release_ownership" {
                assert_eq!(body["revision"], 4);
                assert!(!private.exists());
                assert!(
                    std::fs::read_to_string(root.join(&target).join("SKILL.md"))?.contains(&target)
                );
                assert!(sqlx::query_scalar::<_,bool>("SELECT actor_agent_id=$2 AND actor_user_id IS NULL FROM public.skill_ownership_releases WHERE id=$1").bind(operation).bind(agent).fetch_one(pool).await?);
            } else {
                assert_eq!(body["revision"], 5);
                assert!(!root.join(&target).exists());
            }
            assert_eq!(
                response(call(name, args, meta.clone()), StatusCode::OK).await["result"],
                done["result"]
            );
        }
        sqlx::query("DELETE FROM public.service_action_authorizations WHERE connection_id=$1")
            .bind(files)
            .execute(pool)
            .await?;
        sqlx::query("DELETE FROM public.connections WHERE id=$1")
            .bind(files)
            .execute(pool)
            .await?;
        sqlx::query("DELETE FROM public.skill_ownership_releases WHERE id=$1")
            .bind(operation)
            .execute(pool)
            .await?;
        sqlx::query("DELETE FROM public.skills WHERE id=$1")
            .bind(package)
            .execute(pool)
            .await?;
    }
    sqlx::query("DELETE FROM public.agent_skills WHERE skill_id=$1")
        .bind(skill)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.agent_skill_categories WHERE category_id=$1")
        .bind(category)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.skills WHERE id=$1")
        .bind(skill)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.skill_categories WHERE id=$1")
        .bind(category)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.service_action_authorizations WHERE connection_id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.connection_params WHERE connection_id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.connections WHERE id=$1")
        .bind(account)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id=ANY($2)")
        .bind(role)
        .bind(inserted)
        .execute(pool)
        .await?;
    Ok(())
}
