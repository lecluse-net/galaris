use super::*;
pub(super) async fn exercise(
    pool: &PgPool,
    client: &Client,
    url: &str,
    token: &str,
    agent: i32,
    peer: i32,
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
    let process_account: i32 = sqlx::query_scalar(
        "INSERT INTO connections(agent_id,service_id,active)
        SELECT $1,id,true FROM services WHERE code='process' RETURNING id",
    )
    .bind(agent)
    .fetch_one(pool)
    .await?;
    let code = format!("goal_{}", Uuid::new_v4().simple());
    let definition:i32=sqlx::query_scalar("WITH share AS (INSERT INTO share_configs(id,resource_kind)
        VALUES(gen_random_uuid(),'process') RETURNING id)
        INSERT INTO process_definitions(agent_id,service_id,engine_process_id,label,code,bpmn_xml,share_id,share_kind)
        SELECT $1,s.id,$2,'Inventory',$2,'<definitions/>',share.id,'process' FROM services s CROSS JOIN share
        WHERE s.code='galaris' RETURNING id")
        .bind(agent).bind(&code).fetch_one(pool).await?;
    let mut create = create;
    create["process_code"] = json!(code);
    let denied = response(
        call("goal_create", create.clone(), json!({})),
        StatusCode::OK,
    )
    .await;
    assert_eq!(denied["result"]["isError"], true);
    assert!(denied["result"]["_meta"]["galaris.authorization/v1"].is_null());
    sqlx::query(
        "INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
        VALUES($1,'process_start',true,'enabled')",
    )
    .bind(process_account)
    .execute(pool)
    .await?;
    let peer_chat: i32 = sqlx::query_scalar(
        "INSERT INTO connections(agent_id,service_id,active)
        SELECT $1,id,true FROM services WHERE code='chat' RETURNING id",
    )
    .bind(peer)
    .fetch_one(pool)
    .await?;
    let reviewer: i32 = sqlx::query_scalar(
        "INSERT INTO users(email,hashed_password,is_active)
        VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("review-{}@example.invalid", Uuid::new_v4()))
    .fetch_one(pool)
    .await?;
    let service_code = format!("relay_{}", Uuid::new_v4().simple());
    let relay: i32 = sqlx::query_scalar(
        "WITH service AS (
            INSERT INTO services(code,label,description,connection_schema,messenger_config)
            VALUES($1,$1,'','{}','{\"service\":\"matrix\"}') RETURNING id
         ) INSERT INTO connections(agent_id,service_id,active) SELECT $2,id,true FROM service RETURNING id",
    )
    .bind(&service_code)
    .bind(agent)
    .fetch_one(pool)
    .await?;
    let mut goal = Value::Null;
    for (index, name) in [
        "goal_create",
        "goal_update",
        "goal_update",
        "goal_resume",
        "goal_pause",
        "goal_run_now",
        "goal_complete",
        "goal_resume",
        "goal_pause",
        "goal_update",
        "goal_update_suivi",
        "goal_update",
        "goal_delete",
    ]
    .into_iter()
    .enumerate()
    {
        let args = if index == 0 {
            create.clone()
        } else if name == "goal_delete" {
            json!({"goal_id":goal})
        } else if index == 1 {
            let transfer = json!({"goal_id":goal,"expected_revision":index,"agent_id":peer,
                "service_code":"chat","referrer_user_id":format!("user:{reviewer}"),
                "referrer_display_name":"Inventory reviewer","clear_process":true});
            let denied = response(call(name, transfer.clone(), json!({})), StatusCode::OK).await;
            assert_eq!(denied["result"]["isError"], true);
            assert!(denied["result"]["_meta"]["galaris.authorization/v1"].is_null());
            sqlx::query(
                "UPDATE connection_params SET param_value='all'
                WHERE connection_id=$1 AND param_name='services.management_scope'",
            )
            .bind(connection)
            .execute(pool)
            .await?;
            transfer
        } else if index == 2 {
            json!({"goal_id":goal,"expected_revision":index,"agent_id":agent,
                "service_code":"chat","referrer_user_id":format!("user:{manager}"),
                "referrer_display_name":"Synthetic owner","process_code":code})
        } else if index == 11 {
            json!({"goal_id":goal,"expected_revision":index,"process_code":code})
        } else if name == "goal_update" {
            // Older cycles may predate the calendar and have no title snapshot.
            sqlx::query(
                "INSERT INTO goal_cycles(id,goal_id,sequence,status,verdict,work_finished_at)
                         VALUES(gen_random_uuid(),$1,1,'DECIDED','CONTINUE',statement_timestamp())",
            )
            .bind(serde_json::from_value::<Uuid>(goal.clone()).unwrap())
            .execute(pool)
            .await?;
            json!({"goal_id":goal,"expected_revision":index,"title":"Updated catalogue","description":"<p>New <strong>assignment</strong></p>","referrer_max_reminders":2,"cycle_delay_seconds":50,"clear_process":true})
        } else if name == "goal_update_suivi" {
            // Existing goals can reference a custom Messenger service.
            sqlx::query(
                "UPDATE goals SET referrer_connection_id=$2,referrer_platform='matrix',
                    referrer_user_id='@reviewer:example.invalid' WHERE id=$1",
            )
            .bind(serde_json::from_value::<Uuid>(goal.clone()).unwrap())
            .bind(relay)
            .execute(pool)
            .await?;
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
            let tombstone:bool=sqlx::query_scalar("SELECT deleted_at IS NOT NULL AND deleted_by=$2 AND revision=13 FROM public.goals WHERE id=$1").bind(serde_json::from_value::<Uuid>(goal.clone()).unwrap()).bind(manager).fetch_one(pool).await?;
            assert!(tombstone);
            continue;
        }
        if index == 0 {
            goal = body["id"].clone();
            // The memory worker attaches its projection after commit. This
            // neither revises the goal nor changes the agent's authority.
            let id = serde_json::from_value::<Uuid>(goal.clone()).unwrap();
            let item = Uuid::new_v4();
            sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash)
                VALUES ($1,$2,$3,'Projected goal','synthetic')")
                .bind(item).bind(agent).bind(format!("goal:{id}")).execute(pool).await?;
            crate::app::goal::memory_source::attach(&mut *pool.acquire().await?, id, Some(item)).await?;
            let replay = response(call(name, args.clone(), meta.clone()), StatusCode::OK).await;
            assert_eq!(replay["result"], done["result"]);
            crate::app::goal::memory_source::attach(&mut *pool.acquire().await?, id, None).await?;
            sqlx::query("DELETE FROM public.memory_items WHERE id=$1")
                .bind(item).execute(pool).await?;
        }
        assert_eq!(body["id"], goal);
        let owner = if index == 1 { peer } else { agent };
        let requester = if index == 1 { reviewer } else { manager };
        assert_eq!(body["agent_id"], owner);
        assert_eq!(body["requester_user_id"], requester);
        if index >= 10 {
            assert_eq!(body["referrer"]["user_id"], "@reviewer:example.invalid");
            assert_eq!(body["referrer"]["service_code"], service_code);
        } else {
            assert_eq!(body["referrer"]["user_id"], format!("user:{requester}"));
            assert_eq!(body["referrer"]["service_code"], "chat");
        }
        if matches!(index, 1 | 2) {
            let document_owner: i32 =
                sqlx::query_scalar("SELECT owner_agent_id FROM documents WHERE id=$1")
                    .bind(
                        serde_json::from_value::<Uuid>(body["tracking_document_id"].clone())
                            .unwrap(),
                    )
                    .fetch_one(pool)
                    .await?;
            assert_eq!(document_owner, owner);
        }
        assert!(body["referrer"].get("connection_id").is_none());
        assert_eq!(body["revision"], index + 1);
        assert_eq!(
            body["process_definition_id"],
            if matches!(index, 1 | 9 | 10) {
                Value::Null
            } else {
                json!(definition)
            }
        );
        assert_eq!(
            body["status"],
            if name == "goal_complete" {
                "COMPLETED"
            } else if index == 1 || index >= 8 || index % 2 == 0 {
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
        assert_eq!(planned, index == 5);
        if index >= 9 {
            assert_eq!(body["title"], "Updated catalogue");
            let preserved: bool = sqlx::query_scalar(
                "SELECT o.title='Check catalogue' AND g.next_cycle_at=c.work_finished_at+interval '50 seconds'
                 FROM goals g JOIN goal_cycles c ON c.goal_id=g.id
                 JOIN goal_occurrences o ON o.cycle_id=c.id WHERE g.id=$1")
                .bind(serde_json::from_value::<Uuid>(goal.clone()).unwrap())
                .fetch_one(pool).await?;
            assert!(preserved);
            assert_eq!(
                body["description"],
                "<p>New <strong>assignment</strong></p>"
            );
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
            if index == 10 {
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
    let id = serde_json::from_value::<Uuid>(goal.clone()).unwrap();
    sqlx::query("DELETE FROM goal_occurrences WHERE goal_id=$1")
        .bind(id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM goal_cycles WHERE goal_id=$1")
        .bind(id)
        .execute(pool)
        .await?;
    let tracking: Option<Uuid> = sqlx::query_scalar(
        "DELETE FROM goals WHERE id=$1 AND agent_id=$2 RETURNING tracking_document_id",
    )
    .bind(serde_json::from_value::<Uuid>(goal).unwrap())
    .bind(agent)
    .fetch_one(pool)
    .await?;
    sqlx::query(
        "WITH removed AS (DELETE FROM process_definitions WHERE id=$1 RETURNING share_id)
        DELETE FROM share_configs WHERE id IN (SELECT share_id FROM removed)",
    )
    .bind(definition)
    .execute(pool)
    .await?;
    sqlx::query("DELETE FROM connection_function_state WHERE connection_id=$1")
        .bind(process_account)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM connections WHERE id=$1")
        .bind(process_account)
        .execute(pool)
        .await?;
    if let Some(doc) = tracking {
        sqlx::query("DELETE FROM documents WHERE id=$1")
            .bind(doc)
            .execute(pool)
            .await?;
    }
    sqlx::query("DELETE FROM public.connections WHERE id IN ($1,$2)")
        .bind(chat)
        .bind(relay)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM services WHERE code=$1")
        .bind(&service_code)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM connections WHERE id=$1")
        .bind(peer_chat)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM users WHERE id=$1")
        .bind(reviewer)
        .execute(pool)
        .await?;
    if inserted == 1 {
        sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1 AND privilege_id IN (SELECT id FROM public.privileges WHERE code='GOAL_EDIT')").bind(role).execute(pool).await?;
    }
    Ok(())
}
