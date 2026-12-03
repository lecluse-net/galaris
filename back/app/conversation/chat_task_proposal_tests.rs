use super::*;
use crate::chat_approved_task::{
    ResultState, ReviewCheck, ReviewStatus, execute, verify_for_review,
};
use galaris_database::{Acquire, PgConnection, raw_sql};
use galaris_messenger::standalone_room_write::lock_target;

const DB: &str = "galaris_chat_task_proposal";
const ROOM: &str = "20000000-0000-4000-8000-000000000001";
const ROUND: &str = "20000000-0000-4000-8000-000000000002";
const MESSAGE: &str = "20000000-0000-4000-8000-000000000003";
const MASTER: &str = "synthetic-chat-task-proposal-test-master-key";

async fn sql(db: &mut PgConnection, statement: &str) {
    raw_sql(statement).execute(db).await.unwrap();
}

async fn pending(db: &mut PgConnection) -> (String, Option<String>, i64, i64, i64, bool) {
    query("SELECT r.status,r.encrypted_checkpoint,(SELECT count(*) FROM public.service_action_authorizations),
        (SELECT count(*) FROM public.tasks),(SELECT count(*) FROM public.conversation_round_attempts), r.effect_started
        FROM public.conversation_rounds r WHERE r.id=$1::text::uuid")
        .bind(ROUND).try_map(|row| Ok((row.try_get(0)?,row.try_get(1)?,row.try_get(2)?,row.try_get(3)?,
            row.try_get(4)?,row.try_get(5)?))).fetch_one(db).await.unwrap()
}

async fn submit(db: &mut PgConnection, role: i32) -> Result<Admission, Error> {
    let (encryption, key) = (
        ParameterEncryption::new(MASTER).unwrap(),
        FingerprintKey::from_master(MASTER).unwrap(),
    );
    let mut tx = db.begin().await?;
    let target = lock_target(&mut tx, 9201, ROOM).await?.unwrap();
    let outcome = admit_literal(&mut tx, &target, ROUND, MESSAGE, role, &encryption, &key).await;
    if matches!(outcome, Ok(Admission::Admitted)) {
        tx.commit().await?;
    } else {
        tx.rollback().await?;
    }
    outcome
}

/// Start with an empty isolated database converged to the authoritative SQL.
#[tokio::test]
#[ignore = "requires fresh isolated galaris_chat_task_proposal PostgreSQL"]
async fn proposal_is_atomic_and_settles_only_after_verified_consent() {
    assert_eq!(std::env::var("POSTGRES_DB").as_deref(), Ok(DB));
    let mut db = Settings::from_environment()
        .unwrap()
        .connect_for_write("synthetic-chat-task-proposal")
        .await
        .unwrap();
    let db_name = query_scalar::<_, String>("SELECT current_database()")
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert_eq!(db_name, DB);
    assert_eq!(
        query_scalar::<_, i64>("SELECT count(*) FROM public.users")
            .fetch_one(&mut db)
            .await
            .unwrap(),
        0
    );
    sql(&mut db, r#"
        INSERT INTO public.users(id,email,hashed_password,is_active)
            VALUES(9201,'synthetic-proposal@example.test','not-a-login',true);
        INSERT INTO public.roles(id,code) VALUES(9202,'synthetic-chat-proposal');
        INSERT INTO public.privileges(code) VALUES('CHAT_ACCESS'),('CHAT_SEND'),('PERMISSION_DECIDE');
        INSERT INTO public.role_privileges(role_id,privilege_id)
            SELECT 9202,id FROM public.privileges WHERE code IN ('CHAT_ACCESS','CHAT_SEND','PERMISSION_DECIDE');
        INSERT INTO public.assignments(user_id,role_id,is_default) VALUES(9201,9202,true);
        INSERT INTO public.titles(id,label,gender) VALUES(9203,'Synthetic','n');
        INSERT INTO public.agents(id,user_id,title_id,first_name,last_name,code)
            VALUES(9204,9201,9203,'Synthetic','Assistant','synthetic-chat-proposal');
        INSERT INTO public.services(id,code,label,description,connection_schema,conversation_tools)
            VALUES(9205,'chat','Synthetic Chat','','{}','{}'),
                  (9206,'task','Synthetic Task','','{}','{"native":["task_run"]}');
        INSERT INTO public.connections(id,service_id,agent_id,active)
            VALUES(9207,9205,9204,true),(9208,9206,9204,true);
        INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state,capability_kind)
            VALUES(9208,'task_run',true,'ask','tool');
        INSERT INTO public.messenger_users(id,service_id,galaris_user_id,agent_id,external_id,is_ai)
            VALUES('20000000-0000-4000-8000-000000000004',9205,9201,NULL,'user:9201',false),
                  ('20000000-0000-4000-8000-000000000005',9205,NULL,9204,'agent:9204',true);
        INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
            VALUES('20000000-0000-4000-8000-000000000001',9207,'synthetic-room','Synthetic Room','direct','text');
        INSERT INTO public.messenger_room_users(room_id,user_id,role)
            VALUES('20000000-0000-4000-8000-000000000001','20000000-0000-4000-8000-000000000004','owner'),
                  ('20000000-0000-4000-8000-000000000001','20000000-0000-4000-8000-000000000005','member');
        INSERT INTO public.messenger_messages
            (id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id,
             sender_messenger_user_id,requester_user_id,user_id,text,status)
            VALUES('20000000-0000-4000-8000-000000000003',9207,9205,'internal','synthetic-message','inbound',
             '20000000-0000-4000-8000-000000000001','20000000-0000-4000-8000-000000000004',9201,'user:9201',
             'Create a task: Inventory the synthetic lighthouse.','admitted');
        INSERT INTO public.conversation_rounds(id,room_id,requester_user_id,status)
            VALUES('20000000-0000-4000-8000-000000000002','20000000-0000-4000-8000-000000000001',9201,'FROZEN');
        INSERT INTO public.conversation_round_messages(round_id,message_id,role,sequence)
            VALUES('20000000-0000-4000-8000-000000000002','20000000-0000-4000-8000-000000000003','input',1);
    "#).await;
    let original = pending(&mut db).await;
    assert_eq!(original, ("FROZEN".into(), None, 0, 0, 0, false));
    assert_eq!(submit(&mut db, 9203).await.unwrap(), Admission::Unsupported);
    for (reject, restore) in [
        (
            "UPDATE public.connection_function_state SET state='enabled'",
            "UPDATE public.connection_function_state SET state='ask'",
        ),
        (
            "UPDATE public.messenger_messages SET metadata='{\"resource_uris\":[\"document://synthetic\"]}'",
            "UPDATE public.messenger_messages SET metadata='{}'",
        ),
        (
            "UPDATE public.conversation_rounds SET attempt_count=1",
            "UPDATE public.conversation_rounds SET attempt_count=0",
        ),
        (
            "UPDATE public.assignments SET deleted_at=clock_timestamp()",
            "UPDATE public.assignments SET deleted_at=NULL",
        ),
    ] {
        sql(&mut db, reject).await;
        assert_eq!(
            submit(&mut db, 9202).await.unwrap(),
            Admission::Unsupported,
            "{reject}"
        );
        assert_eq!(pending(&mut db).await, original);
        sql(&mut db, restore).await;
    }
    sql(&mut db, "CREATE FUNCTION synthetic_fail_waiting() RETURNS trigger LANGUAGE plpgsql
          AS $$ BEGIN RAISE EXCEPTION 'synthetic rollback of waiting status'; END $$;
          CREATE TRIGGER synthetic_waiting BEFORE UPDATE ON public.conversation_rounds
          FOR EACH ROW WHEN (NEW.status='WAITING_APPROVAL') EXECUTE FUNCTION synthetic_fail_waiting()").await;
    let error = submit(&mut db, 9202)
        .await
        .expect_err("fault must reject the entire transaction");
    assert!(error.to_string().contains("synthetic rollback"), "{error}");
    assert_eq!(pending(&mut db).await, original);
    sql(&mut db, "DROP TRIGGER synthetic_waiting ON public.conversation_rounds; DROP FUNCTION synthetic_fail_waiting()").await;
    assert_eq!(submit(&mut db, 9202).await.unwrap(), Admission::Admitted);
    let waiting = pending(&mut db).await;
    assert_eq!(
        (&waiting.0[..], waiting.2, waiting.3, waiting.4, waiting.5),
        ("WAITING_APPROVAL", 1, 0, 0, false)
    );
    assert!(waiting.1.is_some());
    // Losing the initial response cannot overwrite the first Ask. The browser
    // admission wrapper returns the canonical admitted message on a retry.
    assert_eq!(submit(&mut db, 9202).await.unwrap(), Admission::Unsupported);
    assert_eq!(pending(&mut db).await, waiting);
    let (encryption, key) = (
        ParameterEncryption::new(MASTER).unwrap(),
        FingerprintKey::from_master(MASTER).unwrap(),
    );
    let request: String = query_scalar("SELECT id::text FROM public.service_action_authorizations")
        .fetch_one(&mut db)
        .await
        .unwrap();
    let mut tx = db.begin().await.unwrap();
    let ReviewCheck::Verified(review) = verify_for_review(&mut tx, &encryption, &key, &request)
        .await
        .unwrap()
    else {
        panic!("the producer must write the consumer's exact proof")
    };
    assert_eq!(
        (
            review.status,
            review.label.as_str(),
            review.objective.as_str()
        ),
        (
            ReviewStatus::Pending,
            "Inventory the synthetic lighthouse.",
            "<p>Inventory the synthetic lighthouse.</p>"
        )
    );
    tx.rollback().await.unwrap();
    assert_eq!(
        execute(&mut db, &encryption, &key, &request).await.unwrap(),
        ResultState::Unavailable
    );
    sql(
        &mut db,
        "UPDATE public.service_action_authorizations SET status='approved',
        decision_source='human',decided_at=clock_timestamp()",
    )
    .await;
    sql(
        &mut db,
        "UPDATE public.assignments SET deleted_at=clock_timestamp()",
    )
    .await;
    assert_eq!(
        execute(&mut db, &encryption, &key, &request).await.unwrap(),
        ResultState::Unavailable
    );
    assert_eq!(pending(&mut db).await, waiting);
    sql(&mut db, "UPDATE public.assignments SET deleted_at=NULL").await;
    let ResultState::Settled(receipt) =
        execute(&mut db, &encryption, &key, &request).await.unwrap()
    else {
        panic!("the consumer must settle the authenticated Ask")
    };
    assert_eq!(
        execute(&mut db, &encryption, &key, &request).await.unwrap(),
        ResultState::Replayed(receipt)
    );
    assert_eq!(
        (
            pending(&mut db).await.2,
            pending(&mut db).await.3,
            pending(&mut db).await.4
        ),
        (1, 1, 0)
    );
    let links = query_scalar::<_, i64>("SELECT count(*) FROM public.conversation_task_links")
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert_eq!(links, 1);
}
