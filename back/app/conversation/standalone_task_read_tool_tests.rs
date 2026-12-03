use super::*;
use galaris_database::{Acquire, PgConnection, Settings, query, query_scalar, raw_sql};
use galaris_messenger::standalone_room_write::lock_target;
use galaris_services::conversation_catalog::{LocalReadOffer, project_local_reads};
use serde_json::json;

const DB: &str = "test_conversation_task_adapter";
const OWNER: i32 = 12501;
const ROOM: &str = "30000000-0000-4000-8000-000000000001";
const OTHER_ROOM: &str = "30000000-0000-4000-8000-000000000002";
const TASK: &str = "30000000-0000-4000-8000-000000000010";
const LOCAL: &str = "30000000-0000-4000-8000-000000000011";
const TEAM: &str = "30000000-0000-4000-8000-000000000012";
const UNRELATED: &str = "30000000-0000-4000-8000-000000000013";

async fn setup(db: &mut PgConnection) {
    raw_sql(r#"
        INSERT INTO public.users(id,email,hashed_password,is_active) VALUES
            (12501,'synthetic-task-owner@example.test','unused',true),
            (12502,'synthetic-task-peer@example.test','unused',true);
        INSERT INTO public.titles(id,label,gender) VALUES(12503,'Synthetic','n');
        INSERT INTO public.agents(id,user_id,title_id,first_name,last_name,code,agent_driver) VALUES
            (12504,12501,12503,'Synthetic','Reader','synthetic-task-chat-reader','internal'),
            (12505,12502,12503,'Synthetic','Peer','synthetic-task-chat-peer','internal'),
            (12506,12502,12503,'Synthetic','Other','synthetic-task-chat-other','internal');
        INSERT INTO public.agent_groups(id,name) VALUES (12507,'Synthetic delegation team');
        INSERT INTO public.agent_teams(agent_id,team_id) VALUES (12504,12507),(12505,12507);
        INSERT INTO public.services(id,code,label,description,can_disable,connection_schema,messenger_config)
            VALUES(12508,'chat','Synthetic Chat','',false,'{"params":{}}','{"service":"internal"}'),
                  (12509,'task','Synthetic Task','',false,'{"params":{}}',NULL);
        INSERT INTO public.connections(id,service_id,agent_id,active,singleton_key)
            VALUES(12510,12508,12504,true,0),(12511,12509,12504,true,0);
        INSERT INTO public.connection_params(connection_id,param_name,param_value)
            VALUES(12510,'chat.channel_enabled','true');
        INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state,capability_kind)
            VALUES(12511,'task_get',true,'enabled','tool'),(12511,'task_list',true,'enabled','tool');
        INSERT INTO public.messenger_users(id,service_id,galaris_user_id,agent_id,external_id,is_ai)
            VALUES('30000000-0000-4000-8000-000000000004',12508,12501,NULL,'user:12501',false),
                  ('30000000-0000-4000-8000-000000000005',12508,NULL,12504,'agent:12504',true);
        INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
            VALUES('30000000-0000-4000-8000-000000000001',12510,'synthetic-locator','Synthetic current room','direct','text'),
                  ('30000000-0000-4000-8000-000000000002',12510,'synthetic-elsewhere','Synthetic other room','direct','text');
        INSERT INTO public.messenger_room_users(room_id,user_id,role)
            VALUES('30000000-0000-4000-8000-000000000001','30000000-0000-4000-8000-000000000004','owner'),
                  ('30000000-0000-4000-8000-000000000001','30000000-0000-4000-8000-000000000005','member');
        INSERT INTO public.tasks(id,agent_id,label,status,ai,cost,objective_media_type,messenger_connection_id,
                                 message_group_id,execution_result,updated_at)
            VALUES('30000000-0000-4000-8000-000000000010',12504,'Synthetic other room Task','SUCCESS',true,0,'text/html',12510,
                      '30000000-0000-4000-8000-000000000002','{"result":"Original synthetic result."}','2026-10-01'),
                  ('30000000-0000-4000-8000-000000000011',12504,'Synthetic local Task','EXEC',true,0,'text/html',12510,
                      '30000000-0000-4000-8000-000000000001',NULL,'2026-10-02'),
                  ('30000000-0000-4000-8000-000000000012',12505,'Synthetic team Task','EXEC',true,0,'text/html',12510,
                      '30000000-0000-4000-8000-000000000001',NULL,'2026-10-03'),
                  ('30000000-0000-4000-8000-000000000013',12506,'Synthetic unrelated Task','EXEC',true,0,'text/html',12510,
                      '30000000-0000-4000-8000-000000000001',NULL,'2026-10-04');
    "#).execute(db).await.unwrap();
}

async fn offers(tx: &mut Tx<'_>) -> (Target, LocalReadOffer, LocalReadOffer) {
    let target = lock_target(tx, OWNER, ROOM).await.unwrap().unwrap();
    assert!(target.active);
    let scope = LocalReadScope { agent_id: target.agent, messenger_connection_id: target.connection,
                                 room_id: target.room_locator.clone() };
    let offers = project_local_reads(tx, &scope).await.unwrap().unwrap().reads;
    let get = offers.iter().find(|offer| offer.binding.kind == LocalReadKind::TaskGet).unwrap().clone();
    let list = offers.into_iter().find(|offer| offer.binding.kind == LocalReadKind::TaskList).unwrap();
    (target, get, list)
}

fn ids(value: &Value) -> Vec<&str> {
    value.as_array().unwrap().iter().map(|task| task["id"].as_str().unwrap()).collect()
}

fn get_args(task: &str) -> Value { json!({"task_id":format!("galaris://task/{task}")}) }

#[test]
fn model_arguments_never_supply_authority_or_choose_a_different_tool() {
    let binding = LocalReadBinding {
        scope: LocalReadScope {agent_id:12504,messenger_connection_id:12510,room_id:"synthetic-locator".into()},
        service_id:12509,connection_id:12511,kind:LocalReadKind::TaskList,
        policy_source:galaris_services::function_policy::Source::Connection,
    };
    assert!(matches!(Request::parse(&binding, "task_list", &json!({})),
                     Some(Request::List(List {active_only:false,limit:10}))));
    for rejected in [json!({"agent_id":1}),json!({"room_id":ROOM}),json!({"limit":"10"}),json!(null),json!([])] {
        assert!(Request::parse(&binding, "task_list", &rejected).is_none());
    }
    assert!(Request::parse(&binding, "task_get", &get_args(TASK)).is_none());
}

#[tokio::test]
#[ignore = "requires a fresh isolated Atlas-converged PostgreSQL database"]
async fn qualified_task_reads_preserve_receipts_and_recheck_their_exact_scope() {
    assert_eq!(std::env::var("APP_ENV").as_deref(), Ok("test"));
    assert_eq!(std::env::var("POSTGRES_DB").as_deref(), Ok(DB));
    let settings = Settings::from_environment().unwrap();
    let mut db = settings.connect_for_write("synthetic-conversation-task-read").await.unwrap();
    assert_eq!(query_scalar::<_, String>("SELECT current_database()").fetch_one(&mut db).await.unwrap(), DB);
    assert_eq!(query_scalar::<_, i64>("SELECT count(*) FROM public.users").fetch_one(&mut db).await.unwrap(), 0);
    setup(&mut db).await;
    let mut tx = db.begin().await.unwrap();
    let (target, get, list) = offers(&mut tx).await;
    assert_eq!(target.room, ROOM);
    assert_eq!(get.binding.scope.room_id,"synthetic-locator");
    assert!(lock_target(&mut tx,12502,ROOM).await.unwrap().is_none());
    let args = get_args(TASK);
    let saved = invoke(&mut tx, &target, &get.binding, "task_get", &args).await.unwrap().unwrap();
    assert_eq!(saved.result()["result"], "Original synthetic result.");
    assert_eq!(ids(invoke(&mut tx,&target,&list.binding,"task_list",&json!({})).await.unwrap().unwrap().result()),[LOCAL]);
    assert!(invoke(&mut tx,&target,&get.binding,"task_get",&get_args(TEAM)).await.unwrap().is_none());
    tx.commit().await.unwrap();

    query("UPDATE public.tasks SET execution_result=$2 WHERE id=$1::text::uuid")
        .bind(TASK).bind(json!({"result":"New synthetic result, not a replay."})).execute(&mut db).await.unwrap();
    let mut tx = db.begin().await.unwrap();
    let (target, _, _) = offers(&mut tx).await;
    let saved: Receipt = serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
    assert!(revalidate_result(&mut tx,&target,&get.binding,"task_get",&args,&saved).await.unwrap());
    assert_eq!(saved.result()["result"], "Original synthetic result.");
    assert!(!revalidate_result(&mut tx,&target,&get.binding,"task_get",&get_args(LOCAL),&saved).await.unwrap());
    tx.commit().await.unwrap();

    query("INSERT INTO public.connection_params(connection_id,param_name,param_value)
           VALUES (12511,'services.management_scope','team')").execute(&mut db).await.unwrap();
    let mut tx = db.begin().await.unwrap();
    let (target, _, _) = offers(&mut tx).await;
    let team_list = invoke(&mut tx,&target,&list.binding,"task_list",&json!({})).await.unwrap().unwrap();
    assert_eq!(ids(team_list.result()), [TEAM,LOCAL]);
    assert!(invoke(&mut tx,&target,&get.binding,"task_get",&get_args(TEAM)).await.unwrap().is_some());
    assert!(invoke(&mut tx,&target,&get.binding,"task_get",&get_args(UNRELATED)).await.unwrap().is_none());
    assert!(!revalidate_result(&mut tx,&target,&get.binding,"task_get",&args,&saved).await.unwrap());
    tx.commit().await.unwrap();

    query("UPDATE public.tasks SET message_group_id=$2 WHERE id=$1::text::uuid")
        .bind(LOCAL).bind(OTHER_ROOM).execute(&mut db).await.unwrap();
    let mut tx = db.begin().await.unwrap();
    let (target, _, _) = offers(&mut tx).await;
    assert!(!revalidate_result(&mut tx,&target,&list.binding,"task_list",&json!({}),&team_list).await.unwrap());
    tx.commit().await.unwrap();

    query("UPDATE public.connection_params SET param_value='all' WHERE connection_id=12511")
        .execute(&mut db).await.unwrap();
    let mut tx = db.begin().await.unwrap();
    let (target, _, _) = offers(&mut tx).await;
    let all = invoke(&mut tx,&target,&list.binding,"task_list",&json!({})).await.unwrap().unwrap();
    assert_eq!(ids(all.result()), [UNRELATED,TEAM]);
    tx.commit().await.unwrap();

    query("UPDATE public.connection_function_state SET state='ask',enabled=false WHERE connection_id=12511
           AND function_name='task_list'").execute(&mut db).await.unwrap();
    let mut tx = db.begin().await.unwrap();
    let target = lock_target(&mut tx,OWNER,ROOM).await.unwrap().unwrap();
    assert!(!revalidate_result(&mut tx,&target,&list.binding,"task_list",&json!({}),&all).await.unwrap());
    tx.rollback().await.unwrap();
}
