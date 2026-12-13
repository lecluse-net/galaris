use super::reconcile;
use crate::core::{database, settings::Settings};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

struct Owner {
    user: i32,
    role: i32,
    agent: i32,
}

async fn grant(pool: &PgPool, role: i32) -> Result<(), sqlx::Error> {
    let count = sqlx::query(
        "INSERT INTO public.role_privileges (role_id,privilege_id)
        SELECT $1,id FROM public.privileges WHERE code='WORK_EDIT'",
    )
    .bind(role)
    .execute(pool)
    .await?
    .rows_affected();
    assert_eq!(count, 1);
    Ok(())
}

impl Owner {
    async fn create(pool: &PgPool) -> Result<Self, sqlx::Error> {
        let key = Uuid::new_v4().simple().to_string();
        let mut tx = pool.begin().await?;
        let user: i32 = sqlx::query_scalar(
            "INSERT INTO public.users (email,hashed_password,is_active)
            VALUES ($1,'synthetic',true) RETURNING id",
        )
        .bind(format!("repl-{key}@example.invalid"))
        .fetch_one(&mut *tx)
        .await?;
        let role: i32 =
            sqlx::query_scalar("INSERT INTO public.roles (code) VALUES ($1) RETURNING id")
                .bind(format!("repl-{key}"))
                .fetch_one(&mut *tx)
                .await?;
        sqlx::query(
            "INSERT INTO public.assignments (user_id,role_id,is_default) VALUES ($1,$2,true)",
        )
        .bind(user)
        .bind(role)
        .execute(&mut *tx)
        .await?;
        let agent=sqlx::query_scalar(
            "WITH title AS (INSERT INTO public.titles (label,gender) VALUES ('Synthetic','F') RETURNING id)
             INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
             SELECT $1,$2,id,'Iris','Garden' FROM title RETURNING id")
            .bind(format!("garden-{key}")).bind(user).fetch_one(&mut *tx).await?;
        tx.commit().await?;
        grant(pool, role).await?;
        Ok(Self { user, role, agent })
    }

    async fn pair(
        &self,
        pool: &PgPool,
        pauses: Value,
        lease: Option<Uuid>,
    ) -> Result<(Uuid, Uuid), sqlx::Error> {
        let old = Uuid::new_v4();
        let new = Uuid::new_v4();
        let data = json!({
            "pause_reasons":pauses,
            "_replacement":{"state":"pending","action_key":format!("replace:{new}"),
                "run":null,"lease_token":lease,"completed":false}
        });
        sqlx::query(
            "INSERT INTO public.work
             (id,label,agent_id,requester_user_id,ai,cost,objective,status,paused,data,source_work_id)
             VALUES ($1,'Original',$3,$4,false,0,'Count flowers','ERROR',false,$5,NULL),
                    ($2,'Successor',$3,$4,false,0,'Count tulips','CREATE',true,$6,$1)")
            .bind(old).bind(new).bind(self.agent).bind(self.user)
            .bind(json!({"_replacement_successor":new})).bind(data).execute(pool).await?;
        Ok((old, new))
    }
}

#[derive(sqlx::FromRow, Debug, PartialEq)]
struct Snapshot {
    revision: i32,
    paused: bool,
    data: Value,
}

async fn snapshot(pool: &PgPool, id: Uuid) -> Result<Snapshot, sqlx::Error> {
    sqlx::query_as("SELECT revision,paused,data FROM public.work WHERE id=$1 AND status='CREATE' AND deleted_at IS NULL")
        .bind(id).fetch_one(pool).await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_work_replacement_worker_rechecks_grants_stop_evidence_and_late_children()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let owner = Owner::create(&pool).await?;

    let (_, new) = owner
        .pair(&pool, json!(["replacement", "user"]), None)
        .await?;
    let pending = snapshot(&pool, new).await?;
    assert_eq!(pending.data["_replacement"]["state"], "pending");
    assert_eq!(
        sqlx::query("DELETE FROM public.role_privileges WHERE role_id=$1")
            .bind(owner.role)
            .execute(&pool)
            .await?
            .rows_affected(),
        1
    );
    reconcile(&pool, new).await?;
    assert_eq!(snapshot(&pool, new).await?, pending);
    grant(&pool, owner.role).await?;

    // Both workers can see the same pending replacement before either commits.
    tokio::try_join!(reconcile(&pool, new), reconcile(&pool, new))?;
    let confirmed = snapshot(&pool, new).await?;
    assert_eq!(confirmed.revision, pending.revision + 1);
    assert_eq!(confirmed.data["_replacement"]["state"], "confirmed");
    assert_eq!(
        confirmed.data["_replacement"]["action_key"],
        pending.data["_replacement"]["action_key"]
    );
    assert!(confirmed.paused);
    assert_eq!(confirmed.data["pause_reasons"], json!(["user"]));
    reconcile(&pool, new).await?;
    assert_eq!(snapshot(&pool, new).await?, confirmed);

    let (old, new) = owner.pair(&pool, json!(["replacement"]), None).await?;
    sqlx::query(
        "INSERT INTO public.work(id,label,parent_id,agent_id,requester_user_id,ai,cost,objective)
        VALUES ($1,'Late child',$2,$3,$4,false,0,'Check the garden')",
    )
    .bind(Uuid::new_v4())
    .bind(old)
    .bind(owner.agent)
    .bind(owner.user)
    .execute(&pool)
    .await?;
    reconcile(&pool, new).await?;
    let conflict = snapshot(&pool, new).await?;
    assert!(conflict.paused);
    assert_eq!(conflict.data["_replacement"]["state"], "conflict");
    assert_eq!(conflict.data["pause_reasons"], json!(["replacement"]));
    reconcile(&pool, new).await?;
    assert_eq!(snapshot(&pool, new).await?, conflict);

    let token = Uuid::new_v4();
    let (old, new) = owner
        .pair(&pool, json!(["replacement"]), Some(token))
        .await?;
    reconcile(&pool, new).await?;
    let missing = snapshot(&pool, new).await?;
    assert_eq!(missing.data["_replacement"]["state"], "pending");
    assert!(missing.paused);
    // Neither an earlier attempt's proof nor an unfinished matching attempt suffices.
    sqlx::query(
        "INSERT INTO public.work_attempts
        (id,work_id,attempt_number,phase,status,worker_id,lease_token,finished_at,data)
        VALUES ($1,$2,1,'EXEC','ERROR','synthetic',$3,now(),$4),
               ($5,$2,2,'EXEC','RUNNING','synthetic',$6,NULL,$4)",
    )
    .bind(Uuid::new_v4())
    .bind(old)
    .bind(Uuid::new_v4())
    .bind(json!({"local_execution_stopped":true}))
    .bind(Uuid::new_v4())
    .bind(token)
    .execute(&pool)
    .await?;
    reconcile(&pool, new).await?;
    let unfinished = snapshot(&pool, new).await?;
    assert_eq!(unfinished.data["_replacement"]["state"], "pending");
    assert!(unfinished.paused);
    sqlx::query(
        "UPDATE public.work_attempts SET finished_at=now(),status='ERROR' WHERE lease_token=$1",
    )
    .bind(token)
    .execute(&pool)
    .await?;
    reconcile(&pool, new).await?;
    let released = snapshot(&pool, new).await?;
    assert_eq!(released.data["_replacement"]["state"], "confirmed");
    assert!(!released.paused);
    assert!(released.data.get("pause_reasons").is_none());
    assert_eq!(released.revision, unfinished.revision + 1);
    reconcile(&pool, new).await?;
    assert_eq!(snapshot(&pool, new).await?, released);
    Ok(())
}

async fn uncertain_process(pool: &PgPool, agent: i32, child: Uuid) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query_scalar(
        "WITH service AS (
           INSERT INTO public.services(code,label,description,connection_schema)
           VALUES ($1,'Synthetic garden','','{}') RETURNING id
         ), sharing AS (
           INSERT INTO public.share_configs(id,resource_kind) VALUES ($2,'process') RETURNING id
         ), definition AS (
           INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,share_id,share_kind)
           SELECT $3,service.id,$1,'Inventory',sharing.id,'process' FROM service CROSS JOIN sharing RETURNING id
         )
         INSERT INTO public.process_runs(id,process_id,launcher_agent_id,work_id,engine_code,
            correlation_id,callback_token,status,engine_metadata,finished_at,deleted_at)
         SELECT $4,id,$3,$5,'fixture',$1,'synthetic','cancelled',$6,now(),now() FROM definition RETURNING id",
    )
    .bind(format!("repl-{id}")).bind(Uuid::new_v4()).bind(agent).bind(id).bind(child)
    .bind(json!({"remote_may_continue":true})).fetch_one(pool).await
}

async fn still_pending(pool: &PgPool, new: Uuid) -> Result<(), sqlx::Error> {
    reconcile(pool, new).await?;
    let successor = snapshot(pool, new).await?;
    assert_eq!(successor.data["_replacement"]["state"], "pending");
    assert!(successor.paused);
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL after DbAdmin"]
async fn postgres_work_replacement_worker_requires_remote_stop_for_frozen_children()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let owner = Owner::create(&pool).await?;

    // Check both arrival orders so that neither missing proof is masked by the other.
    for lease_first in [true, false] {
        let (old, new) = owner.pair(&pool, json!(["replacement"]), None).await?;
        let child = Uuid::new_v4();
        let lease = Uuid::new_v4();
        let run_id = Uuid::new_v4();
        let run = json!({"driver_code":"synthetic-remote","request_run_id":run_id,"local_interrupt":false});
        let members = json!([
            {"work_id":old,"agent_id":owner.agent,"parent_id":null,
             "lease_token":null,"run":null,"completed":false},
            {"work_id":child,"agent_id":owner.agent,"parent_id":old,
             "lease_token":lease,"run":run,"completed":false,
             "cancellation":{"scope":"remote","state":"requested","run_id":run_id}}
        ]);
        sqlx::query(
            "INSERT INTO public.work
           (id,label,parent_id,agent_id,requester_user_id,ai,cost,status,lease_token,data)
           VALUES ($1,'Remote child',$2,$3,$4,false,0,'ERROR',$5,$6)",
        )
        .bind(child)
        .bind(old)
        .bind(owner.agent)
        .bind(owner.user)
        .bind((!lease_first).then_some(lease))
        .bind(json!({"_agent_run_identity":run}))
        .execute(&pool)
        .await?;
        sqlx::query(
            "UPDATE public.work SET data=jsonb_set(data,'{_replacement,members}',$2) WHERE id=$1",
        )
        .bind(new)
        .bind(members)
        .execute(&pool)
        .await?;
        still_pending(&pool, new).await?;
        for (scope, receipt) in [
            ("local", run_id),
            ("remote", Uuid::new_v4()),
            ("remote", run_id),
        ] {
            sqlx::query("UPDATE public.work SET data=jsonb_set(data,'{_replacement,members,1,cancellation}',$2) WHERE id=$1")
                .bind(new).bind(json!({"scope":scope,"state":"confirmed","run_id":receipt}))
                .execute(&pool).await?;
            if !lease_first || scope == "local" || receipt != run_id {
                still_pending(&pool, new).await?;
            }
        }
        if lease_first {
            // Even a historized, cancelled process can still own remote effects.
            let process = uncertain_process(&pool, owner.agent, child).await?;
            still_pending(&pool, new).await?;
            sqlx::query("UPDATE public.process_runs SET engine_metadata=$2 WHERE id=$1")
                .bind(process)
                .bind(json!({"remote_may_continue":false}))
                .execute(&pool)
                .await?;
        } else {
            sqlx::query("UPDATE public.work SET lease_token=NULL WHERE id=$1 AND lease_token=$2")
                .bind(child)
                .bind(lease)
                .execute(&pool)
                .await?;
        }
        reconcile(&pool, new).await?;
        let released = snapshot(&pool, new).await?;
        assert!(!released.paused);
        assert_eq!(released.data["_replacement"]["state"], "confirmed");
        assert_eq!(
            released.data["_replacement"]["members"][1]["cancellation"],
            json!({"scope":"remote","state":"confirmed","run_id":run_id})
        );
        reconcile(&pool, new).await?;
        assert_eq!(snapshot(&pool, new).await?, released);
    }
    Ok(())
}
