use super::*;
use crate::core::{database, settings::Settings};

struct Fixture {
    pool: PgPool,
    user: i32,
    role: i32,
    agent: i32,
    key: Encryption,
}

impl Fixture {
    async fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let settings = Settings::from_env()?;
        assert_eq!(settings.app_env, "test");
        assert_eq!(settings.database.name, "rust_test");
        let pool = database::pool(&settings.database);
        let key =
            Encryption::from_master_key(Some("synthetic lease recovery passphrase 01"), false)
                .unwrap();
        let code = format!("lease-{}", Uuid::new_v4().simple());
        let (user,role,agent)=sqlx::query_as::<_,(i32,i32,i32)>(
            "WITH usr AS (INSERT INTO public.users(email,hashed_password,is_active)
             VALUES($1,'synthetic',true) RETURNING id),
             title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id),
             role AS (INSERT INTO public.roles(code) VALUES($2) RETURNING id),
             assignment AS (INSERT INTO public.assignments(user_id,role_id,is_default)
                 SELECT usr.id,role.id,true FROM usr,role),
             granted AS (INSERT INTO public.role_privileges(role_id,privilege_id)
                 SELECT role.id,p.id FROM role,public.privileges p WHERE p.code='WORK_EDIT'),
             agent AS (INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
                 SELECT $2,usr.id,title.id,'Ada','Field' FROM usr,title RETURNING id)
             SELECT usr.id,role.id,agent.id FROM usr,role,agent"
        ).bind(format!("{code}@example.invalid")).bind(&code).fetch_one(&pool).await?;
        Ok(Self {
            pool,
            user,
            role,
            agent,
            key,
        })
    }

    async fn seed(&self, leased: bool) -> Result<Uuid, sqlx::Error> {
        self.seed_phase(leased, false).await
    }

    async fn seed_phase(&self, leased: bool, routing: bool) -> Result<Uuid, sqlx::Error> {
        let id = Uuid::new_v4();
        let objective = "<p>Count the flowers</p>";
        let mut tx = self.pool.begin().await?;
        sqlx::query("INSERT INTO public.work
             (id,label,agent_id,requester_user_id,created_by,updated_by,ai,cost,objective,objective_media_type,
             forced_route,forced_effort,data,lifecycle_timing)
             VALUES ($1,'Lease',$2,$3,$3,$3,false,0,$4,'text/html','EXEC','standard',$5,$6)")
            .bind(id).bind(self.agent).bind(self.user).bind(objective)
            .bind(json!({"language":"en","_original_demand":objective,"execution_scope":native_create::draft_scope(id,objective,1)}))
            .bind(json!({"state":"queue","phase":"CREATE"})).execute(&mut *tx).await?;
        coexist::remember(&mut tx, id, self.user, Some(self.role), Some(&self.key)).await?;
        if routing {
            sqlx::query("WITH claimed AS (UPDATE public.work SET lease_token=gen_random_uuid(),
                lease_owner='synthetic:41:abcdef01',lease_expires_at=now()-interval '1 minute',
                forced_route=NULL,forced_effort=NULL,attempt_count=1 WHERE id=$1 RETURNING *)
                INSERT INTO public.work_attempts(id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
                SELECT gen_random_uuid(),id,1,'CREATE','CLAIMED',lease_owner,lease_token,$2 FROM claimed")
                .bind(id).bind(json!({"base_cost":0.0,"priority":0})).execute(&mut *tx).await?;
            tx.commit().await?;
            return Ok(id);
        }
        let lease = leased.then(Uuid::new_v4);
        let dispatch = json!({"success":true,"driver_code":"internal","decision_inference":null,"contact_infos":[],
            "decision":{"route":"EXEC","effort":"standard","organization":"direct","clarification_questions":[]},
            "prompt":"","tools_used":[],"messages":[],"cost":0});
        sqlx::query("UPDATE public.work SET status='EXEC',dispatch_result=$2,
            lease_token=$3,lease_owner=CASE WHEN $3::uuid IS NOT NULL THEN 'synthetic:41:abcdef01' END,
            lease_expires_at=CASE WHEN $3 IS NOT NULL THEN now()-interval '1 minute' END,
            attempt_count=CASE WHEN $3 IS NOT NULL THEN 2 ELSE 1 END WHERE id=$1")
            .bind(id).bind(dispatch).bind(lease).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO public.work_attempts(id,work_id,attempt_number,phase,status,worker_id,lease_token,finished_at,data)
          VALUES(gen_random_uuid(),$1,1,'CREATE','SUCCESS','synthetic:41:abcdef01',gen_random_uuid(),now(),$2)")
            .bind(id).bind(json!({"base_cost":0.0,"priority":0})).execute(&mut *tx).await?;
        if let Some(token) = lease {
            sqlx::query("INSERT INTO public.work_attempts(id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
              VALUES(gen_random_uuid(),$1,2,'DISPATCH','CLAIMED','synthetic:41:abcdef01',$2,$3)")
                .bind(id).bind(token).bind(json!({"base_cost":0.0,"priority":0})).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(id)
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_work_legacy_recovery_preserves_unconfirmed_effects_without_replay()
-> Result<(), Box<dyn std::error::Error>> {
    let f = Fixture::new().await?;
    let identity = json!({"_agent_run_identity":{"request_run_id":Uuid::new_v4(),"driver_code":"remote"}});
    let result = json!({"success":false,"tools_used":["external_write"],"result":"Partial"});
    let checkpoint = |journal: Value| json!({"_agent_run_checkpoint":{
        "driver_code":"internal","runtime_run_id":Uuid::new_v4(),"status":"interrupted","data":journal
    }});
    let write = json!({"tool_name":"file_create","effect_policy":"non_idempotent",
        "operation_id":Uuid::new_v4(),"status":"outcome_unknown","mcp_receipt":true});
    for (data, execution, close) in [
        (identity.clone(), Value::Null, true),
        (json!({}), result.clone(), true),
        (json!({"_delivery_receipt":{"status":"started"}}), Value::Null, true),
        (json!({}), json!({"tools_used":["thinking","approval","budget_guard","final_result"]}), false),
        (json!({"_agent_run_checkpoint":{"status":"interrupted"}}), result.clone(), false),
        (checkpoint(json!({"version":5,"resume_safe":true,"effects":[write]})), Value::Null, true),
        (checkpoint(json!({"version":5,"resume_reconcilable":true,"effects":[write]})), result.clone(), false),
        (checkpoint(json!({"version":5,"resume_reconcilable":true,"effects":[write,
            {"tool_name":"other","status":"started"}]})), Value::Null, true),
        (checkpoint(json!({"version":2,"resume_safe":true})), result.clone(), false),
        (checkpoint(json!({"version":6,"effects":[write]})), result.clone(), false),
        (json!({"workflow_operation":{"id":"fixture"}}), result.clone(), false),
    ] {
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO public.work(id,label,agent_id,status,ai,cost,data,execution_result)
            VALUES($1,'Interrupted Work',$2,'EXEC',true,1.25,$3,$4)")
            .bind(id).bind(f.agent).bind(&data).bind(&execution).execute(&f.pool).await?;
        if close {
            for guard in ["paused=true", "deleted_at=now()", "lease_owner='rust-task-text'",
                "cancel_requested=true", "lease_token=gen_random_uuid()"] {
                sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE public.work SET {guard} WHERE id=$1")))
                    .bind(id).execute(&f.pool).await?;
                assert!(!recover(&f.pool,id,None).await?, "{guard}");
                sqlx::query("UPDATE public.work SET paused=false,deleted_at=NULL,lease_owner=NULL,
                    cancel_requested=false,lease_token=NULL WHERE id=$1").bind(id).execute(&f.pool).await?;
            }
        }
        let (a,b) = tokio::try_join!(recover(&f.pool,id,None),recover(&f.pool,id,None))?;
        assert_eq!(usize::from(a)+usize::from(b),usize::from(close));
        assert!(sqlx::query_scalar::<_,bool>("SELECT data=$2 AND execution_result=$3 AND cost=1.25
            AND next_attempt_at IS NULL AND attempt_count=0 AND lease_token IS NULL
            AND CASE WHEN $4 THEN status='ERROR' AND last_error=feedback AND last_error IS NOT NULL
                     ELSE status='EXEC' AND last_error IS NULL END
            FROM public.work WHERE id=$1")
            .bind(id).bind(data).bind(execution).bind(close).fetch_one(&f.pool).await?);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_work_legacy_recovery_only_requeues_signed_pre_admission_claims()
-> Result<(), Box<dyn std::error::Error>> {
    let f = Fixture::new().await?;
    let pool = &f.pool;
    let key = Some(&f.key);
    let routing = f.seed_phase(true, true).await?;
    assert!(recover(pool, routing, key).await?);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT w.status='CREATE' AND w.dispatch_result IS NULL
        AND w.next_attempt_at IS NOT NULL AND a.phase='CREATE' AND a.status='RETRY'
        FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id WHERE w.id=$1"
        )
        .bind(routing)
        .fetch_one(pool)
        .await?
    );
    let expired = f.seed(true).await?;
    let (a, b) = tokio::try_join!(recover(pool, expired, key), recover(pool, expired, key))?;
    assert_ne!(a, b);
    let (status,retry,attempts)=sqlx::query_as::<_,(String,bool,i64)>(
        "SELECT w.status::text,w.lease_token IS NULL AND w.lease_owner IS NULL AND w.lease_expires_at IS NULL
          AND w.consecutive_failures=1 AND w.next_attempt_at IS NOT NULL
          AND a.status='RETRY' AND a.retryable AND a.finished_at IS NOT NULL AND a.data#>>'{harness_failure,code}'='timeout',
          (SELECT count(*) FROM public.work_attempts WHERE work_id=w.id)
         FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=2 WHERE w.id=$1"
    ).bind(expired).fetch_one(pool).await?;
    assert_eq!((status, retry, attempts), ("DISPATCH".into(), true, 2));
    let orphan = f.seed(false).await?;
    let mut owner = pool.begin().await?;
    sqlx::query("SELECT id FROM public.work WHERE id=$1 FOR UPDATE")
        .bind(orphan)
        .fetch_one(&mut *owner)
        .await?;
    assert!(!tokio::time::timeout(Duration::from_secs(5), recover(pool, orphan, key)).await??);
    owner.rollback().await?;

    // Hold the first connection outside the pool. A refusal must have released
    // the Work lock before a second worker tries to claim it with a valid key.
    let release = CancellationToken::new();
    let gate = release.clone();
    let first = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .after_release(move |_, _| {
            let gate = gate.clone();
            Box::pin(async move {
                gate.cancelled().await;
                Ok(true)
            })
        })
        .connect_lazy_with((*pool.connect_options()).clone());
    assert!(!recover(&first, orphan, None).await?);
    let reclaimed = tokio::time::timeout(Duration::from_secs(5), recover(pool, orphan, key)).await;
    release.cancel();
    first.close().await;
    assert!(reclaimed??);
    assert!(!recover(pool, orphan, key).await?);
    let uncertain = f.seed(true).await?;
    for set in [
        "data=data||'{\"_agent_run_identity\":{}}'",
        "data=data||'{\"_delivery_receipt\":{\"status\":\"started\"}}'",
        "data=data||'{\"_agent_run_checkpoint\":{}}'",
        "data=data-'native_initial'",
        "paused=true",
        "cancel_requested=true",
        "lease_owner='rust-task-text'",
        "lease_expires_at=now()+interval '10 minutes'",
    ] {
        let saved = sqlx::query_scalar::<_, Value>("SELECT data FROM public.work WHERE id=$1")
            .bind(uncertain)
            .fetch_one(pool)
            .await?;
        sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE public.work SET {set} WHERE id=$1")))
            .bind(uncertain)
            .execute(pool)
            .await?;
        assert!(!recover(pool, uncertain, key).await?, "{set}");
        sqlx::query("UPDATE public.work SET data=$2,paused=false,cancel_requested=false,
            lease_owner='synthetic:41:abcdef01',lease_expires_at=now()-interval '1 minute' WHERE id=$1")
            .bind(uncertain).bind(saved).execute(pool).await?;
    }
    sqlx::query(
        "INSERT INTO public.service_work_mcp_receipts(id,work_id,agent_id,operation_uuid,tool_name)
      VALUES(gen_random_uuid(),$1,$2,gen_random_uuid(),'file_create')",
    )
    .bind(uncertain)
    .bind(f.agent)
    .execute(pool)
    .await?;
    assert!(!recover(pool, uncertain, key).await?);
    let denied = f.seed(true).await?;
    sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
        .bind(f.role)
        .execute(pool)
        .await?;
    assert!(!recover(pool, denied, key).await?);
    let completed = f.seed(true).await?;
    sqlx::query("UPDATE public.work SET status='SUCCESS',data='{}',feedback='Complete',cost=1.5 WHERE id=$1")
        .bind(completed).execute(pool).await?;
    assert!(recover(pool, completed, None).await?);
    assert!(!recover(pool, completed, None).await?);
    assert!(sqlx::query_scalar::<_,bool>("SELECT w.status='SUCCESS' AND a.status='SUCCESS'
        AND a.cost=1.5 AND w.feedback='Complete' AND w.lease_token IS NULL AND w.next_attempt_at IS NULL
        FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id AND a.attempt_number=2 WHERE w.id=$1")
        .bind(completed).fetch_one(pool).await?);
    for (paused, reasons, status) in [
        (false, json!([]), "SUCCESS"),
        (true, json!(["user"]), "SUCCESS"),
        (true, json!(["child"]), "WAITING_CHILDREN"),
        (true, json!(["await","approval"]), "WAITING_APPROVAL"),
    ] {
        let id = f.seed(true).await?;
        let result = json!({"success":true,"result":"Already committed","tools_used":["file_create"]});
        sqlx::query("UPDATE public.work SET status='SUCCESS',execution_result=$2,cost=1.25,
            paused=$3,cancel_requested=true,data=jsonb_build_object('pause_reasons',$4::jsonb),
            last_error='Previous failure',consecutive_failures=1 WHERE id=$1")
            .bind(id).bind(&result).bind(paused).bind(&reasons).execute(pool).await?;
        sqlx::query("UPDATE public.work_attempts SET data=data||$2 WHERE work_id=$1 AND attempt_number=2")
            .bind(id).bind(json!({"base_cost":0.25})).execute(pool).await?;
        let (a,b) = tokio::try_join!(recover(pool,id,None),recover(pool,id,None))?;
        assert_ne!(a,b);
        assert!(sqlx::query_scalar::<_,bool>("SELECT w.status='SUCCESS' AND w.execution_result=$2
            AND w.paused=$3 AND NOT w.cancel_requested AND w.lease_token IS NULL
            AND w.lease_expires_at IS NULL AND w.lease_owner IS NULL AND w.next_attempt_at IS NULL
            AND w.consecutive_failures=0 AND w.last_error IS NULL AND w.cost=1.25
            AND a.status=$4 AND a.cost=1 AND a.finished_at IS NOT NULL AND NOT a.retryable
            AND ($4='SUCCESS' OR a.data->'pause_reasons'=$5)
            AND (SELECT count(*) FROM public.work_attempts WHERE work_id=w.id)=2
            FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id
            WHERE w.id=$1 AND a.attempt_number=2")
            .bind(id).bind(result).bind(paused).bind(status).bind(reasons).fetch_one(pool).await?);
    }
    Ok(())
}
