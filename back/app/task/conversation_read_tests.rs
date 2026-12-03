use super::*;
use galaris_database::{Acquire, PgConnection, Settings, query_scalar};

async fn agent(db: &mut PgConnection) -> (i32, i32) {
    let user: i32 = query_scalar("INSERT INTO public.users(email,hashed_password,is_active)
        VALUES ('synthetic-task-read-'||gen_random_uuid()::text||'@example.test','unused',true) RETURNING id")
        .fetch_one(&mut *db).await.unwrap();
    let title: i32 = query_scalar("INSERT INTO public.titles(label,gender) VALUES ('Synthetic','X') RETURNING id")
        .fetch_one(&mut *db).await.unwrap();
    let agent = query_scalar("INSERT INTO public.agents(user_id,title_id,code,first_name,last_name)
        VALUES ($1,$2,'test-task-read-'||substr(gen_random_uuid()::text,1,16),'Synthetic','Agent') RETURNING id")
        .bind(user).bind(title).fetch_one(db).await.unwrap();
    (user, agent)
}

async fn connection(db: &mut PgConnection, agent: i32) -> i32 {
    let service: i32 = query_scalar("INSERT INTO public.services(code,label,description,can_disable,connection_schema,messenger_config)
        VALUES ('chat','Chat','synthetic',false,'{\"params\":{}}','{\"service\":\"internal\"}')
        ON CONFLICT(code) DO UPDATE SET code=excluded.code RETURNING id")
        .fetch_one(&mut *db).await.unwrap();
    query_scalar("INSERT INTO public.connections(agent_id,service_id,active,singleton_key)
        VALUES ($1,$2,true,0) RETURNING id")
        .bind(agent).bind(service).fetch_one(db).await.unwrap()
}

async fn room(db: &mut PgConnection, connection: i32) -> String {
    query_scalar("INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
        VALUES (gen_random_uuid(),$1,'synthetic-task-room-'||gen_random_uuid()::text,'Synthetic','direct','text') RETURNING id::text")
        .bind(connection).fetch_one(db).await.unwrap()
}

struct NewTask<'a> {
    agent: i32,
    requester: Option<i32>,
    room: &'a str,
    connection: i32,
    label: &'a str,
    phase: &'a str,
    at: &'a str,
}

async fn task(db: &mut PgConnection, new: NewTask<'_>) -> String {
    query_scalar("INSERT INTO public.tasks(id,label,objective,objective_media_type,agent_id,requester_agent_id,
        messenger_connection_id,message_group_id,message_platform,updated_at,status,ai,cost)
        VALUES (gen_random_uuid(),$1,'<p>Synthetic objective.</p>','text/html',$2,$3,$4,$5,'internal',$6::text::timestamptz,
                $7::text::public.taskstatus,true,0.0) RETURNING id::text")
        .bind(new.label).bind(new.agent).bind(new.requester).bind(new.connection).bind(new.room).bind(new.at)
        .bind(new.phase).fetch_one(db).await.unwrap()
}

#[tokio::test]
#[ignore = "requires an isolated Atlas-converged PostgreSQL database"]
async fn real_pg_chat_reads_keep_legacy_shapes_and_distinct_list_get_authority() {
    assert_eq!(std::env::var("APP_ENV").as_deref(), Ok("test"));
    let settings = Settings::from_environment().unwrap();
    let mut db = settings.connect_for_write("conversation_task_read_probe").await.unwrap();
    let mut tx = db.begin().await.unwrap();
    let (owner, assistant) = agent(&mut tx).await;
    let (_, colleague) = agent(&mut tx).await;
    let primary_connection = connection(&mut tx, assistant).await;
    let different_connection = connection(&mut tx, colleague).await;
    let primary_room = room(&mut tx, primary_connection).await;
    let different_room = room(&mut tx, primary_connection).await;
    let context = RoomScope { room: &primary_room, connection: primary_connection, agent: assistant, requester: owner };
    let base = |label, phase, at| NewTask { agent: assistant, requester: None, room: &primary_room,
                                          connection: primary_connection, label, phase, at };
    let ready = task(&mut tx, base("Synthetic plan", "PLAN", "2026-11-02T03:04:05.123456Z")).await;
    let old = task(&mut tx, base("Synthetic finished", "SUCCESS", "2026-11-01T00:00:00Z")).await;
    let child_done = task(&mut tx, base("Synthetic first step", "SUCCESS", "2026-11-03T00:00:00Z")).await;
    let child_active = task(&mut tx, base("Synthetic current step", "EXEC", "2026-11-03T00:00:00Z")).await;
    let outside = task(&mut tx, NewTask { room:&different_room,
        ..base("Synthetic same agent in another room", "EXEC", "2026-11-04T00:00:00Z") }).await;
    let wrong_connection = task(&mut tx, NewTask { connection:different_connection,
        ..base("Synthetic inconsistent connection", "EXEC", "2026-11-05T00:00:00Z") }).await;
    let delegated = task(&mut tx, NewTask { agent:colleague,
        ..base("Synthetic delegated", "EXEC", "2026-11-06T00:00:00Z") }).await;
    let requested = task(&mut tx, NewTask { agent:colleague, requester:Some(assistant),
        ..base("Synthetic directly requested", "EXEC", "2026-11-07T00:00:00Z") }).await;
    query("UPDATE public.tasks SET parent_id=$1::text::uuid WHERE id=ANY($2::text[]::uuid[])")
        .bind(&ready).bind([child_done.clone(),child_active.clone()].as_slice()).execute(&mut *tx).await.unwrap();
    let resources = (0..35).map(|i| json!({
        "resource_type":"document","role":format!("support:{i}"),"reference":format!("document://synthetic-{i}"),
        "label":format!("Synthetic resource {i}"),"revision":i+1,"metadata":{"not_public":"never return this"},
        "state":if i == 0 { "stale" } else { "active" }
    })).collect::<Vec<_>>();
    let data = json!({"pause_reasons":["plan"], "working_set":{"schema_version":"galaris.working-set/v1",
        "version":10, "resources": resources}});
    let plan = json!({"steps":[{"label":"Synthetic first step"},{"label":"Synthetic current step"}],
                       "brief":{"objective":" Synthetic brief. "}});
    query("UPDATE public.tasks SET paused=true, plan=$2, data=$3, execution_result=$4,
        objective=$5,last_error=$6,revision=7 WHERE id=$1::text::uuid")
        .bind(&ready).bind(plan).bind(data).bind(json!({"result":"é".repeat(6_001)}))
        .bind("é".repeat(2_001)).bind("é".repeat(1_001)).execute(&mut *tx).await.unwrap();

    let own = list(&mut tx, &context, Delegation::Own, false, 20).await.unwrap();
    assert_eq!(own.iter().map(|task| task["id"].as_str().unwrap()).collect::<Vec<_>>(), [ready.as_str(), old.as_str()]);
    assert_eq!(own[0], json!({
        "id":ready,"resource_uri":format!("{URI}{ready}"),"label":"Synthetic plan","status":"PLAN","paused":true,
        "revision":7,"progress":null,"last_error":"é".repeat(500),"updated_at":"2026-11-02 03:04:05.123456+00:00",
        "objective":"é".repeat(500),"objective_truncated":true,"working_set":(1..=10).map(|i| json!({
            "resource_type":"document","role":format!("support:{i}"),"reference":format!("document://synthetic-{i}"),
            "label":format!("Synthetic resource {i}"),"revision":i+1,"state":"active",
        })).collect::<Vec<_>>(),"operational_state":"WAITING","resume_phase":"PLAN","pause_reasons":["plan"],
        "waits":[{"kind":"PLAN_STEP","status":"PENDING"}],"amendable":false,
        "amend_blocker":"A Task with a materialized plan cannot be amended safely.",
        "amendment_application":"immediate","conversation_scope_match":true,
    }));
    for (active_only, limit) in [(true, 20), (false, 0), (false, -3)] {
        let items = list(&mut tx, &context, Delegation::Own, active_only, limit).await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], ready);
    }
    let detail = get(&mut tx, &context, Delegation::Own, &format!("{URI}{ready}")).await.unwrap().unwrap();
    assert_eq!(detail["progress"],json!({"root_id":ready,"status":"PLAN","objective":"Synthetic brief.",
        "percent":50,"done":1,"total":2,"current":"Synthetic current step"}));
    assert_eq!(detail["result"], "é".repeat(6_000));
    assert_eq!(detail["objective"], "é".repeat(2_000));
    assert_eq!(detail["last_error"], "é".repeat(1_000));
    assert_eq!(detail["working_set"].as_array().unwrap().len(),25);
    assert!(detail.get("conversation_scope_match").is_none());
    assert_eq!(get(&mut tx, &context, Delegation::Own, &child_active).await.unwrap().unwrap()["progress"],detail["progress"]);
    assert!(get(&mut tx, &context, Delegation::Own, &outside).await.unwrap().is_some());
    assert!(get(&mut tx, &context, Delegation::Own, &requested).await.unwrap().is_some());
    assert!(get(&mut tx, &context, Delegation::Own, &delegated).await.unwrap().is_none());
    assert!(get(&mut tx, &context, Delegation::Agents(&[colleague]), &delegated).await.unwrap().is_some());
    assert!(get(&mut tx, &context, Delegation::Own, &delegated).await.unwrap().is_none());
    assert!(get(&mut tx, &context, Delegation::Global,"galaris://task/not-a-task").await.unwrap().is_none());
    let global = list(&mut tx, &context, Delegation::Global, false, 20).await.unwrap();
    let ids = global.iter().map(|task| task["id"].as_str().unwrap()).collect::<Vec<_>>();
    assert_eq!(ids, [requested.as_str(), delegated.as_str(), ready.as_str(), old.as_str()]);
    assert!(!ids.contains(&outside.as_str()) && !ids.contains(&wrong_connection.as_str()));

    query("UPDATE public.tasks SET data=$2,execution_result=$3 WHERE id=$1::text::uuid")
        .bind(&outside).bind(json!({"work_plan":{"milestones":[
            {"key":"prepared","label":"Prepared","state":"done"},
            {"key":"perform","label":"Perform the read","state":"doing"},
            {"key":"optional","label":"Optional","required":false,"state":"blocked"},
        ],"next_action":" Wait. "}})).bind(json!({"result":{"hidden":"not an author answer"}}))
        .execute(&mut *tx).await.unwrap();
    let other_room_get = get(&mut tx, &context, Delegation::Own, &outside).await.unwrap().unwrap();
    assert_eq!(other_room_get["result"], "");
    assert_eq!(other_room_get["progress"],json!({"done":1,"total":2,"percent":50,
        "current":"Perform the read","next_action":"Wait.","kind":"milestones","skipped":1}));

    query("UPDATE public.tasks SET status='ERROR',data=$2 WHERE id=$1::text::uuid")
        .bind(&child_active).bind(json!({"plan_step":1})).execute(&mut *tx).await.unwrap();
    query("UPDATE public.tasks SET status='ERROR',data=data || $2 WHERE id=$1::text::uuid")
        .bind(&ready).bind(json!({"language":"fr"})).execute(&mut *tx).await.unwrap();
    let failure = get(&mut tx, &context, Delegation::Own, &ready).await.unwrap().unwrap();
    assert_eq!(failure["progress"]["current"], "Échec : Synthetic current step");

    for _ in 0..21 {
        task(&mut tx, base("Synthetic sibling root", "EXEC", "2026-11-03T00:00:00Z")).await;
    }
    assert_eq!(list(&mut tx, &context, Delegation::Own, false, 1000).await.unwrap().len(),20);
    tx.rollback().await.unwrap();
}
