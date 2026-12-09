use super::*;
use crate::core::{database, settings::Settings};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_retired_work_policy_keeps_effective_access_and_approval_evidence()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    sqlx::query("UPDATE public.services SET code=$1 WHERE code='work'")
        .bind(format!("test-{suffix}")).execute(&mut *tx).await?;
    let work: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES('work','Synthetic Work','Fixture','{}') RETURNING id",
    ).fetch_one(&mut *tx).await?;
    sqlx::query("DELETE FROM public.params WHERE name=$1").bind(MARKER).execute(&mut *tx).await?;
    let owner: i32 = sqlx::query_scalar(
        "INSERT INTO public.users(email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    ).bind(format!("{suffix}@example.invalid")).fetch_one(&mut *tx).await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles(label,gender) VALUES('Synthetic Work','N') RETURNING id",
    ).fetch_one(&mut *tx).await?;
    let mut accounts = Vec::new();
    for (index, archived) in [false, true].into_iter().enumerate() {
        let agent: i32 = sqlx::query_scalar(
            "INSERT INTO public.agents(code,user_id,title_id,first_name,last_name,deleted_at)
             VALUES($1,$2,$3,'Synthetic','Worker',CASE WHEN $4 THEN now() END) RETURNING id",
        ).bind(format!("{suffix}-{index}")).bind(owner).bind(title).bind(archived)
            .fetch_one(&mut *tx).await?;
        let account: i32 = sqlx::query_scalar(
            "INSERT INTO public.connections(agent_id,service_id,active) VALUES($1,$2,$3) RETURNING id",
        ).bind(agent).bind(work).bind(!archived).fetch_one(&mut *tx).await?;
        accounts.push((agent, account));
    }
    let (active, archived) = (accounts[0].1, accounts[1].1);
    sqlx::query(
        "INSERT INTO public.service_function_state(service_id,capability_kind,function_name,state,enabled)
         VALUES($1,'tool','work_stop','enabled',true),($1,'tool','work_stop_conversation','ask',false),
               ($1,'tool','work_status',NULL,false),($1,'tool','work_retry','disabled',false),
               ($1,'resource','work_status','enabled',true)",
    ).bind(work).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,state,enabled)
         VALUES($1,'work_run','enabled',true),($1,'work_stop_conversation','enabled',true),
               ($1,'work_get','enabled',true),($2,'work_submit','disabled',false),
               ($2,'work_stop','disabled',false)",
    ).bind(active).bind(archived).execute(&mut *tx).await?;

    let mut actions = Vec::new();
    for (name, status) in [
        ("work_run", "pending"), ("work_stop", "approved"),
        ("work_stop_conversation", "completed"), ("work_submit", "executing"),
    ] {
        let receipt = uuid::Uuid::new_v4();
        sqlx::query(
            "INSERT INTO public.service_action_authorizations
                (id,operation_key,agent_id,approver_user_id,service_id,connection_id,
                 source,capability_kind,capability_name,runtime,context_key,fingerprint,
                 configuration_fingerprint,policy_source,mode,status,policy_version,preview,
                 encrypted_arguments,encrypted_receipt,notification_due_at)
             VALUES($1,$2,$3,$4,$5,$6,'mcp','tool',$7,'internal','synthetic','synthetic',
                    'synthetic','tool','ask',$8,1,'Synthetic request','synthetic args',
                    'synthetic receipt',now())",
        ).bind(receipt).bind(receipt.to_string()).bind(accounts[0].0).bind(owner).bind(work)
            .bind(active).bind(name).bind(status).execute(&mut *tx).await?;
        actions.push((receipt, name, status));
    }

    synchronize(&mut tx).await?;
    let globals: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT capability_kind,function_name,state FROM public.service_function_state
         WHERE service_id=$1 ORDER BY capability_kind,function_name",
    ).bind(work).fetch_all(&mut *tx).await?;
    assert_eq!(globals, vec![
        ("resource".into(), "work_status".into(), "enabled".into()),
        ("tool".into(), "work_cancel".into(), "ask".into()),
        ("tool".into(), "work_get".into(), "disabled".into()),
        ("tool".into(), "work_resume".into(), "disabled".into()),
    ]);
    let states: Vec<(i32, String, String)> = sqlx::query_as(
        "SELECT connection_id,function_name,state FROM public.connection_function_state
         WHERE connection_id IN ($1,$2) ORDER BY connection_id,function_name",
    ).bind(active).bind(archived).fetch_all(&mut *tx).await?;
    assert_eq!(states, vec![
        (active, "work_cancel".into(), "enabled".into()),
        (active, "work_get".into(), "disabled".into()),
        (active, "work_run".into(), "ask".into()),
        (archived, "work_cancel".into(), "disabled".into()),
        (archived, "work_run".into(), "disabled".into()),
    ]);
    for (receipt, name, old_status) in actions {
        let (stored_name, status, arguments, retained_receipt, scheduled):
            (String, String, Option<String>, String, bool) = sqlx::query_as(
                "SELECT capability_name,status,encrypted_arguments,encrypted_receipt,notification_due_at IS NOT NULL
                 FROM public.service_action_authorizations WHERE id=$1",
            ).bind(receipt).fetch_one(&mut *tx).await?;
        assert_eq!(stored_name, name);
        assert_eq!(retained_receipt, "synthetic receipt");
        if matches!(old_status, "pending" | "approved") {
            assert_eq!(status, "invalidated");
            assert!(arguments.is_none() && !scheduled);
        } else {
            assert_eq!(status, old_status);
        }
    }

    sqlx::query(
        "UPDATE public.connection_function_state SET state='enabled',enabled=true
         WHERE connection_id=$1 AND function_name='work_run'",
    ).bind(active).execute(&mut *tx).await?;
    let current_action: uuid::Uuid = sqlx::query_scalar(
        "UPDATE public.service_action_authorizations SET status='pending'
         WHERE service_id=$1 AND capability_name='work_run' RETURNING id",
    ).bind(work).fetch_one(&mut *tx).await?;
    synchronize(&mut tx).await?;
    let (current_policy, current_status, marker): (String, String, String) = sqlx::query_as(
        "SELECT policy.state,action.status,param.value FROM public.connection_function_state policy,
                 public.service_action_authorizations action,public.params param
         WHERE policy.connection_id=$1 AND policy.function_name='work_run'
           AND action.id=$2 AND param.name=$3",
    ).bind(active).bind(current_action).bind(MARKER).fetch_one(&mut *tx).await?;
    assert_eq!((current_policy.as_str(), current_status.as_str(), marker.as_str()), ("enabled", "pending", "true"));
    tx.rollback().await?;
    Ok(())
}
