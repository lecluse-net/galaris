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
    assert!(!recover(pool, orphan, None).await?);
    assert!(recover(pool, orphan, key).await?);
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
        sqlx::query(&format!("UPDATE public.work SET {set} WHERE id=$1"))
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
    Ok(())
}
