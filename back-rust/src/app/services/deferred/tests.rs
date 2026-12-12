use super::*;
use serde_json::json;
use sqlx::PgPool;

#[test]
fn deferred_configuration_and_payload_use_compact_utf8_canonical_material() {
    let source = json!({"z":["é",42],"a":{"last":false,"first":"🎵"}});
    assert_eq!(
        canonical(&source).unwrap(),
        r#"{"a":{"first":"🎵","last":false},"z":["é",42]}"#
    );
}

#[tokio::test]
#[ignore = "requires a synchronized disposable PostgreSQL database"]
async fn postgres_deferred_permit_locking_rejects_rewrites_revocation_and_double_dispatch() {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rust_test"
    );
    let encryption =
        Encryption::from_master_key(Some("synthetic permit master passphrase 01"), false).unwrap();
    let mut tx = pool.begin().await.unwrap();
    let marker = Uuid::new_v4();
    let manager: i32 = sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active)
        VALUES($1,'synthetic',true) RETURNING id",
    )
    .bind(format!("{marker}@example.invalid"))
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let title: i32 =
        sqlx::query_scalar("INSERT INTO public.titles(label,gender) VALUES($1,'M') RETURNING id")
            .bind(format!("Synthetic {marker}"))
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    let agent: i32 = sqlx::query_scalar(
        "INSERT INTO public.agents(user_id,title_id,first_name,last_name,code)
        VALUES($1,$2,'Synthetic','Agent',$3) RETURNING id",
    )
    .bind(manager)
    .bind(title)
    .bind(marker.to_string())
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let service_code = format!("synthetic-media-{marker}");
    let service: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema)
        VALUES($1,'Synthetic multimedia','','{}') RETURNING id",
    )
    .bind(&service_code)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections(service_id,agent_id,active)
        VALUES($1,$2,true) RETURNING id",
    )
    .bind(service)
    .bind(agent)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let permit = Uuid::new_v4();
    let context_id = format!("principal:{marker}");
    let configuration =
        json!({"test_protocol":{"revision":"1"},"context_snapshot":{"owner":manager}});
    sqlx::query("INSERT INTO public.service_action_authorizations(id,operation_key,agent_id,approver_user_id,service_id,connection_id,
        source, capability_kind,capability_name,runtime,context_key,fingerprint,configuration_fingerprint,policy_source,
        mode,status,decision_source,policy_version,preview,claimed_at,expires_at)
        VALUES($1,$2,$3,$4,$5,$6,'mcp','tool','sound_generate','internal',$7,$2,$8,'software','ask',
        'executing','human',0,'Synthetic approved sound',now(),now()+interval '10 minutes')")
        .bind(permit).bind(marker.to_string()).bind(agent).bind(manager).bind(service).bind(connection)
        .bind(&context_id).bind(fingerprint(&encryption,&configuration).unwrap()).execute(&mut *tx).await.unwrap();
    let context = Context {
        runtime: "internal",
        context_key: &context_id,
        runtime_grant: None,
        configuration: &configuration,
    };
    let scope = Scope {
        agent,
        context: &context,
        function: Function {
            service: &service_code,
            name: "sound_generate",
            default_mode: "ask",
        },
    };
    let payload = json!({"input":{"operation":"sound_generate","destination":"file://"}});
    let unsafe_payload =
        json!({"input":{"operation":"sound_generate","destination":"other://folder/"}});
    assert!(matches!(
        check_in(
            &mut tx,
            &encryption,
            permit,
            scope,
            &payload,
            Phase::Dispatch
        )
        .await,
        Err(Error::Closed)
    ));
    check_in(&mut tx, &encryption, permit, scope, &payload, Phase::Bind)
        .await
        .unwrap();
    // A prepared permit cannot be consumed by an observation before dispatch.
    reconcile_dispatch_in(
        &mut tx,
        Some(&encryption),
        permit,
        agent,
        &json!({"status":"success"}),
        Outcome::Completed,
    )
    .await
    .unwrap();
    assert!(matches!(
        check_in(&mut tx, &encryption, permit, scope, &payload, Phase::Bind).await,
        Err(Error::Closed)
    ));
    assert!(matches!(
        check_in(
            &mut tx,
            &encryption,
            permit,
            scope,
            &unsafe_payload,
            Phase::Dispatch
        )
        .await,
        Err(Error::Closed)
    ));
    let changed_config = Context {
        configuration: &json!({"different":true}),
        ..context
    };
    assert!(matches!(
        check_in(
            &mut tx,
            &encryption,
            permit,
            Scope {
                context: &changed_config,
                ..scope
            },
            &payload,
            Phase::Dispatch
        )
        .await,
        Err(Error::Closed)
    ));
    assert!(matches!(
        check_in(
            &mut tx,
            &encryption,
            permit,
            scope,
            &payload,
            Phase::Continue
        )
        .await,
        Err(Error::Closed)
    ));
    tx.commit().await.unwrap();
    // Two workers race on separate connections. Exactly one can claim.
    let claim = || async {
        let mut tx = pool.begin().await.unwrap();
        let claimed = check_in(
            &mut tx,
            &encryption,
            permit,
            scope,
            &payload,
            Phase::Dispatch,
        )
        .await;
        tx.commit().await.unwrap();
        claimed
    };
    let (a, b) = tokio::join!(claim(), claim());
    assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);
    let mut tx = pool.begin().await.unwrap();
    check_in(
        &mut tx,
        &encryption,
        permit,
        scope,
        &payload,
        Phase::Continue,
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE public.agents SET authorization_version=authorization_version+1 WHERE id=$1",
    )
    .bind(agent)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(matches!(
        check_in(
            &mut tx,
            &encryption,
            permit,
            scope,
            &payload,
            Phase::Continue
        )
        .await,
        Err(Error::Closed)
    ));
    let receipt = json!({"generation_id":Uuid::new_v4(),"status":"success"});
    // A callback for another agent cannot prevent the legitimate completion.
    reconcile_dispatch_in(
        &mut tx,
        Some(&encryption),
        permit,
        -1,
        &json!({"status":"error"}),
        Outcome::Failed,
    )
    .await
    .unwrap();
    assert!(matches!(
        finish_in(
            &mut tx,
            &encryption,
            permit,
            scope,
            &unsafe_payload,
            &receipt,
            Outcome::Completed
        )
        .await,
        Err(Error::Closed)
    ));
    finish_in(
        &mut tx,
        &encryption,
        permit,
        scope,
        &payload,
        &receipt,
        Outcome::Completed,
    )
    .await
    .unwrap();
    finish_in(
        &mut tx,
        &encryption,
        permit,
        scope,
        &payload,
        &receipt,
        Outcome::Completed,
    )
    .await
    .unwrap();
    assert!(matches!(
        finish_in(
            &mut tx,
            &encryption,
            permit,
            scope,
            &payload,
            &receipt,
            Outcome::Failed
        )
        .await,
        Err(Error::Closed)
    ));
    let (status, cipher): (String, String) = sqlx::query_as(
        "SELECT status,encrypted_receipt FROM public.service_action_authorizations WHERE id=$1",
    )
    .bind(permit)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(status, "completed");
    assert_eq!(
        serde_json::from_str::<Value>(&encryption.decrypt(&cipher).unwrap()).unwrap(),
        receipt
    );
    tx.commit().await.unwrap();
}
