use super::*;
use galaris_database::{Connection, Settings};

#[test]
fn legacy_schemas_keep_scope_out_of_arguments() {
    let names = Kind::ALL.map(Kind::name);
    assert_eq!(
        names,
        [
            "agent_get",
            "agent_list",
            "agent_team_list",
            "team_list",
            "team_members"
        ]
    );
    for kind in Kind::ALL {
        assert_eq!(Kind::from_name(kind.name()), Some(kind));
        let schema = kind.input_schema();
        assert_eq!(schema["additionalProperties"], false);
        let properties = schema["properties"].as_object().unwrap();
        for field in [
            "caller",
            "room_id",
            "connection_id",
            "service_id",
            "manager_user_id",
        ] {
            assert!(!properties.contains_key(field));
        }
    }
    assert_eq!(
        Kind::TeamMembers.input_schema()["properties"]["kind"]["anyOf"][0]["enum"],
        json!(["agent", "user"])
    );
    assert_eq!(
        Kind::AgentList.input_schema()["properties"]["limit"]["maximum"],
        500
    );
    assert_eq!(
        Kind::AgentTeamList.input_schema()["properties"]["skip"]["default"],
        0
    );
    assert_eq!(
        Kind::AgentGet.input_schema()["required"],
        json!(["agent_id"])
    );
}

async fn user(tx: &mut Tx<'_>) -> i32 {
    query_scalar("INSERT INTO public.users(email,hashed_password,is_active)
        VALUES ('synthetic-agent-tool-' || gen_random_uuid()::text || '@example.com','unused',true) RETURNING id")
        .fetch_one(&mut **tx).await.unwrap()
}

async fn agent(tx: &mut Tx<'_>, owner: i32, title: i32, name: &str) -> i32 {
    query_scalar("INSERT INTO public.agents(user_id,title_id,code,first_name,last_name)
        VALUES ($1,$2,'test-agent-tool-'||substr(gen_random_uuid()::text,1,16),$3,'Fixture') RETURNING id")
        .bind(owner).bind(title).bind(name).fetch_one(&mut **tx).await.unwrap()
}

async fn service(tx: &mut Tx<'_>, code: &str) -> i32 {
    query_scalar(
        r#"INSERT INTO public.services(code,label,description,can_disable,connection_schema,messenger_config,global_params)
         VALUES ($1,$1,'synthetic',true,'{"params":{}}',
            CASE WHEN $1='chat' THEN '{"service":"internal"}'::jsonb END,
            '{"services.management_scope":{"value":"all","forced":true}}')
         ON CONFLICT(code) DO UPDATE SET can_disable=true,mcp_config=NULL,rest_config=NULL,calendar_config=NULL,
            file_share_config=NULL,listener_config=NULL,mail_config=NULL,task_config=NULL,
            messenger_config=excluded.messenger_config,capabilities='[]',global_params=excluded.global_params
         RETURNING id"#,
    ).bind(code).fetch_one(&mut **tx).await.unwrap()
}

async fn account(tx: &mut Tx<'_>, agent: i32, service: i32, key: Option<i32>) -> i32 {
    query_scalar(
        "INSERT INTO public.connections(agent_id,service_id,active,singleton_key)
        VALUES ($1,$2,true,$3) RETURNING id",
    )
    .bind(agent)
    .bind(service)
    .bind(key)
    .fetch_one(&mut **tx)
    .await
    .unwrap()
}

async fn role(tx: &mut Tx<'_>, manager: i32, privilege: &str) -> (i32, i32) {
    let role: i32 = query_scalar(
        "INSERT INTO public.roles(code)
        VALUES ('synthetic-agent-tool-'||gen_random_uuid()::text) RETURNING id",
    )
    .fetch_one(&mut **tx)
    .await
    .unwrap();
    grant(tx, role, privilege).await;
    let assignment = query_scalar(
        "INSERT INTO public.assignments(user_id,role_id,is_default)
        VALUES ($1,$2,false) RETURNING id",
    )
    .bind(manager)
    .bind(role)
    .fetch_one(&mut **tx)
    .await
    .unwrap();
    (role, assignment)
}

async fn grant(tx: &mut Tx<'_>, role: i32, privilege: &str) {
    query("INSERT INTO public.privileges(code) VALUES ($1) ON CONFLICT(code) DO NOTHING")
        .bind(privilege)
        .execute(&mut **tx)
        .await
        .unwrap();
    query(
        "INSERT INTO public.role_privileges(role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code=$2",
    )
    .bind(role)
    .bind(privilege)
    .execute(&mut **tx)
    .await
    .unwrap();
}

async fn catalogue(tx: &mut Tx<'_>, scope: &Scope) -> Vec<Offer> {
    match offers(tx, scope).await.unwrap() {
        Projection::Offers(items) => items,
        other => panic!("expected an available directory account, got {other:?}"),
    }
}

fn binding(items: &[Offer], kind: Kind) -> &Binding {
    &items
        .iter()
        .find(|offer| offer.binding.kind == kind)
        .unwrap()
        .binding
}

#[tokio::test]
#[ignore = "requires an isolated Atlas-converged PostgreSQL database"]
async fn real_pg_bound_directory_rechecks_the_service_and_agent_admin_delegation() {
    assert_eq!(std::env::var("APP_ENV").as_deref(), Ok("test"));
    let settings = Settings::from_environment().unwrap();
    let mut db = settings
        .connect_for_write("agent_directory_binder_probe")
        .await
        .unwrap();
    let database: String = query_scalar("SELECT current_database()")
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert!(
        database == "agent_directory_binder_probe" || database.starts_with("test_concurrency_")
    );
    let mut tx = db.begin().await.unwrap();
    let manager = user(&mut tx).await;
    let foreign_manager = user(&mut tx).await;
    let title: i32 = query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES ('Synthetic','F') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let reader = agent(&mut tx, manager, title, "Reader").await;
    let peer = agent(&mut tx, manager, title, "Peer").await;
    let foreign = agent(&mut tx, foreign_manager, title, "Other").await;
    let outside = agent(&mut tx, manager, title, "Outside").await;
    let chat = service(&mut tx, "chat").await;
    let directory = service(&mut tx, "agent").await;
    query("DELETE FROM public.service_function_state WHERE service_id=$1")
        .bind(directory)
        .execute(&mut *tx)
        .await
        .unwrap();
    query("DELETE FROM public.harness_execution_configurations WHERE provider_code='internal'")
        .execute(&mut *tx)
        .await
        .unwrap();
    let messenger_connection_id = account(&mut tx, reader, chat, Some(0)).await;
    // Historical optional accounts can be unkeyed. Uniqueness is live, not
    // inferred from a missing singleton marker or one currently enabled tool.
    let connection = account(&mut tx, reader, directory, None).await;
    let scope = Scope {
        agent_id: reader,
        messenger_connection_id,
        room_id: "direct:synthetic-reader".into(),
    };
    query("INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
        VALUES(gen_random_uuid(),$1,$2,'Synthetic','direct','text')")
        .bind(messenger_connection_id).bind(&scope.room_id).execute(&mut *tx).await.unwrap();
    let mut other_connection = settings
        .connect_for_write("agent_directory_writer_probe")
        .await
        .unwrap();
    let mut fence = other_connection.begin().await.unwrap();
    query("SELECT pg_advisory_xact_lock(147,$1)")
        .bind(directory)
        .execute(&mut *fence)
        .await
        .unwrap();
    assert!(matches!(
        offers(&mut tx, &scope).await.unwrap(),
        Projection::Busy
    ));
    fence.rollback().await.unwrap();

    let (edit, _) = role(&mut tx, manager, "AGENT_EDIT").await;
    let (_, team_role) = role(&mut tx, manager, "TEAM_ACCESS").await;
    let usage = catalogue(&mut tx, &scope).await;
    assert_eq!(
        usage.len(),
        4,
        "forced global all cannot override local Usage fallback"
    );
    let get = binding(&usage, Kind::AgentGet);
    let value = execute(
        &mut tx,
        &scope,
        get,
        json!({"agent_id":foreign}),
        Some("en"),
    )
    .await
    .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(value.as_str().unwrap()).unwrap()["agent_id"],
        foreign
    );
    let wrong_room = Scope {
        room_id: "direct:other".into(),
        ..scope.clone()
    };
    assert!(matches!(
        execute(&mut tx, &wrong_room, get, json!({"agent_id":foreign}), None).await,
        Err(ReadFault::Denied)
    ));
    assert!(matches!(
        offers(&mut tx, &wrong_room).await.unwrap(),
        Projection::Missing
    ));

    let team: i32 = query_scalar(
        "INSERT INTO public.agent_groups(name) VALUES ('Synthetic reader team') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    for member in [reader, peer, foreign] {
        query("INSERT INTO public.agent_teams(team_id,agent_id) VALUES ($1,$2)")
            .bind(team)
            .bind(member)
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    query(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value)
        VALUES ($1,'services.management_scope','team')",
    )
    .bind(connection)
    .execute(&mut *tx)
    .await
    .unwrap();
    query("UPDATE public.connection_params SET param_value='all' WHERE connection_id=$1")
        .bind(connection)
        .execute(&mut *tx)
        .await
        .unwrap();
    let installed = catalogue(&mut tx, &scope).await;
    let bootstrap_admin = binding(&installed, Kind::AgentTeamList);
    assert_eq!(bootstrap_admin.management_scope, Some(ManagementScope::All));
    assert!(
        execute(
            &mut tx,
            &scope,
            bootstrap_admin,
            json!({"agent_id":outside}),
            None
        )
        .await
        .is_ok()
    );
    query("UPDATE public.connection_params SET param_value='team' WHERE connection_id=$1")
        .bind(connection)
        .execute(&mut *tx)
        .await
        .unwrap();
    let in_team = catalogue(&mut tx, &scope).await;
    assert_eq!(in_team.len(), 5);
    for offer in &in_team {
        assert_eq!(offer.binding.connection_id, connection);
        assert_eq!(offer.binding.service_id, directory);
        assert_eq!(offer.binding.policy_state, State::Enabled);
    }
    let admin = binding(&in_team, Kind::AgentTeamList);
    assert_eq!(admin.management_scope, Some(ManagementScope::Team));
    let row = execute(&mut tx, &scope, admin, json!({"agent_id":peer}), None)
        .await
        .unwrap();
    assert!(row.is_object());
    assert_eq!(row["agent_id"], peer);
    let args = json!({"agent_id":peer});
    let original_wire = row.to_string();
    assert_eq!(
        revalidate_result(&mut tx, &scope, admin, &args, &row)
            .await
            .unwrap(),
        Replay::Ready,
    );
    assert_eq!(
        revalidate_result(&mut tx, &scope, admin, &json!({"agent_id":foreign}), &row)
            .await
            .unwrap(),
        Replay::Changed,
    );
    assert_eq!(
        revalidate_result(
            &mut tx,
            &scope,
            admin,
            &json!({"agent_id":peer,"skip":1}),
            &row
        )
        .await
        .unwrap(),
        Replay::Changed,
    );
    // Break the page projection, not its authority checks. A call to either
    // directory listing here would fail on the missing projection column.
    // This transaction-local DDL and every fixture row are rolled back.
    query("ALTER TABLE public.agent_groups RENAME COLUMN name TO probe_unavailable_name")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        revalidate_result(&mut tx, &scope, admin, &args, &row)
            .await
            .unwrap(),
        Replay::Ready,
    );
    assert_eq!(row.to_string(), original_wire);
    query("ALTER TABLE public.agent_groups RENAME COLUMN probe_unavailable_name TO name")
        .execute(&mut *tx)
        .await
        .unwrap();
    query(
        "UPDATE public.agent_groups SET name='Synthetic renamed but still authorized' WHERE id=$1",
    )
    .bind(team)
    .execute(&mut *tx)
    .await
    .unwrap();
    let fresh = execute(&mut tx, &scope, admin, args.clone(), None)
        .await
        .unwrap();
    assert_ne!(fresh, row);
    assert_eq!(
        revalidate_result(&mut tx, &scope, admin, &args, &row)
            .await
            .unwrap(),
        Replay::Ready
    );
    query("DELETE FROM public.agent_teams WHERE team_id=$1 AND agent_id=$2")
        .bind(team)
        .bind(peer)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        revalidate_result(&mut tx, &scope, admin, &args, &row)
            .await
            .unwrap(),
        Replay::Changed
    );
    query("INSERT INTO public.agent_teams(team_id,agent_id) VALUES ($1,$2)")
        .bind(team)
        .bind(peer)
        .execute(&mut *tx)
        .await
        .unwrap();
    for target in [reader, foreign, outside] {
        assert!(matches!(
            execute(&mut tx, &scope, admin, json!({"agent_id":target}), None).await,
            Err(ReadFault::Denied)
        ));
    }
    grant(&mut tx, edit, "AGENT_MANAGE_ALL").await;
    assert!(
        execute(&mut tx, &scope, admin, json!({"agent_id":foreign}), None)
            .await
            .is_ok()
    );
    assert!(matches!(
        execute(&mut tx, &scope, admin, json!({"agent_id":outside}), None).await,
        Err(ReadFault::Denied)
    ));
    query("UPDATE public.assignments SET deleted_at=now() WHERE id=$1")
        .bind(team_role)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(catalogue(&mut tx, &scope).await.len(), 4);
    assert_eq!(
        revalidate_result(&mut tx, &scope, admin, &args, &row)
            .await
            .unwrap(),
        Replay::Changed
    );
    assert!(matches!(
        execute(&mut tx, &scope, admin, json!({"agent_id":peer}), None).await,
        Err(ReadFault::Denied)
    ));

    let discovery = binding(&in_team, Kind::TeamList);
    assert_eq!(discovery.policy_source, Source::Software);
    query(
        "INSERT INTO public.service_function_state(service_id,function_name,enabled,state)
         VALUES ($1,'team_list',false,'disabled')",
    )
    .bind(directory)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(
        !catalogue(&mut tx, &scope)
            .await
            .iter()
            .any(|offer| offer.binding.kind == Kind::TeamList)
    );
    query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
         VALUES ($1,'team_list',false,'ask')",
    )
    .bind(connection)
    .execute(&mut *tx)
    .await
    .unwrap();
    let asking = catalogue(&mut tx, &scope).await;
    let asked = binding(&asking, Kind::TeamList);
    assert_eq!(asked.policy_state, State::Ask);
    assert_eq!(asked.policy_source, Source::Connection);
    assert!(matches!(
        execute(&mut tx, &scope, asked, json!({}), None).await,
        Err(ReadFault::Denied)
    ));
    query(
        "UPDATE public.connection_function_state SET state=NULL,enabled=true
         WHERE connection_id=$1 AND function_name='team_list'",
    )
    .bind(connection)
    .execute(&mut *tx)
    .await
    .unwrap();
    let legacy = catalogue(&mut tx, &scope).await;
    let enabled = binding(&legacy, Kind::TeamList);
    assert_eq!(enabled.policy_state, State::Enabled);
    assert_eq!(enabled.policy_source, Source::Connection);
    assert!(matches!(
        execute(&mut tx, &scope, discovery, json!({}), None).await,
        Err(ReadFault::Denied)
    ));
    let list_args = json!({"search":"Synthetic renamed"});
    let list_receipt = execute(&mut tx, &scope, enabled, list_args.clone(), None)
        .await
        .unwrap();
    assert!(list_receipt.is_string());
    assert_eq!(
        revalidate_result(&mut tx, &scope, enabled, &list_args, &list_receipt)
            .await
            .unwrap(),
        Replay::Ready
    );
    assert_eq!(
        revalidate_result(&mut tx, &scope, discovery, &list_args, &list_receipt)
            .await
            .unwrap(),
        Replay::Changed
    );
    assert!(
        execute(
            &mut tx,
            &scope,
            binding(&legacy, Kind::TeamMembers),
            json!({"team_id":team}),
            None
        )
        .await
        .unwrap()
        .is_string()
    );
    assert!(
        execute(
            &mut tx,
            &scope,
            binding(&legacy, Kind::AgentList),
            json!({"team_id":team}),
            None
        )
        .await
        .unwrap()
        .is_string()
    );

    let duplicate = account(&mut tx, reader, directory, Some(0)).await;
    assert!(matches!(
        offers(&mut tx, &scope).await.unwrap(),
        Projection::Missing
    ));
    query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(duplicate)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(catalogue(&mut tx, &scope).await.len(), 4);
    query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(matches!(
        offers(&mut tx, &scope).await.unwrap(),
        Projection::Missing
    ));
    tx.rollback().await.unwrap();
}
