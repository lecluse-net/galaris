use super::*;
pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    manager: i32,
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
    for code in ["goal", "chat"] {
        sqlx::query("INSERT INTO public.services(code,label,description,connection_schema) VALUES($1,$1,'','{}') ON CONFLICT(code) DO NOTHING").bind(code).execute(pool).await?;
    }
    let connection:i32=sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='goal' RETURNING id").bind(agent).fetch_one(pool).await?;
    let chat:i32=sqlx::query_scalar("INSERT INTO public.connections(agent_id,service_id,active) SELECT $1,id,true FROM public.services WHERE code='chat' RETURNING id").bind(agent).fetch_one(pool).await?;
    let mut tx = pool.begin().await?;
    let endpoint = crate::app::messenger::native_room::lock_connection(&mut tx, agent)
        .await?
        .expect("Chat channel");
    endpoint
        .create(&mut tx, manager, None, None, true)
        .await?
        .expect("Chat room");
    tx.commit().await?;
    let inserted=sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='GOAL_EDIT' ON CONFLICT DO NOTHING").bind(role).execute(pool).await?.rows_affected();
    let create = json!({"agent_id":agent,"service_code":"chat","referrer_user_id":format!("user:{manager}"),"referrer_display_name":"Synthetic owner","title":"Check catalogue","description":"<p>Verify entries.</p>","active":false});
    let denied = response(
        call("goal_create", create.clone(), json!({})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(denied["result"]["isError"], true);
    assert!(denied["result"]["_meta"]["galaris.authorization/v1"].is_null());
    sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'services.management_scope','personal')").bind(connection).execute(pool).await?;
    let mut goal = Value::Null;
    for (index, name) in [
        "goal_create",
        "goal_resume",
        "goal_pause",
        "goal_run_now",
        "goal_complete",
        "goal_resume",
        "goal_pause",
        "goal_update",
        "goal_update_suivi",
        "goal_delete",
    ]
    .into_iter()
    .enumerate()
    {
        let args = if index == 0 {
            create.clone()
        } else if name == "goal_delete" {
            json!({"goal_id":goal})
        } else if name == "goal_update" {
            json!({"goal_id":goal,"expected_revision":index,"title":"Updated catalogue","description":"<p>New assignment</p>","referrer_max_reminders":2,"cycle_delay_seconds":50})
        } else if name == "goal_update_suivi" {
            json!({"goal_id":goal,"expected_revision":index,"tracking_content":"<p>Catalogue checked.</p>"})
        } else {
            json!({"goal_id":goal,"expected_revision":index})
        };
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
        if name == "goal_delete" {
            assert_eq!(body, &json!({"goal_id":goal,"deleted":true}));
            assert_eq!(
                response(call(name, args, meta.clone()), StatusCode::OK).await["result"],
                done["result"]
            );
            let tombstone:bool=sqlx::query_scalar("SELECT deleted_at IS NOT NULL AND deleted_by=$2 AND revision=10 FROM public.goals WHERE id=$1").bind(serde_json::from_value::<Uuid>(goal.clone()).unwrap()).bind(manager).fetch_one(pool).await?;
            assert!(tombstone);
            continue;
        }
        if index == 0 {
            goal = body["id"].clone()
        }
        assert_eq!(body["id"], goal);
        assert_eq!(body["agent_id"], agent);
        assert_eq!(body["referrer"]["service_code"], "chat");
        assert!(body["referrer"].get("connection_id").is_none());
        assert_eq!(body["revision"], index + 1);
        assert_eq!(
            body["status"],
            if name == "goal_complete" {
                "COMPLETED"
            } else if index >= 6 || index % 2 == 0 {
                "PAUSED"
            } else {
                "ACTIVE"
            }
        );
        assert_eq!(
            response(call(name, args, meta.clone()), StatusCode::OK).await["result"],
            done["result"]
        );
        let planned:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.goal_manual_runs WHERE goal_id=$1 AND operator_user_id=$2)").bind(serde_json::from_value::<Uuid>(goal.clone()).unwrap()).bind(manager).fetch_one(pool).await?;
        assert_eq!(planned, index == 3);
        if index >= 7 {
            assert_eq!(body["title"], "Updated catalogue");
            assert_eq!(body["cycle_delay_seconds"], 50);
            assert_eq!(body["referrer_max_reminders"], 2);
            let (title, revision, content): (String, i32, String) =
                sqlx::query_as("SELECT title,revision,content FROM public.documents WHERE id=$1")
                    .bind(
                        serde_json::from_value::<Uuid>(body["tracking_document_id"].clone())
                            .unwrap(),
                    )
                    .fetch_one(pool)
                    .await?;
            assert_eq!(title, "Updated catalogue — Suivi");
            if index == 8 {
                assert_eq!(revision, 2);
                assert_eq!(content, "<p>Catalogue checked.</p>");
                assert_eq!(body["tracking_content"], content);
            }
        }
    }
    sqlx::query("DELETE FROM public.service_action_authorizations WHERE connection_id=$1")
        .bind(connection)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.connection_params WHERE connection_id=$1")
        .bind(connection)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.connections WHERE id=$1")
        .bind(connection)
        .execute(pool)
        .await?;
    let tracking: Option<Uuid> = sqlx::query_scalar(
        "DELETE FROM goals WHERE id=$1 AND agent_id=$2 RETURNING tracking_document_id",
    )
    .bind(serde_json::from_value::<Uuid>(goal).unwrap())
    .bind(agent)
    .fetch_one(pool)
    .await?;
    if let Some(doc) = tracking {
        sqlx::query("DELETE FROM documents WHERE id=$1")
            .bind(doc)
            .execute(pool)
            .await?;
    }
    sqlx::query("DELETE FROM public.connections WHERE id=$1")
        .bind(chat)
        .execute(pool)
        .await?;
    if inserted == 1 {
        sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id IN (SELECT id FROM public.privileges WHERE code='GOAL_EDIT')").bind(role).execute(pool).await?;
    }
    Ok(())
}
