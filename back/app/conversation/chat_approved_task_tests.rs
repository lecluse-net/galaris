use super::*;
use galaris_database::{Settings, query_scalar, raw_sql};

const DB: &str = "galaris_chat_task_kernel";
const INPUT: &str = "Create a task: Inventory the synthetic lighthouse.";
const OBJECTIVE: &str = "<p>Inventory the synthetic lighthouse.</p>";
const ROUND: &str = "10000000-0000-4000-8000-000000000001";
const MESSAGE: &str = "10000000-0000-4000-8000-000000000002";
const ROOM: &str = "10000000-0000-4000-8000-000000000003";
const REQUEST: &str = "10000000-0000-4000-8000-000000000004";
const CALLBACK: &str = "10000000-0000-4000-8000-000000000005";

fn sealed(encryption: &ParameterEncryption, value: &Value) -> String {
    encryption
        .fernet()
        .encrypt(&serde_json::to_vec(value).unwrap())
}

async fn sql(db: &mut PgConnection, statement: &str) {
    raw_sql(statement).execute(db).await.unwrap();
}

async fn counts(db: &mut PgConnection, expected: i64) {
    for table in ["tasks", "conversation_task_links"] {
        assert_eq!(
            query_scalar::<_, i64>(&format!("SELECT count(*) FROM public.{table}"))
                .fetch_one(&mut *db)
                .await
                .unwrap(),
            expected,
            "{table}"
        );
    }
}

async fn review(
    db: &mut PgConnection,
    encryption: &ParameterEncryption,
    key: &FingerprintKey,
) -> ReviewCheck {
    let mut tx = db.begin().await.unwrap();
    let result = verify_for_review(&mut tx, encryption, key, REQUEST)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    result
}

#[test]
fn literal_proposal_never_admits_a_scope_or_delegation() {
    let (label, objective) = literal(INPUT).unwrap();
    assert_eq!(label, "Inventory the synthetic lighthouse.");
    assert_eq!(objective, OBJECTIVE);
    assert_eq!(
        literal("Crée une tâche : Inventorier le phare."),
        Some((
            "Inventorier le phare.",
            "<p>Inventorier le phare.</p>".into()
        ))
    );
    for text in [
        "Create a task: document://sensitive",
        "Create a task: examine&#58;//record",
        "Create a task: summarize @other",
        "Create a task: do it\nnow",
        "Create a task: <img>",
        "Create a task:  ambiguous",
        "Create a task: ",
        "Crée une tâche : @autre",
        "Crée une tâche : document://sensible",
        "Find a task: Inventory",
    ] {
        assert!(literal(text).is_none(), "{text}");
    }
}

/// Run only on a fresh isolated database initialized with the authoritative
/// PostgreSQL/Atlas schema and no application data.
#[tokio::test]
#[ignore = "requires fresh isolated galaris_chat_task_kernel PostgreSQL"]
async fn settles_exact_human_receipt_once_in_postgres() {
    assert_eq!(std::env::var("POSTGRES_DB").as_deref(), Ok(DB));
    let settings = Settings::from_environment().unwrap();
    let mut db = settings
        .connect_for_write("synthetic-chat-task")
        .await
        .unwrap();
    assert_eq!(
        query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&mut db)
            .await
            .unwrap(),
        DB
    );
    assert_eq!(
        query_scalar::<_, i64>("SELECT count(*) FROM public.users")
            .fetch_one(&mut db)
            .await
            .unwrap(),
        0,
        "test requires an empty database"
    );
    sql(&mut db, r#"
        INSERT INTO public.users(id,email,hashed_password,is_active)
            VALUES(9101,'synthetic-chat-task@example.test','not-a-login',true);
        INSERT INTO public.roles(id,code) VALUES(9102,'synthetic-chat-task');
        INSERT INTO public.privileges(code) VALUES('CHAT_ACCESS'),('CHAT_SEND'),('PERMISSION_DECIDE');
        INSERT INTO public.role_privileges(role_id,privilege_id)
            SELECT 9102,id FROM public.privileges WHERE code IN ('CHAT_ACCESS','CHAT_SEND','PERMISSION_DECIDE');
        INSERT INTO public.assignments(user_id,role_id,is_default) VALUES(9101,9102,true);
        INSERT INTO public.titles(id,label,gender) VALUES(9103,'Synthetic','n');
        INSERT INTO public.agents(id,user_id,title_id,first_name,last_name,code)
            VALUES(9104,9101,9103,'Synthetic','Assistant','synthetic-chat-task');
        INSERT INTO public.services(id,code,label,description,connection_schema,conversation_tools)
            VALUES(9105,'chat','Synthetic Chat','','{}','{}'),
                  (9106,'task','Synthetic Task','','{}','{"native":["task_run"]}');
        INSERT INTO public.connections(id,service_id,agent_id,active)
            VALUES(9107,9105,9104,true),(9108,9106,9104,true);
        INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state,capability_kind)
            VALUES(9108,'task_run',true,'ask','tool');
        INSERT INTO public.messenger_users(id,service_id,galaris_user_id,agent_id,external_id,is_ai)
            VALUES('10000000-0000-4000-8000-000000000006',9105,9101,NULL,'user:9101',false),
                  ('10000000-0000-4000-8000-000000000007',9105,NULL,9104,'agent:9104',true);
        INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
            VALUES('10000000-0000-4000-8000-000000000003',9107,'synthetic-room','Synthetic Room','direct','text');
        INSERT INTO public.messenger_room_users(room_id,user_id,role)
            VALUES('10000000-0000-4000-8000-000000000003','10000000-0000-4000-8000-000000000006','owner'),
                  ('10000000-0000-4000-8000-000000000003','10000000-0000-4000-8000-000000000007','member');
    "#).await;
    let encryption = ParameterEncryption::new("synthetic-chat-task-kernel-test-key").unwrap();
    let key = FingerprintKey::from_master("synthetic-chat-task-kernel-test-key").unwrap();
    query("INSERT INTO public.messenger_messages
           (id,connection_id,service_id,platform,remote_message_id,direction,messenger_room_id,
            sender_messenger_user_id,requester_user_id,user_id,text,status)
           VALUES($1::text::uuid,9107,9105,'internal','synthetic-client-message','inbound',$2::text::uuid,
            '10000000-0000-4000-8000-000000000006',9101,'user:9101',$3,'admitted')")
        .bind(MESSAGE).bind(ROOM).bind(INPUT).execute(&mut db).await.unwrap();
    let checkpoint = sealed(
        &encryption,
        &json!({
            "driver_code": "internal", "runtime_run_id": ROUND, "status": "waiting_for_authorization",
            "data": {"version": 5, "standalone_task_creation": {
                "profile": PROFILE, "request": REQUEST, "input": MESSAGE, "callback": CALLBACK, "role": 9102
            }}
        }),
    );
    query("INSERT INTO public.conversation_rounds(id,room_id,requester_user_id,status,encrypted_checkpoint)
           VALUES($1::text::uuid,$2::text::uuid,9101,'WAITING_APPROVAL',$3)")
        .bind(ROUND).bind(ROOM).bind(&checkpoint).execute(&mut db).await.unwrap();
    query(
        "INSERT INTO public.conversation_round_messages(round_id,message_id,role,sequence)
           VALUES($1::text::uuid,$2::text::uuid,'input',1)",
    )
    .bind(ROUND)
    .bind(MESSAGE)
    .execute(&mut db)
    .await
    .unwrap();
    let context = format!("round:{ROUND}");
    let operation = key
        .fingerprint_json(&json!([
            9104, "internal", context, CALLBACK, "mcp", "tool", "task_run", 9108
        ]))
        .unwrap();
    let args = json!({"label": "Inventory the synthetic lighthouse.", "objective": OBJECTIVE});
    let config: Value = query_scalar(
        "SELECT to_jsonb(s) - ARRAY['created_at','updated_at']
        FROM public.services s WHERE s.id=9106",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    let snapshot = key.fingerprint_json(&json!({
        "profile": "standalone-chat-task-approval/v1", "account": config, "context_snapshot": {
            "round": ROUND, "room": ROOM, "input": MESSAGE, "source": INPUT, "actor": 9101, "role": 9102
        }, "runtime_grant": null
    })).unwrap();
    query("INSERT INTO public.service_action_authorizations
           (id,operation_key,agent_id,approver_user_id,service_id,connection_id,source,capability_kind,
            capability_name,runtime,context_key,fingerprint,configuration_fingerprint,policy_source,
            mode,status,policy_version,encrypted_arguments,preview,expires_at,policy_name)
           VALUES($1::text::uuid,$2,9104,9101,9106,9108,'mcp','tool','task_run','internal',$3,$4,$5,
                  'connection','ask','pending',0,$6,'Synthetic task',now()+interval '10 minutes',$7)")
        .bind(REQUEST).bind(&operation).bind(context).bind(key.fingerprint_json(&args).unwrap())
        .bind(snapshot).bind(sealed(&encryption, &args)).bind(PROFILE).execute(&mut db).await.unwrap();

    let ReviewCheck::Verified(pending) = review(&mut db, &encryption, &key).await else {
        panic!("expected a pending review")
    };
    assert_eq!(
        pending,
        Review {
            request: REQUEST.to_owned(),
            round: ROUND.to_owned(),
            room: ROOM.to_owned(),
            input: MESSAGE.to_owned(),
            approver_user_id: 9101,
            role: 9102,
            agent: 9104,
            service: 9106,
            connection: 9108,
            label: "Inventory the synthetic lighthouse.".into(),
            objective: OBJECTIVE.into(),
            status: ReviewStatus::Pending,
            _proof: (),
        }
    );
    assert_eq!(
        execute(&mut db, &encryption, &key, REQUEST).await.unwrap(),
        ResultState::Unavailable
    );
    sql(
        &mut db,
        "UPDATE public.service_action_authorizations SET policy_name=NULL",
    )
    .await;
    assert_eq!(
        review(&mut db, &encryption, &key).await,
        ReviewCheck::NotOwned
    );
    query("UPDATE public.service_action_authorizations SET policy_name=$1, encrypted_arguments='not-fernet'")
        .bind(PROFILE).execute(&mut db).await.unwrap();
    assert_eq!(
        review(&mut db, &encryption, &key).await,
        ReviewCheck::Invalid
    );
    sql(
        &mut db,
        "UPDATE public.service_action_authorizations SET status='denied',decision_source='human',
                  decided_at=now(),finished_at=now(),encrypted_arguments=NULL",
    )
    .await;
    assert!(matches!(
        review(&mut db, &encryption, &key).await,
        ReviewCheck::Verified(Review {
            status: ReviewStatus::Denied,
            ..
        })
    ));
    assert_eq!(
        execute(&mut db, &encryption, &key, REQUEST).await.unwrap(),
        ResultState::Unavailable
    );
    query("UPDATE public.service_action_authorizations SET status='approved', finished_at=NULL, encrypted_arguments=$1")
        .bind(sealed(&encryption, &args)).execute(&mut db).await.unwrap();
    assert!(matches!(
        review(&mut db, &encryption, &key).await,
        ReviewCheck::Verified(Review {
            status: ReviewStatus::Approved,
            ..
        })
    ));
    for (reject, restore) in [
        (
            "UPDATE public.assignments SET deleted_at=now()",
            "UPDATE public.assignments SET deleted_at=NULL",
        ),
        (
            "UPDATE public.agents SET authorization_version=1",
            "UPDATE public.agents SET authorization_version=0",
        ),
        (
            "UPDATE public.connection_function_state SET state='disabled'",
            "UPDATE public.connection_function_state SET state='ask'",
        ),
        (
            "UPDATE public.services SET description='different' WHERE id=9106",
            "UPDATE public.services SET description='' WHERE id=9106",
        ),
        (
            "UPDATE public.messenger_messages SET text='Create a task: Replace the appendix.'",
            "UPDATE public.messenger_messages SET text='Create a task: Inventory the synthetic lighthouse.'",
        ),
        (
            "UPDATE public.service_action_authorizations SET expires_at=now()-interval '1 second'",
            "UPDATE public.service_action_authorizations SET expires_at=now()+interval '10 minutes'",
        ),
        (
            "UPDATE public.service_action_authorizations SET decision_source='runtime_policy'",
            "UPDATE public.service_action_authorizations SET decision_source='human'",
        ),
    ] {
        sql(&mut db, reject).await;
        assert_eq!(
            execute(&mut db, &encryption, &key, REQUEST).await.unwrap(),
            ResultState::Unavailable,
            "{reject}"
        );
        if reject.contains("expires_at") {
            assert!(matches!(
                review(&mut db, &encryption, &key).await,
                ReviewCheck::Verified(Review {
                    status: ReviewStatus::Expired,
                    ..
                })
            ));
            assert_eq!(
                query_scalar::<_, String>(
                    "SELECT status FROM public.service_action_authorizations"
                )
                .fetch_one(&mut db)
                .await
                .unwrap(),
                "approved"
            );
        } else {
            assert_eq!(
                review(&mut db, &encryption, &key).await,
                ReviewCheck::Invalid
            );
        }
        counts(&mut db, 0).await;
        sql(&mut db, restore).await;
    }
    query("UPDATE public.conversation_rounds SET encrypted_checkpoint=$1")
        .bind(sealed(
            &encryption,
            &json!({"driver_code": "internal", "runtime_run_id": ROUND,
                            "status": "waiting_for_authorization", "data": {}}),
        ))
        .execute(&mut db)
        .await
        .unwrap();
    assert_eq!(
        review(&mut db, &encryption, &key).await,
        ReviewCheck::Invalid
    );
    assert_eq!(
        execute(&mut db, &encryption, &key, REQUEST).await.unwrap(),
        ResultState::Unavailable
    );
    query("UPDATE public.conversation_rounds SET encrypted_checkpoint=$1")
        .bind(checkpoint)
        .execute(&mut db)
        .await
        .unwrap();
    sql(&mut db, r#"
        CREATE FUNCTION public.reject_synthetic_settlement() RETURNS trigger LANGUAGE plpgsql
            AS $$ BEGIN RAISE EXCEPTION 'synthetic receipt failure'; END; $$;
        CREATE TRIGGER synthetic_settlement BEFORE UPDATE OF encrypted_receipt ON public.service_action_authorizations
            FOR EACH ROW EXECUTE FUNCTION public.reject_synthetic_settlement();
    "#).await;
    let error = execute(&mut db, &encryption, &key, REQUEST)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("synthetic receipt failure"));
    counts(&mut db, 0).await;
    assert!(
        query_scalar::<_, bool>("SELECT NOT effect_started FROM public.conversation_rounds")
            .fetch_one(&mut db)
            .await
            .unwrap()
    );
    sql(&mut db, "DROP TRIGGER synthetic_settlement ON public.service_action_authorizations; DROP FUNCTION public.reject_synthetic_settlement()").await;

    let mut competitor = settings
        .connect_for_write("synthetic-chat-task-second")
        .await
        .unwrap();
    let (first, second) = tokio::join!(
        execute(&mut db, &encryption, &key, REQUEST),
        execute(&mut competitor, &encryption, &key, REQUEST),
    );
    let receipt = match (first.unwrap(), second.unwrap()) {
        (ResultState::Settled(a), ResultState::Replayed(b))
        | (ResultState::Replayed(b), ResultState::Settled(a)) => {
            assert_eq!(a, b);
            a
        }
        other => panic!("expected exactly one settlement and one replay: {other:?}"),
    };
    counts(&mut db, 1).await;
    let task: Value = query_scalar(
        "SELECT to_jsonb(t) FROM public.tasks t JOIN public.conversation_task_links l
        ON l.task_id=t.id AND l.round_id=$1::text::uuid WHERE t.id=$2::text::uuid",
    )
    .bind(ROUND)
    .bind(&receipt.task_id)
    .fetch_one(&mut db)
    .await
    .unwrap();
    assert_eq!(task["agent_id"], 9104);
    assert_eq!(task["requester_user_id"], 9101);
    assert_eq!(task["objective"], OBJECTIVE);
    assert_eq!(task["objective_media_type"], "text/html");
    assert_eq!(task["status"], "CREATE");
    assert_eq!(task["auto_approve"], false);
    assert_eq!(task["data"]["messenger_message_id"], MESSAGE);
    assert_eq!(
        task["data"]["execution_scope"]["grants"],
        json!([{
            "target": format!("messenger://room/{ROOM}"), "capability": "messenger.send",
            "source_reference": format!("galaris://text/{ROUND}"), "requirement_key": "demand"
        }])
    );
    assert!(
        query_scalar::<_, bool>(
            "SELECT status='completed' AND encrypted_arguments IS NULL
        AND encrypted_receipt IS NOT NULL AND claimed_at IS NOT NULL AND finished_at IS NOT NULL
        FROM public.service_action_authorizations"
        )
        .fetch_one(&mut db)
        .await
        .unwrap()
    );
    assert_eq!(
        execute(&mut db, &encryption, &key, REQUEST).await.unwrap(),
        ResultState::Replayed(receipt)
    );
    sql(&mut db, "UPDATE public.assignments SET deleted_at=now()").await;
    assert_eq!(
        execute(&mut db, &encryption, &key, REQUEST).await.unwrap(),
        ResultState::Unavailable
    );
    counts(&mut db, 1).await;
}
