use super::*;
use crate::app::{
    calendar::execution_port::checkpoint::effects::EffectCall,
    calendar::mcp_port::native::{self, Context, Outcome},
};
use sqlx::Acquire;
use uuid::Uuid;

pub(crate) async fn check(
    tx: &mut Tx<'_>,
    ctx: &Context,
    agent: i32,
    key: &Encryption,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut probe = tx.begin().await?;
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema,can_disable)
        VALUES ('calendar','Calendar','','{}',false) ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *probe)
    .await?;
    let account: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active)
        SELECT $1,id,true FROM public.services WHERE code='calendar' RETURNING id",
    )
    .bind(agent)
    .fetch_one(&mut *probe)
    .await?;
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema,can_disable)
        VALUES ('memory','Memory','','{}',false) ON CONFLICT(code) DO NOTHING",
    )
    .execute(&mut *probe)
    .await?;
    sqlx::query(
        "INSERT INTO public.connections(agent_id,service_id,active)
        SELECT $1,id,true FROM public.services WHERE code='memory'",
    )
    .bind(agent)
    .execute(&mut *probe)
    .await?;
    Box::pin(provider(&mut probe, ctx, agent, key)).await?;
    let memory = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash,temporal)
        VALUES ($1,$2,'test-date','Private reminder','hash','{\"year\":2030}')",
    )
    .bind(memory)
    .bind(agent)
    .execute(&mut *probe)
    .await?;
    let defs = native::catalogue(&mut probe, ctx).await?;
    let work = matches!(ctx, Context::Work { .. });
    for name in [
        "calendar_is_available",
        "calendar_find_free_slots",
        "calendar_event_get",
        "calendar_actions",
        "calendar_create_event",
    ] {
        assert_eq!(defs.iter().any(|d| d.name == name), work);
    }
    let tool = |name: &str| defs.iter().find(|d| d.name == name).expect(name);
    let request = |name: &str, args: Value| EffectCall {
        operation_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        tool_call_id: "agenda".into(),
        tool_name: name.into(),
        arguments: args.as_object().unwrap().clone(),
        policy: tool(name).policy,
    };
    let list = tool("calendar_list");
    let Outcome::Completed(feeds) = native::invoke_with_approval(
        &mut probe,
        ctx,
        &list.binding,
        &request("calendar_list", json!({})),
        key,
    )
    .await?
    else {
        panic!()
    };
    let feed = feeds[0]["id"].as_i64().unwrap() as i32;
    assert!(feeds[0].get("connection_id").is_none());
    assert_eq!(feeds[0]["agent_id"], agent);
    assert_eq!(feeds[0]["personal"], true);
    let event = Uuid::new_v4();
    sqlx::query("INSERT INTO public.calendar_events(id,calendar_id,uid,content_encrypted,content_hash,start_at,end_at)
        VALUES($1,$2,'test-meeting',$3,'hash','2030-01-07T09:00:00Z','2030-01-07T10:00:00Z')")
        .bind(event).bind(feed).bind(key.encrypt("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:test-meeting\r\nDTSTART:20300107T090000Z\r\nDTEND:20300107T100000Z\r\nSUMMARY:Synthetic meeting\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n")).execute(&mut *probe).await?;
    sqlx::query("INSERT INTO public.calendar_occurrences(id,event_id,calendar_id,recurrence_key,event_revision,
        start_at,end_at,transparent,cancelled,payload_encrypted)
        SELECT gen_random_uuid(),id,calendar_id,'test',revision,start_at,end_at,false,false,$2
        FROM public.calendar_events WHERE id=$1")
        .bind(event).bind(key.encrypt(&json!({"summary":"Synthetic meeting"}).to_string())).execute(&mut *probe).await?;
    let window =
        json!({"start":"2030-01-07T09:00:00Z","end":"2030-01-07T11:00:00Z","calendar_ids":[feed]});
    let target = &tool("calendar_events").binding;
    let mut args = window.clone();
    args["include_memory"] = json!(false);
    let action = request("calendar_events", args);
    let Outcome::Completed(events) =
        native::invoke_with_approval(&mut probe, ctx, target, &action, key).await?
    else {
        panic!()
    };
    assert_eq!(events["complete"], true);
    assert_eq!(events["items"][0]["summary"], "Synthetic meeting");
    assert_eq!(events["total"], 1);
    native::verify_receipt_with_key(&mut probe, ctx, target, &action, &events, Some(key)).await?;
    let agenda = request("calendar_events", window.clone());
    let Outcome::Completed(combined) =
        native::invoke_with_approval(&mut probe, ctx, target, &agenda, key).await?
    else {
        panic!()
    };
    assert_eq!(combined["total"], 2);
    assert_eq!(
        combined["items"][0]["source_uri"],
        format!("memory://{memory}")
    );
    assert_eq!(combined["items"][0]["transparent"], true);
    native::verify_receipt_with_key(&mut probe, ctx, target, &agenda, &combined, Some(key)).await?;
    // The model saw the earlier observation. An unrelated refresh must not
    // invalidate it or require opening the occurrence payload a second time.
    {
        let mut changed = probe.begin().await?;
        sqlx::query("UPDATE calendar_feeds SET label='Renamed' WHERE id=$1")
            .bind(feed).execute(&mut *changed).await?;
        sqlx::query("UPDATE calendar_occurrences SET payload_encrypted=$2 WHERE event_id=$1")
            .bind(event).bind(key.encrypt("unreadable synthetic payload"))
            .execute(&mut *changed).await?;
        native::verify_receipt_with_key(
            &mut changed, ctx, &list.binding, &request("calendar_list", json!({})), &feeds, Some(key),
        ).await?;
        native::verify_receipt_with_key(&mut changed, ctx, target, &agenda, &combined, Some(key)).await?;
        sqlx::query("UPDATE calendar_feeds SET active=false WHERE id=$1")
            .bind(feed).execute(&mut *changed).await?;
        assert!(matches!(
            native::verify_receipt_with_key(&mut changed, ctx, target, &agenda, &combined, Some(key)).await,
            Err(InferenceError::Forbidden)
        ));
        changed.rollback().await?;
    }
    {
        let mut current = probe.begin().await?;
        // Both long-running periods match at the exact time of the request.
        // Keep that time when verifying receipts, including after pagination.
        let year = chrono::Datelike::year(&Utc::now());
        sqlx::query("UPDATE public.memory_items SET temporal=$2 WHERE id=$1")
            .bind(memory)
            .bind(json!({"year":year}))
            .execute(&mut *current)
            .await?;
        let alternate = Uuid::new_v4();
        sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash,temporal)
            VALUES ($1,$2,'test-other','Contradictory reminder','other',$3)")
            .bind(alternate).bind(agent).bind(json!({"year":year})).execute(&mut *current).await?;
        let name = "memory_upcoming";
        let grant = &tool(name).binding;
        let mut ids = vec![];
        for offset in 0..2 {
            let query = request(name, json!({"limit":1,"offset":offset}));
            let Outcome::Completed(value) =
                native::invoke_with_approval(&mut current, ctx, grant, &query, key).await?
            else {
                panic!()
            };
            let page: Value = serde_json::from_str(value.as_str().unwrap())?;
            assert_eq!(page["has_more"], offset == 0);
            assert_eq!(page["items"][0]["temporal_match_at"], page["calculated_at"]);
            ids.push(
                page["items"][0]["item"]["id"]
                    .as_str()
                    .unwrap()
                    .parse::<Uuid>()?,
            );
            native::verify_receipt_with_key(&mut current, ctx, grant, &query, &value, Some(key))
                .await?;
            if offset == 1 {
                sqlx::query("UPDATE public.memory_items SET deleted_at=now() WHERE id=$1")
                    .bind(ids[1])
                    .execute(&mut *current)
                    .await?;
                assert!(matches!(
                    native::verify_receipt_with_key(
                        &mut current,
                        ctx,
                        grant,
                        &query,
                        &value,
                        Some(key)
                    )
                    .await,
                    Err(InferenceError::Forbidden)
                ));
            }
        }
        assert_eq!(ids, [memory.min(alternate), memory.max(alternate)]);
        current.rollback().await?;
    }
    for selection in [
        json!({"service_code":"other"}),
        json!({"service_code":"calendar","account_email":"other@example.invalid"}),
    ] {
        assert!(matches!(
            native::invoke_with_approval(
                &mut probe,
                ctx,
                target,
                &request("calendar_events", selection),
                key
            )
            .await?,
            Outcome::Rejected(_)
        ));
    }
    if work {
        sqlx::query("INSERT INTO public.calendar_actions(id,event_id,instructions_encrypted) VALUES(gen_random_uuid(),$1,$2)")
            .bind(event).bind(key.encrypt("Synthetic reminder")).execute(&mut *probe).await?;
        for name in ["calendar_event_get", "calendar_actions"] {
            let call = request(name, json!({"calendar_id":feed,"uid":"test-meeting"}));
            let binding = &tool(name).binding;
            let Outcome::Completed(value) =
                native::invoke_with_approval(&mut probe, ctx, binding, &call, key).await?
            else {
                panic!()
            };
            if name == "calendar_event_get" {
                assert_eq!(value["summary"], "Synthetic meeting");
                assert!(value.get("process_definition_id").is_none());
            } else {
                assert_eq!(value[0]["instructions"], "Synthetic reminder");
            }
            let mut changed = probe.begin().await?;
            sqlx::query("UPDATE calendar_events SET content_encrypted='unreadable synthetic payload' WHERE id=$1")
                .bind(event).execute(&mut *changed).await?;
            sqlx::query("UPDATE calendar_actions SET instructions_encrypted='unreadable synthetic payload' WHERE event_id=$1")
                .bind(event).execute(&mut *changed).await?;
            native::verify_receipt_with_key(&mut changed, ctx, binding, &call, &value, Some(key))
                .await?;
            if name == "calendar_actions" {
                sqlx::query("UPDATE calendar_actions SET deleted_at=now() WHERE event_id=$1")
                    .bind(event).execute(&mut *changed).await?;
            } else {
                sqlx::query("UPDATE calendar_feeds SET deleted_at=now() WHERE id=$1")
                    .bind(feed).execute(&mut *changed).await?;
            }
            assert!(matches!(
                native::verify_receipt_with_key(&mut changed, ctx, binding, &call, &value, Some(key)).await,
                Err(InferenceError::Forbidden)
            ));
            changed.rollback().await?;
        }
        let name = "calendar_is_available";
        for (ids, expected) in [(json!([feed]), json!(false)), (json!([-1]), Value::Null)] {
            let mut query = window.clone();
            query["calendar_ids"] = ids;
            let call = request(name, query);
            let Outcome::Completed(status) = native::invoke_with_approval(
                &mut probe,
                ctx,
                &tool(name).binding,
                &call,
                key,
            )
            .await?
            else {
                panic!()
            };
            assert_eq!(status["available"], expected);
            assert_eq!(status["complete"], !expected.is_null());
            native::verify_receipt_with_key(
                &mut probe, ctx, &tool(name).binding, &call, &status, Some(key),
            ).await?;
        }
        let name = "calendar_find_free_slots";
        let mut extended = window.clone();
        extended["end"] = json!("2030-05-01T09:00:00Z");
        extended["duration_minutes"] = json!(2);
        extended["step_minutes"] = json!(2000);
        extended["limit"] = json!(51);
        extended["timezone_name"] = json!("UTC");
        let long = request(name, extended);
        let Outcome::Completed(extra) =
            native::invoke_with_approval(&mut probe, ctx, &tool(name).binding, &long, key).await?
        else {
            panic!("slot query did not complete")
        };
        assert_eq!(extra.as_array().unwrap().len(), 51);
        native::verify_receipt_with_key(
            &mut probe,
            ctx,
            &tool(name).binding,
            &long,
            &extra,
            Some(key),
        )
        .await?;

        let mut query = window;
        query["duration_minutes"] = json!(60);
        query["timezone_name"] = json!("UTC");
        let call = request(name, query);
        let Outcome::Completed(slots) = native::invoke_with_approval(
            &mut probe,
            ctx,
            &tool(name).binding,
            &call,
            key,
        )
        .await?
        else {
            panic!()
        };
        assert_eq!(slots.as_array().unwrap().len(), 1);
        assert_eq!(slots[0]["start"], "2030-01-07T10:00:00+00:00");
        {
            let mut changed = probe.begin().await?;
            sqlx::query("UPDATE calendar_occurrences SET payload_encrypted='unreadable synthetic payload' WHERE event_id=$1")
                .bind(event).execute(&mut *changed).await?;
            native::verify_receipt_with_key(
                &mut changed, ctx, &tool(name).binding, &call, &slots, Some(key),
            ).await?;
            sqlx::query("UPDATE calendar_feeds SET active=false WHERE id=$1")
                .bind(feed).execute(&mut *changed).await?;
            assert!(matches!(
                native::verify_receipt_with_key(&mut changed, ctx, &tool(name).binding, &call, &slots, Some(key)).await,
                Err(InferenceError::Forbidden)
            ));
            changed.rollback().await?;
        }
        let mut probe = probe.begin().await?;
        let name = "calendar_create_event";
        let binding = &tool(name).binding;
        let year = chrono::Datelike::year(&Utc::now()) + 1;
        let create = request(
            name,
            json!({"calendar_id":feed,"summary":"Review","uid":"test-review","reminder_minutes_before":2880,
            "start":format!("{year}-01-07T10:00:00Z"),"end":format!("{year}-01-07T11:00:00Z"),"timezone_name":"UTC"}),
        );
        let Outcome::Completed(value) =
            native::invoke_with_approval(&mut probe, ctx, binding, &create, key).await?
        else {
            panic!()
        };
        assert_eq!(value["uid"], "test-review");
        assert_eq!(value["revision"], 1);
        assert_eq!(value["next_reminder_at"], format!("{year}-01-05T10:00:00Z"));
        {
            let mut disabled = probe.begin().await?;
            sqlx::query("UPDATE public.calendar_feeds SET actions_enabled=false WHERE id=$1")
                .bind(feed).execute(&mut *disabled).await?;
            let mut fields = create.arguments.clone();
            fields.insert("uid".into(), json!("no-agent-reminder"));
            let call = request(name, Value::Object(fields));
            let Outcome::Completed(saved) =
                native::invoke_with_approval(&mut disabled, ctx, binding, &call, key).await?
            else {
                panic!("An ordinary event can still be saved")
            };
            assert_eq!(saved["state"], "created");
            assert_eq!(saved.get("next_reminder_at"), Some(&Value::Null));
        }
        assert!(value.get("process_definition_id").is_none());
        native::verify_receipt_with_key(&mut probe, ctx, binding, &create, &value, Some(key))
            .await?;
        assert!(matches!(
            native::invoke_with_approval(&mut probe, ctx, binding, &create, key).await,
            Err(InferenceError::Forbidden)
        ));
        let count:i64=sqlx::query_scalar("SELECT count(*) FROM public.calendar_events WHERE calendar_id=$1 AND uid='test-review'")
           .bind(feed).fetch_one(&mut *probe).await?;
        assert_eq!(count, 1);
        Box::pin(enabled_mutations(&mut probe, ctx, key, account, feed, year)).await?;
        {
            let mut scheduled = probe.begin().await?;
            sqlx::query(
                "INSERT INTO public.services(code,label,description,connection_schema,can_disable)
                VALUES ('process','Processes','','{}',false), ('galaris','Galaris','','{}',false)
                ON CONFLICT(code) DO NOTHING",
            )
            .execute(&mut *scheduled)
            .await?;
            let account: i32 = sqlx::query_scalar(
                "INSERT INTO public.connections(agent_id,service_id,active)
                SELECT $1,id,true FROM public.services WHERE code='process' RETURNING id",
            )
            .bind(agent)
            .fetch_one(&mut *scheduled)
            .await?;
            let code = format!("calendar-process-{}", Uuid::new_v4().simple());
            let definition:i32 = sqlx::query_scalar("WITH share AS (INSERT INTO public.share_configs(id,resource_kind)
                VALUES (gen_random_uuid(),'process') RETURNING id)
                INSERT INTO public.process_definitions(service_id,engine_process_id,label,code,bpmn_xml,agent_id,share_id,share_kind)
                SELECT s.id,$1,'Agenda review',$1,'<definitions/>',$2,share.id,'process'
                FROM public.services s CROSS JOIN share WHERE s.code='galaris' RETURNING process_definitions.id")
                .bind(&code).bind(agent).fetch_one(&mut *scheduled).await?;
            let args = json!({"calendar_id":feed,"summary":"Review","uid":"test-process","process_code":code,
                "start":"2030-01-08T10:00:00Z","end":"2030-01-08T11:00:00Z","timezone_name":"UTC"});
            // Calendar authorization never substitutes for automatic Process admission.
            assert!(matches!(
                native::invoke_with_approval(
                    &mut scheduled,
                    ctx,
                    binding,
                    &request(name, args.clone()),
                    key
                )
                .await,
                Err(InferenceError::Forbidden)
            ));
            sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
                VALUES($1,'process_start',true,'enabled')").bind(account).execute(&mut *scheduled).await?;
            let operation = request(name, args);
            let Outcome::Completed(value) =
                native::invoke_with_approval(&mut scheduled, ctx, binding, &operation, key).await?
            else {
                panic!()
            };
            assert_eq!(value["process_code"], code);
            assert_eq!(value["process_label"], "Agenda review");
            assert!(value.get("process_definition_id").is_none());
            let row:(i32,bool)=sqlx::query_as("SELECT process_definition_id,process_scheduled_by_agent FROM public.calendar_events
                WHERE calendar_id=$1 AND uid='test-process'").bind(feed).fetch_one(&mut *scheduled).await?;
            assert_eq!(row, (definition, true));
            native::verify_receipt_with_key(
                &mut scheduled,
                ctx,
                binding,
                &operation,
                &value,
                Some(key),
            )
            .await?;
            sqlx::query("DELETE FROM public.connection_function_state WHERE connection_id=$1 AND function_name='process_start'")
                .bind(account).execute(&mut *scheduled).await?;
            assert!(matches!(
                native::verify_receipt_with_key(
                    &mut scheduled,
                    ctx,
                    binding,
                    &operation,
                    &value,
                    Some(key)
                )
                .await,
                Err(InferenceError::Forbidden)
            ));
            scheduled.rollback().await?;
        }
        sqlx::query("UPDATE public.calendar_feeds SET writable=false WHERE id=$1")
            .bind(feed)
            .execute(&mut *probe)
            .await?;
        assert!(matches!(
            native::verify_receipt_with_key(&mut probe, ctx, binding, &create, &value, Some(key))
                .await,
            Err(InferenceError::Forbidden)
        ));
        probe.rollback().await?;
    }
    sqlx::query("UPDATE public.memory_items SET deleted_at=now() WHERE id=$1")
        .bind(memory)
        .execute(&mut *probe)
        .await?;
    assert!(matches!(
        native::verify_receipt_with_key(&mut probe, ctx, target, &agenda, &combined, Some(key))
            .await,
        Err(InferenceError::Forbidden)
    ));
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(account)
        .execute(&mut *probe)
        .await?;
    assert!(matches!(
        native::verify_receipt_with_key(&mut probe, ctx, target, &action, &events, Some(key)).await,
        Err(InferenceError::Forbidden)
    ));
    probe.rollback().await?;
    Ok(())
}

async fn provider(
    tx: &mut Tx<'_>,
    ctx: &Context,
    agent: i32,
    key: &Encryption,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut probe = tx.begin().await?;
    let provider:i32=sqlx::query_scalar("INSERT INTO public.services(code,label,description,connection_schema,mail_config,calendar_config,conversation_tools)
        VALUES ('test_agenda','Remote agenda','',$1,$2,$3,$4) RETURNING id")
        .bind(json!({"params":{"mail_alias":{"type":"string"},"password":{"type":"password"},"url":{"type":"password"}}}))
        .bind(json!({"settings":{"imap_host":"synthetic.invalid","smtp_host":"synthetic.invalid"},"param_map":{
            "email_address":"mail_alias","imap_username":"mail_alias","imap_password":"password",
            "smtp_username":"mail_alias","smtp_password":"password"}}))
        .bind(json!({"settings":{"source_kind":"caldav"},"param_map":{"url":"url","username":"mail_alias","password":"password"}}))
        .bind(json!({"native":["calendar_list","calendar_events"]}))
        .fetch_one(&mut *probe).await?;
    let mut ids = vec![];
    for addr in ["first@example.invalid", "second@example.invalid"] {
        let connection: i32 = sqlx::query_scalar(
            "INSERT INTO public.connections(agent_id,service_id,active,singleton_key)
            VALUES($1,$2,true,NULL) RETURNING id",
        )
        .bind(agent)
        .bind(provider)
        .fetch_one(&mut *probe)
        .await?;
        sqlx::query("INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,'mail_alias',$2)")
            .bind(connection).bind(addr).execute(&mut *probe).await?;
        let feed:i32=sqlx::query_scalar("INSERT INTO public.calendar_feeds(connection_id,label,source_kind) VALUES($1,$2,'caldav') RETURNING id")
            .bind(connection).bind(addr).fetch_one(&mut *probe).await?;
        ids.push((connection, feed));
    }
    let definitions = native::catalogue(&mut probe, ctx).await?;
    let tool = |name: &str| definitions.iter().find(|d| d.name == name).expect(name);
    let request = |name: &str, args: Value| EffectCall {
        operation_id: Uuid::new_v4(),
        turn_id: Uuid::new_v4(),
        tool_call_id: "calendar".into(),
        tool_name: name.into(),
        arguments: args.as_object().unwrap().clone(),
        policy: tool(name).policy,
    };
    let list = &tool("calendar_list").binding;
    let ambiguous = request("calendar_list", json!({"service_code":"test_agenda"}));
    assert!(matches!(
        native::invoke_with_approval(&mut probe, ctx, list, &ambiguous, key).await?,
        Outcome::Rejected(_)
    ));
    let selected = json!({"service_code":"test_agenda","account_email":"second@example.invalid"});
    let action = request("calendar_list", selected.clone());
    let Outcome::Completed(value) =
        native::invoke_with_approval(&mut probe, ctx, list, &action, key).await?
    else {
        panic!("unavailable provider")
    };
    assert_eq!(value[0]["id"], ids[1].1);
    assert!(!value.to_string().contains("first@example.invalid"));
    let name = "services_list";
    let Outcome::Completed(rendered) = native::invoke_with_approval(
        &mut probe,
        ctx,
        &tool(name).binding,
        &request(name, json!({})),
        key,
    )
    .await?
    else {
        panic!()
    };
    for address in ["first@example.invalid", "second@example.invalid"] {
        assert!(rendered.as_str().unwrap().contains(address));
    }
    if matches!(ctx, Context::Work { .. }) {
        let mut args = selected;
        args["start"] = json!("2030-01-07T09:00:00Z");
        args["end"] = json!("2030-01-07T10:00:00Z");
        let name = "calendar_is_available";
        let Outcome::Completed(status) = native::invoke_with_approval(
            &mut probe,
            ctx,
            &tool(name).binding,
            &request(name, args),
            key,
        )
        .await?
        else {
            panic!()
        };
        assert_eq!(status["complete"], false);
        assert!(status["available"].is_null());
    }
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(ids[1].0)
        .execute(&mut *probe)
        .await?;
    assert!(matches!(
        native::verify_receipt_with_key(&mut probe, ctx, list, &action, &value, Some(key)).await,
        Err(InferenceError::Forbidden)
    ));
    probe.rollback().await?;
    Ok(())
}

pub(crate) async fn change_arguments(
    tx: &mut Tx<'_>,
    agent: i32,
    role: i32,
    name: &str,
) -> Result<serde_json::Map<String, Value>, sqlx::Error> {
    let id = if name == "calendar_create_event" {
        sqlx::query(
            "INSERT INTO public.services(code,label,description,connection_schema,can_disable)
            VALUES ('calendar','Calendar','','{}',false) ON CONFLICT(code) DO NOTHING",
        )
        .execute(&mut **tx)
        .await?;
        let account: i32 = sqlx::query_scalar(
            "INSERT INTO public.connections(agent_id,service_id,active)
            SELECT $1,id,true FROM public.services WHERE code='calendar' RETURNING id",
        )
        .bind(agent)
        .fetch_one(&mut **tx)
        .await?;
        sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
            VALUES($1,'calendar_create_event',true,'ask')").bind(account).execute(&mut **tx).await?;
        sqlx::query("INSERT INTO public.role_privileges(role_id,privilege_id) SELECT $1,id FROM public.privileges WHERE code='CALENDAR_EDIT' ON CONFLICT DO NOTHING")
            .bind(role).execute(&mut **tx).await?;
        sqlx::query_scalar::<_,i32>("INSERT INTO public.calendar_feeds(connection_id,label,source_kind,writable,initialized)
            VALUES($1,'Agenda','internal',true,true) RETURNING id")
            .bind(account).fetch_one(&mut **tx).await?
    } else {
        sqlx::query_scalar("SELECT f.id FROM public.calendar_feeds f JOIN public.connections c ON c.id=f.connection_id
            JOIN public.calendar_events e ON e.calendar_id=f.id WHERE c.agent_id=$1 AND e.uid='approved-appointment'")
            .bind(agent).fetch_one(&mut **tx).await?
    };
    let args = if name == "calendar_create_event" {
        json!({"calendar_id":id,"uid":"approved-appointment","summary":"Approved appointment",
            "start":"2030-01-08T10:00:00Z","end":"2030-01-08T11:00:00Z","timezone_name":"UTC"})
    } else if name == "calendar_update_event" {
        json!({"calendar_id":id,"uid":"approved-appointment","summary":"Updated appointment","expected_revision":1})
    } else if name == "calendar_delete_event" {
        json!({"calendar_id":id,"uid":"approved-appointment","expected_revision":2})
    } else {
        json!({"calendar_id":id,"uid":"approved-appointment","instructions":"Synthetic reminder"})
    };
    Ok(args.as_object().unwrap().clone())
}

async fn enabled_mutations(
    tx: &mut Tx<'_>,
    ctx: &Context,
    key: &Encryption,
    account: i32,
    feed: i32,
    year: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut probe = tx.begin().await?;
    sqlx::query("INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
        SELECT $1,name,true,'enabled' FROM unnest(ARRAY['calendar_action_set','calendar_update_event','calendar_delete_event']) name")
        .bind(account).execute(&mut *probe).await?;
    let defs = native::catalogue(&mut probe, ctx).await?;
    for (name, fields) in [
        (
            "calendar_action_set",
            json!({"instructions":"Prepare an outline","offset_minutes":-1440}),
        ),
        (
            "calendar_update_event",
            json!({"summary":"Adjusted review","expected_revision":1}),
        ),
        ("calendar_delete_event", json!({"expected_revision":2})),
    ] {
        let def = defs.iter().find(|d| d.name == name).expect(name);
        let mut arguments = fields.as_object().unwrap().clone();
        arguments.insert("calendar_id".into(), json!(feed));
        arguments.insert("uid".into(), json!("test-review"));
        let call = EffectCall {
            operation_id: Uuid::new_v4(),
            turn_id: Uuid::new_v4(),
            tool_call_id: name.into(),
            tool_name: name.into(),
            arguments,
            policy: def.policy,
        };
        let Outcome::Completed(value) =
            native::invoke_with_approval(&mut probe, ctx, &def.binding, &call, key).await?
        else {
            panic!("Expected enabled {name}")
        };
        native::verify_receipt_with_key(&mut probe, ctx, &def.binding, &call, &value, Some(key))
            .await?;
        match name {
            "calendar_action_set" => assert_eq!(value["next_trigger_at"], format!("{year}-01-06T10:00:00Z")),
            "calendar_update_event" => assert_eq!(value["next_reminder_at"], format!("{year}-01-05T10:00:00Z")),
            "calendar_delete_event" => assert_eq!(value.get("next_reminder_at"), Some(&Value::Null)),
            _ => unreachable!(),
        }
        assert!(
            native::invoke_with_approval(&mut probe, ctx, &def.binding, &call, key)
                .await
                .is_err()
        );
    }
    let removed:bool=sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM public.calendar_events WHERE calendar_id=$1 AND uid='test-review'")
        .bind(feed).fetch_one(&mut *probe).await?;
    assert!(removed);
    probe.rollback().await?;
    Ok(())
}
