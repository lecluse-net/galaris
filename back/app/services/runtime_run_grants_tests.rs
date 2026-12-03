use super::*;
use galaris_database::{Acquire, Settings, query_scalar};

// Synthetic known-answer values produced by the Python EncryptionService and
// Services fingerprint() in the local qualification image, with no network.
const MASTER: &str = "synthetic-runtime-grant-parity-key-not-a-secret";
const GRANT: &str = "10000000-0000-4000-8000-000000000001";
const TASK: &str = "10000000-0000-4000-8000-000000000002";
const RUN: &str = "10000000-0000-4000-8000-000000000004";
const ATTEMPT: &str = "10000000-0000-4000-8000-000000000005";
const ASSIGNMENT: &str = "10000000-0000-4000-8000-000000000006";
const OTHER: &str = "10000000-0000-4000-8000-000000000007";
const LEASE: &str = "10000000-0000-4000-8000-000000000008";
const OBJECTIVE: &str = "Lire une tâche 🧪\nExacte.";
const ACTOR: &str = "ece86d9524ed3e0f88b9c8fafd4c9eadd49bcb4c7dce362289bcaf4fbfd702a8";
const CREDENTIAL_HASH: &str = "887ec28fa73745cdd6c66a08c2bcdabbe73f190890d6ce83db563673dbb85030";
const CONTEXT_HASH: &str = "16ddd0f0ff461209eb21dfc8b8e06bc242a87a3ad36c9db6ecf8030dc648b438";
const SEALED: &str = concat!(
    "gAAAAABrEb3puVpQ-KtJygdkLYedz-4A1gsJKLEHFgZtx5Xt181TQlejiz0b7XTJXEBuBLNqdXwXs",
    "XbR7ya_h6p5P8GZ9zoTbFxmCJDwYeViLcV2T1YBL3jcCwCoVd5r1cUrKT3zbn0n7sDkOg0sAWr8",
    "oLgmU3myatug-rTxQcF4ImF1ZI7_7utbyvJdQoD4QCTHtToLHB9it5TACqtq9te2hLtmyyoBEn-hb0d",
    "Pc8qSXGe01d11n_s6ESj1F-1hPCKakMSGEr6Qoo8jw13UJsFxcPcOXoYF-KmHiTfLsWirj01NY9idrvy",
    "mx_jUsOZiAKP4hicYPhBSHabQIDqfCxWmtHf_xFx3Jg==",
);

fn keys() -> (ParameterEncryption, FingerprintKey) {
    (
        ParameterEncryption::new(MASTER).unwrap(),
        FingerprintKey::from_master(MASTER).unwrap(),
    )
}

#[test]
fn legacy_double_fernet_and_canonical_fingerprints_match() {
    let (encryption, key) = keys();
    assert!(matches_credential(&encryption, &key, SEALED, GRANT, ACTOR, CREDENTIAL_HASH).unwrap());
    assert!(!matches_credential(&encryption, &key, SEALED, OTHER, ACTOR, CREDENTIAL_HASH).unwrap());
    assert!(!matches_credential(&encryption, &key, SEALED, GRANT, ACTOR, CONTEXT_HASH).unwrap());
    assert_eq!(
        key.fingerprint_json(&json!({
            "configuration": {}, "context": {"effort":"standard","objective":OBJECTIVE,"task_id":TASK}
        }))
        .unwrap(),
        CONTEXT_HASH
    );
}

async fn seed(db: &mut PgConnection, runtime: &str, setting: &str) -> i32 {
    let owner: i32 = query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active)
         VALUES ('runtime-run-grant-' || gen_random_uuid()::text || '@example.test','invalid',true)
         RETURNING id",
    )
    .fetch_one(&mut *db)
    .await
    .unwrap();
    let title: i32 = query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES ('Synthetic','X') RETURNING id",
    )
    .fetch_one(&mut *db)
    .await
    .unwrap();
    let agent: i32 = query_scalar(
        "INSERT INTO public.agents(user_id,title_id,code,first_name,last_name,agent_driver)
         VALUES ($1,$2,'runtime-run-grant-' || substr(gen_random_uuid()::text,1,16),
                 'Synthetic','Agent','openai_messages') RETURNING id",
    )
    .bind(owner)
    .bind(title)
    .fetch_one(&mut *db)
    .await
    .unwrap();
    let token: i32 = query_scalar(
        "INSERT INTO public.agent_mcp_tokens(agent_id,token_encrypted,token_hash,enabled,hidden)
         VALUES ($1,'not-a-credential',gen_random_uuid()::text,true,true) RETURNING id",
    )
    .bind(agent)
    .fetch_one(&mut *db)
    .await
    .unwrap();
    query(
        "INSERT INTO public.agent_harnesses(id,agent_id,provider_code,lifecycle_status,revision)
         VALUES ($1::text::uuid,$2,$3,'ready',7)",
    )
    .bind(ASSIGNMENT)
    .bind(agent)
    .bind(runtime)
    .execute(&mut *db)
    .await
    .unwrap();
    query(
        "INSERT INTO public.params(name,value) VALUES ($1,$2)
         ON CONFLICT(name) DO UPDATE SET value=excluded.value",
    )
    .bind(setting)
    .bind("\t YeS \n")
    .execute(&mut *db)
    .await
    .unwrap();
    let target_ref = format!("harness:{ASSIGNMENT}");
    let trace = json!({
        "schema_version": "galaris.agent-run-identity/v1",
        "task_id": TASK, "attempt_id": ATTEMPT, "request_run_id": RUN,
        "driver_code": "openai_messages", "transport": "chat_completions",
        "provider_code": runtime, "target_ref": target_ref, "target_revision": "7",
    });
    let checkpoint = json!({
        "schema_version": 1, "request_run_id": RUN, "driver_code": "openai_messages",
        "runtime_run_id": ACTOR, "status": "waiting_for_authorization", "result": null,
        "data": {"version":1,"run_context":SEALED,"cursor":{"messages":2,"text":17}}
    });
    query(
        "INSERT INTO public.tasks(id,agent_id,label,objective,status,paused,ai,cost,data)
         VALUES ($1::text::uuid,$2,'Synthetic managed Task',$3,'EXEC',true,true,0,$4::text::jsonb)",
    )
    .bind(TASK)
    .bind(agent)
    .bind(OBJECTIVE)
    .bind(json!({"_agent_run_identity": trace, "_agent_run_checkpoint": checkpoint}).to_string())
    .execute(&mut *db)
    .await
    .unwrap();
    query(
        "INSERT INTO public.task_attempts(id,task_id,attempt_number,phase,status,worker_id,
                                          lease_token,finished_at,data)
         VALUES ($1::text::uuid,$2::text::uuid,1,'EXEC','WAITING_APPROVAL','synthetic-worker',
                 $3::text::uuid,clock_timestamp(),$4::text::jsonb)",
    )
    .bind(ATTEMPT)
    .bind(TASK)
    .bind(LEASE)
    .bind(json!({"agent_run":trace, "agent_checkpoint":checkpoint}).to_string())
    .execute(&mut *db)
    .await
    .unwrap();
    query(
        "INSERT INTO public.runtime_run_grants(id,agent_id,token_id,credential_hash,actor_key,
            context_fingerprint,runtime,context_key,run_key,attempt_key,target_ref,target_revision)
         VALUES ($1::text::uuid,$2,$3,$4,$5,$6,$7,$8,$9::text::uuid,$10::text::uuid,$11,'7')",
    )
    .bind(GRANT)
    .bind(agent)
    .bind(token)
    .bind(CREDENTIAL_HASH)
    .bind(ACTOR)
    .bind(CONTEXT_HASH)
    .bind(runtime)
    .bind(format!("task:{TASK}"))
    .bind(RUN)
    .bind(ATTEMPT)
    .bind(target_ref)
    .execute(db)
    .await
    .unwrap();
    agent
}

#[tokio::test]
#[ignore = "requires isolated Atlas-converged PostgreSQL database galaris_runtime_run_grant_probe"]
async fn exact_managed_actor_uses_the_historical_postgres_authority() {
    assert_eq!(std::env::var("APP_ENV").as_deref(), Ok("test"));
    let settings = Settings::from_environment().unwrap();
    let mut db = settings
        .connect_for_write("runtime_run_grant_probe")
        .await
        .unwrap();
    let database: String = query_scalar("SELECT current_database()")
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert_eq!(database, "galaris_runtime_run_grant_probe");
    let (encryption, key) = keys();
    for (runtime, setting) in [
        ("codex", "harness.codex.enabled"),
        ("deepseek_harness", "harness.deepseek.enabled"),
    ] {
        let mut tx = db.begin().await.unwrap();
        let agent_id = seed(&mut tx, runtime, setting).await;
        let scope = || RecordedTaskRun {
            agent_id,
            task_id: TASK,
            attempt_id: ATTEMPT,
            run_id: RUN,
        };
        let identity = read_recorded_task_actor(&mut tx, &encryption, &key, &scope())
            .await
            .unwrap()
            .expect("historical parked actor");
        assert_eq!(identity.grant_id, GRANT);
        assert_eq!(identity.actor_key, ACTOR);
        assert_eq!(identity.provider, runtime);
        assert_eq!(identity.target_ref, format!("harness:{ASSIGNMENT}"));
        assert_eq!(identity.target_revision, "7");
        for foreign in [
            RecordedTaskRun {
                agent_id: agent_id + 1,
                ..scope()
            },
            RecordedTaskRun {
                task_id: OTHER,
                ..scope()
            },
            RecordedTaskRun {
                attempt_id: OTHER,
                ..scope()
            },
            RecordedTaskRun {
                run_id: OTHER,
                ..scope()
            },
            RecordedTaskRun {
                run_id: "not-an-id",
                ..scope()
            },
        ] {
            assert!(
                read_recorded_task_actor(&mut tx, &encryption, &key, &foreign)
                    .await
                    .unwrap()
                    .is_none()
            );
        }

        for (case, sql, id) in [
            (
                "objective",
                "UPDATE public.tasks SET objective='changed' WHERE id=$1::text::uuid",
                TASK,
            ),
            (
                "effort",
                "UPDATE public.tasks SET effort='high' WHERE id=$1::text::uuid",
                TASK,
            ),
            (
                "cancellation",
                "UPDATE public.tasks SET cancel_requested=true WHERE id=$1::text::uuid",
                TASK,
            ),
            (
                "terminal",
                "UPDATE public.tasks SET status='SUCCESS' WHERE id=$1::text::uuid",
                TASK,
            ),
            (
                "checkpoint drift",
                "UPDATE public.tasks SET data=data-'_agent_run_checkpoint' WHERE id=$1::text::uuid",
                TASK,
            ),
            (
                "attempt drift",
                "UPDATE public.task_attempts SET data=data-'agent_run' WHERE id=$1::text::uuid",
                ATTEMPT,
            ),
            (
                "revoked",
                "UPDATE public.runtime_run_grants SET active=false WHERE id=$1::text::uuid",
                GRANT,
            ),
            (
                "expired",
                "UPDATE public.runtime_run_grants SET expires_at=now()-interval '1 minute' WHERE id=$1::text::uuid",
                GRANT,
            ),
            (
                "credential hash mismatch",
                "UPDATE public.runtime_run_grants SET credential_hash=repeat('0',64) WHERE id=$1::text::uuid",
                GRANT,
            ),
            (
                "hidden token disabled",
                "UPDATE public.agent_mcp_tokens SET enabled=false WHERE id=(SELECT token_id FROM public.runtime_run_grants WHERE id=$1::text::uuid)",
                GRANT,
            ),
            (
                "visible token",
                "UPDATE public.agent_mcp_tokens SET hidden=false WHERE id=(SELECT token_id FROM public.runtime_run_grants WHERE id=$1::text::uuid)",
                GRANT,
            ),
            (
                "assignment revision",
                "UPDATE public.agent_harnesses SET revision=revision+1 WHERE id=$1::text::uuid",
                ASSIGNMENT,
            ),
            (
                "assignment readiness",
                "UPDATE public.agent_harnesses SET lifecycle_status='absent' WHERE id=$1::text::uuid",
                ASSIGNMENT,
            ),
            (
                "embedded assignment",
                "UPDATE public.agent_harnesses SET provider_metadata='{\"target_internal\":true}' WHERE id=$1::text::uuid",
                ASSIGNMENT,
            ),
            (
                "bridge disabled",
                "UPDATE public.params SET value='false' WHERE name=$1",
                setting,
            ),
        ] {
            let mut changed = tx.begin().await.unwrap();
            assert_eq!(
                query(sql)
                    .bind(id)
                    .execute(&mut *changed)
                    .await
                    .unwrap()
                    .rows_affected(),
                1
            );
            assert!(
                read_recorded_task_actor(&mut changed, &encryption, &key, &scope())
                    .await
                    .unwrap()
                    .is_none(),
                "expected no identity after {case}"
            );
            changed.rollback().await.unwrap();
        }
        assert!(
            read_recorded_task_actor(&mut tx, &encryption, &key, &scope())
                .await
                .unwrap()
                .is_some()
        );
        tx.rollback().await.unwrap();
    }
}
