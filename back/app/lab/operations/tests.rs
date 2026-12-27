use super::*;
use sqlx::PgPool;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_lab_operations_recover_receipts_cancellation_and_uncertain_execution()
-> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let key =
        Encryption::from_master_key(Some("synthetic Lab operation master secret only"), false)?;
    let mut tx = pool.begin().await?;
    let (agent, user): (i32, i32) = sqlx::query_as(
        "WITH owner AS (INSERT INTO public.users(email,hashed_password,is_active)
            VALUES(gen_random_uuid()::text||'@example.test','synthetic',true) RETURNING id),
         title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','X') RETURNING id)
         INSERT INTO public.agents(user_id,title_id,code,first_name,last_name)
         SELECT owner.id,title.id,gen_random_uuid()::text,'Synthetic','Analyst'
         FROM owner CROSS JOIN title RETURNING id,user_id",
    )
    .fetch_one(&mut *tx)
    .await?;
    let frozen =
        json!({"action":"lab_dataset_generate","mechanism":"dispatcher","runtime":"internal"});
    let restricted: Uuid = sqlx::query_scalar(
        "INSERT INTO public.lab_operations(id,agent_id,input,status,authority,created_at,updated_at)
         VALUES(gen_random_uuid(),$1,$2,'queued',$3,now(),now()) RETURNING id",
    )
    .bind(agent)
    .bind(&frozen)
    .bind(json!({"requester_user_id":user,"messenger_origin":true}))
    .fetch_one(&mut *tx)
    .await?;
    assert!(claim(&mut tx, Some(restricted)).await?.is_none());
    let lease = Uuid::new_v4();
    sqlx::query(
        "UPDATE public.lab_operations SET status='running',lease_token=$2,
                 lease_expires_at=clock_timestamp()+interval '1 minute' WHERE id=$1",
    )
    .bind(restricted)
    .bind(lease)
    .execute(&mut *tx)
    .await?;
    assert!(!renew(&mut tx, restricted, Uuid::new_v4()).await?);
    assert!(renew(&mut tx, restricted, lease).await?);
    let extended: bool = sqlx::query_scalar(
        "SELECT lease_expires_at>clock_timestamp()+interval '20 minutes'
         FROM public.lab_operations WHERE id=$1",
    )
    .bind(restricted)
    .fetch_one(&mut *tx)
    .await?;
    assert!(extended);
    sqlx::query("UPDATE public.lab_operations SET status='cancelling' WHERE id=$1")
        .bind(restricted)
        .execute(&mut *tx)
        .await?;
    assert!(!renew(&mut tx, restricted, lease).await?);
    let future = Utc::now() + chrono::TimeDelta::minutes(5);
    for (checkpoint, expected) in [
        (json!({"execution":"started","deadline":future}), "running"),
        (json!({"execution":"started"}), "unknown"),
        (
            json!({"execution":"started","deadline":"2000-01-01T00:00:00+00:00"}),
            "unknown",
        ),
        (
            json!({"cancel_requested":true,"deadline":future}),
            "cancelling",
        ),
        (json!({"cancel_requested":true}), "cancelled"),
        (
            json!({"cancel_requested":true,"failure":"Synthetic failure"}),
            "error",
        ),
        (
            json!({"cancel_requested":true,"failure":"Superseded by receipt"}),
            "success",
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO public.lab_operations(id,agent_id,input,status,checkpoint,created_at,
              updated_at,lease_token,lease_expires_at)
            VALUES($1,$2,$3,'queued',$4,now(),now(),gen_random_uuid(),clock_timestamp()+interval '1 minute')")
            .bind(id).bind(agent).bind(&frozen).bind(&checkpoint).execute(&mut *tx).await?;
        assert!(claim(&mut tx, Some(id)).await?.is_none());
        sqlx::query("UPDATE public.lab_operations SET lease_expires_at=now()-interval '1 minute' WHERE id=$1")
            .bind(id).execute(&mut *tx).await?;
        let result = Uuid::new_v4();
        if expected == "success" {
            sqlx::query(
                "INSERT INTO public.lab_operation_results(id,operation_id,payload)
                 VALUES($1,$2,'{\"private\":\"synthetic\"}')",
            )
            .bind(result)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        }
        let mut row = claim(&mut tx, Some(id)).await?.unwrap();
        assert!(claim(&mut tx, Some(id)).await?.is_none());
        assert!(row.recover(&mut tx).await?);
        row.finish(&mut tx, &key).await?;
        let (status, output, error, released, settled): (
            String,
            Option<Value>,
            Option<Value>,
            bool,
            bool,
        ) = sqlx::query_as(
            "SELECT status,output,error,lease_token IS NULL AND lease_expires_at IS NULL,
                    authorization_settled FROM public.lab_operations WHERE id=$1",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(status, expected);
        assert!(released);
        assert_eq!(
            settled,
            matches!(expected, "success" | "cancelled" | "error")
        );
        if expected == "unknown" {
            assert_eq!(error.unwrap()["code"], "lab_execution_uncertain");
            assert!(claim(&mut tx, Some(id)).await?.is_none());
            sqlx::query(
                "INSERT INTO public.lab_operation_results(id,operation_id,payload)
                 VALUES($1,$2,'{}')",
            )
            .bind(result)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            let mut late = claim(&mut tx, Some(id)).await?.unwrap();
            assert!(late.recover(&mut tx).await?);
            assert_eq!(late.status, "success");
            late.finish(&mut tx, &key).await?;
            assert!(claim(&mut tx, Some(id)).await?.is_none());
        }
        if expected == "success" {
            assert_eq!(output, Some(json!({"result_id":result,"operation_id":id})));
            assert!(claim(&mut tx, Some(id)).await?.is_none());
            // A terminal receipt from the Python writer may still need the
            // original one-action permit settled after a restart.
            let permit = Uuid::new_v4();
            let mut payload = json!({"input":frozen});
            payload.sort_all_objects();
            let signature = hex::encode(
                key.authenticate(b"galaris-action-v1:", payload.to_string().as_bytes()),
            );
            sqlx::query("INSERT INTO public.service_action_authorizations
                (id,operation_key,agent_id,approver_user_id,source,capability_kind,capability_name,
                runtime,context_key,fingerprint,configuration_fingerprint,policy_source,mode,status,
                decision_source,policy_version,preview,claimed_at,dispatch_expected,dispatch_claimed_at,
                deferred_payload_fingerprint)
                VALUES($1,$2,$3,$4,'mcp','tool','lab_dataset_generate','internal','principal:1',
                    $2,$2,'software','ask','executing','human',0,'Synthetic',now(),true,now(),$5)")
                .bind(permit).bind(permit.to_string()).bind(agent).bind(user).bind(signature).execute(&mut *tx).await?;
            sqlx::query("UPDATE public.lab_operations SET dispatch=$2,authorization_settled=false WHERE id=$1")
                .bind(id).bind(json!({"input":frozen,"authorization_permit":permit})).execute(&mut *tx).await?;
            let mut saved = claim(&mut tx, Some(id)).await?.unwrap();
            assert!(saved.recover(&mut tx).await?);
            saved.finish(&mut tx, &key).await?;
            assert!(claim(&mut tx, Some(id)).await?.is_none());
            assert!(
                sqlx::query_scalar::<_, bool>(
                    "SELECT status='completed' AND encrypted_receipt IS NOT NULL
                  FROM public.service_action_authorizations WHERE id=$1"
                )
                .bind(permit)
                .fetch_one(&mut *tx)
                .await?
            );
        }
    }
    tx.rollback().await?;
    Ok(())
}
