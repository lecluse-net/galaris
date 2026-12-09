use super::*;
use sqlx::Acquire;

async fn service(db: &mut PgConnection, code: &str) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar("INSERT INTO public.services (code,label,description,connection_schema,global_params)
        VALUES ($1,$2,'Synthetic fixture','{\"params\":{\"fixture\":{\"type\":\"string\"}}}',
        '{\"fixture\":{\"value\":\"kept\"}}') RETURNING id")
        .bind(code).bind(if code == "galaris" { "Galaris" } else { "Migration fixture" })
        .fetch_one(db).await
}

async fn account(db: &mut PgConnection, service: i32, agent: i32, active: bool) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar("INSERT INTO public.connections (service_id,agent_id,active,singleton_key)
        VALUES ($1,$2,$3,0) RETURNING id").bind(service).bind(agent).bind(active).fetch_one(db).await
}

async fn action(db: &mut PgConnection, operation: &str, agent: i32, user: i32, service: i32,
    name: &str, status: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO public.service_action_authorizations
        (id,operation_key,agent_id,approver_user_id,service_id,source,capability_kind,capability_name,
         runtime,context_key,fingerprint,configuration_fingerprint,policy_source,mode,status,policy_version,
         encrypted_arguments,encrypted_receipt,preview,notification_due_at)
        VALUES(gen_random_uuid(),$1,$2,$3,$4,'mcp','tool',$5,'fixture','synthetic',
               'request-fingerprint','config-fingerprint','service','ask',$6,1,'synthetic arguments',
               'synthetic receipt','fixture',now())")
        .bind(operation).bind(agent).bind(user).bind(service).bind(name).bind(status).execute(db).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_legacy_service_names_preserve_accounts_scopes_policies_and_audit()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = crate::core::settings::Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let marker = uuid::Uuid::new_v4().simple().to_string();
    sqlx::query("UPDATE public.services SET code=code||'_'||$1,label='Parked fixture'
                WHERE code IN ('agent','goal','process','service','galaris')")
        .bind(&marker).execute(&mut *tx).await?;
    let user: i32 = sqlx::query_scalar("INSERT INTO public.users(email,hashed_password,is_active)
        VALUES ($1,'synthetic',true) RETURNING id")
        .bind(format!("{marker}@example.invalid")).fetch_one(&mut *tx).await?;
    let title: i32 = sqlx::query_scalar("INSERT INTO public.titles(label,gender) VALUES ($1,'N') RETURNING id")
        .bind(&marker).fetch_one(&mut *tx).await?;
    let mut ids = Vec::new();
    for (suffix, archived) in [("personal",false),("delegated",false),("archived",true),("new",false)] {
        ids.push(sqlx::query_scalar::<_, i32>("INSERT INTO public.agents(code,first_name,last_name,user_id,title_id,deleted_at)
          VALUES ($1,'Synthetic','Fixture',$2,$3,CASE WHEN $4 THEN now() END) RETURNING id")
          .bind(format!("{marker}_{suffix}")).bind(user).bind(title).bind(archived).fetch_one(&mut *tx).await?);
    }
    let [personal, delegated, archived, newcomer]: [i32; 4] = ids.try_into().expect("four fixture agents");
    let mut identities = BTreeMap::new();
    for (old, name, _) in DOMAINS.iter().filter(|(old, _, _)| *old != "service_admin") {
        let id = service(&mut tx, old).await?;
        let own = account(&mut tx, id, personal, false).await?;
        let dormant = account(&mut tx, id, delegated, false).await?;
        let hidden = account(&mut tx, id, archived, false).await?;
        sqlx::query("INSERT INTO public.connection_params (connection_id,param_name,param_value)
          VALUES ($1,$3,'team'),($2,'fixture','kept')")
          .bind(dormant).bind(own).bind(if *old == "tool_admin" { LEGACY_SCOPE } else { SCOPE })
          .execute(&mut *tx).await?;
        identities.insert(*name, (id, own, dormant, hidden));
    }
    let (service_id, own, _, _) = identities["service"];
    let (process_id, _, _, _) = identities["process"];
    let origin = service(&mut tx, "galaris").await?;
    let galaris_account = account(&mut tx, origin, personal, true).await?;

    let mut collision = tx.begin().await?;
    service(&mut collision, "agent").await?;
    assert!(matches!(synchronize(&mut collision).await,
        Err(DbAdminError::Plan(detail)) if detail.contains("agent_admin")));
    collision.rollback().await?;

    sqlx::query("INSERT INTO public.service_function_state (service_id,capability_kind,function_name,enabled,state)
        VALUES ($1,'tool','tool_admin_connection_get',false,'ask'),($1,'resource','tool_admin_connection_get',true,'enabled'),
               ($2,'tool','conversation_process_start',false,'disabled'),($3,'tool','services_list',false,'disabled')")
        .bind(service_id).bind(process_id).bind(origin).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
        VALUES ($1,'services_list',false,'ask')").bind(galaris_account).execute(&mut *tx).await?;
    let renamed_action = format!("{marker}-renamed");
    let transferred_action = format!("{marker}-transferred");
    action(&mut tx, &renamed_action, personal, user, service_id, "tool_admin_connection_get", "approved").await?;
    action(&mut tx, &transferred_action, archived, user, origin, "services_list", "pending").await?;

    let mut collision = tx.begin().await?;
    sqlx::query("INSERT INTO public.service_function_state (service_id,function_name,enabled,state)
                VALUES ($1,'service_connection_get',true,'enabled')").bind(service_id).execute(&mut *collision).await?;
    assert!(matches!(synchronize(&mut collision).await,
        Err(DbAdminError::Plan(detail)) if detail.contains("Conflicting service_function_state policies")));
    collision.rollback().await?;
    synchronize(&mut tx).await?;

    for (name, (id, own, dormant, hidden)) in &identities {
        let row: (i32, String, String, String, String) = sqlx::query_as(
          "SELECT s.id,s.label,s.connection_schema->'params'->($2::text)->>'default',
             s.connection_schema->'params'->'fixture'->>'type',s.global_params->'fixture'->>'value'
           FROM public.services s WHERE s.code=$1")
          .bind(name).bind(SCOPE).fetch_one(&mut *tx).await?;
        let label = DOMAINS.iter().find(|(_, code, _)| code == name).unwrap().2;
        let default = if matches!(*name, "agent" | "service") { "usage" } else { "personal" };
        assert_eq!(row, (*id, label.to_owned(), default.to_owned(), "string".to_owned(), "kept".to_owned()));
        let state: bool = sqlx::query_scalar("SELECT
            (SELECT active FROM public.connections WHERE id=$1) AND
            NOT (SELECT active FROM public.connections WHERE id=$2) AND
            NOT (SELECT active FROM public.connections WHERE id=$3) AND
            EXISTS(SELECT FROM public.connection_params WHERE connection_id=$2 AND param_name=$4 AND param_value='team') AND
            EXISTS(SELECT FROM public.connection_params WHERE connection_id=$1 AND param_name='fixture' AND param_value='kept')")
            .bind(own).bind(dormant).bind(hidden).bind(SCOPE).fetch_one(&mut *tx).await?;
        assert!(state, "incorrect activation or parameters for {name}");
    }

    let mut collision = tx.begin().await?;
    assert!(matches!(move_galaris_policies(&mut collision).await,
        Err(DbAdminError::Plan(detail)) if detail.contains("authorization is still in progress")));
    collision.rollback().await?;
    sqlx::query("UPDATE public.service_action_authorizations SET status='completed' WHERE operation_key=$1")
        .bind(&transferred_action).execute(&mut *tx).await?;
    let mut collision = tx.begin().await?;
    sqlx::query("INSERT INTO public.service_function_state (service_id,function_name,enabled,state)
                VALUES ($1,'services_list',true,'enabled')").bind(service_id).execute(&mut *collision).await?;
    assert!(matches!(move_galaris_policies(&mut collision).await,
        Err(DbAdminError::Plan(detail)) if detail.contains("Conflicting service_function_state policies")));
    collision.rollback().await?;
    for _ in 0..2 {
        synchronize(&mut tx).await?;
        move_galaris_policies(&mut tx).await?;
    }
    let preserved: bool = sqlx::query_scalar("SELECT
        EXISTS(SELECT FROM public.service_action_authorizations WHERE operation_key=$1 AND status='invalidated'
            AND capability_name='tool_admin_connection_get' AND fingerprint='request-fingerprint' AND encrypted_arguments IS NULL
            AND notification_due_at IS NULL AND wake_due_at=finished_at AND finished_at IS NOT NULL) AND
        EXISTS(SELECT FROM public.service_action_authorizations a JOIN public.connections c ON c.id=a.connection_id
            WHERE a.operation_key=$2 AND a.status='completed' AND a.service_id=$3 AND c.service_id=$3 AND NOT c.active
            AND a.capability_name='services_list' AND a.encrypted_receipt='synthetic receipt') AND
        EXISTS(SELECT FROM public.service_function_state WHERE service_id=$3 AND function_name='service_connection_get' AND state='ask') AND
        EXISTS(SELECT FROM public.service_function_state WHERE service_id=$3 AND function_name='tool_admin_connection_get' AND capability_kind='resource') AND
        EXISTS(SELECT FROM public.service_function_state WHERE service_id=$3 AND function_name='services_list' AND state='disabled') AND
        EXISTS(SELECT FROM public.connection_function_state WHERE connection_id=$4 AND function_name='services_list' AND state='ask') AND
        EXISTS(SELECT FROM public.service_function_state WHERE service_id=$5 AND function_name='process_start_conversation' AND state='disabled') AND
        EXISTS(SELECT FROM public.connections WHERE service_id=$3 AND agent_id=$6 AND active) AND
        NOT EXISTS(SELECT FROM public.service_function_state WHERE service_id=$7 AND function_name='services_list')")
        .bind(&renamed_action).bind(&transferred_action).bind(service_id).bind(own).bind(process_id)
        .bind(newcomer).bind(origin).fetch_one(&mut *tx).await?;
    assert!(preserved);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1").bind(own).execute(&mut *tx).await?;
    synchronize(&mut tx).await?;
    move_galaris_policies(&mut tx).await?;
    let remains_inactive: bool = sqlx::query_scalar("SELECT NOT active FROM public.connections WHERE id=$1")
        .bind(own).fetch_one(&mut *tx).await?;
    assert!(remains_inactive);
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_legacy_service_names_move_only_conversation_domain_policies()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = crate::core::settings::Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = crate::core::database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let marker = uuid::Uuid::new_v4().simple().to_string();
    sqlx::query("UPDATE public.services SET code=code||'_'||$1,label='Parked fixture'
                WHERE code IN ('conversation','document','process','task','work')")
        .bind(&marker).execute(&mut *tx).await?;
    let conversation = service(&mut tx, "conversation").await?;
    sqlx::query("INSERT INTO public.service_function_state (service_id,function_name,enabled,state)
                VALUES ($1,'repository_show',false,'ask')").bind(conversation).execute(&mut *tx).await?;
    // Chat-owned canaries do not require any other destination to exist.
    move_conversation_policies(&mut tx).await?;

    sqlx::query("INSERT INTO public.service_function_state (service_id,function_name,enabled,state)
                VALUES ($1,'document_show',false,'disabled'),($1,'conversation_process_start',false,'ask')")
        .bind(conversation).execute(&mut *tx).await?;
    let mut missing = tx.begin().await?;
    assert!(matches!(move_conversation_policies(&mut missing).await,
        Err(DbAdminError::Plan(detail)) if detail.contains("document") && detail.contains("destination Service is missing")));
    missing.rollback().await?;

    let document = service(&mut tx, "document").await?;
    let process = service(&mut tx, "process").await?;
    let task = service(&mut tx, "task").await?;
    sqlx::query("UPDATE public.services SET can_disable=false WHERE id=$1").bind(task).execute(&mut *tx).await?;
    let user: i32 = sqlx::query_scalar("INSERT INTO public.users(email,hashed_password,is_active)
        VALUES ($1,'synthetic',true) RETURNING id")
        .bind(format!("{marker}@example.invalid")).fetch_one(&mut *tx).await?;
    let title: i32 = sqlx::query_scalar("INSERT INTO public.titles(label,gender) VALUES ($1,'N') RETURNING id")
        .bind(&marker).fetch_one(&mut *tx).await?;
    let agent: i32 = sqlx::query_scalar("INSERT INTO public.agents(code,first_name,last_name,user_id,title_id)
          VALUES ($1,'Synthetic','Conversation fixture',$2,$3) RETURNING id")
        .bind(&marker).bind(user).bind(title).fetch_one(&mut *tx).await?;
    let origin = account(&mut tx, conversation, agent, true).await?;
    let disabled_process = account(&mut tx, process, agent, false).await?;
    sqlx::query("INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
                VALUES ($1,'conversation_task_submit',false,'ask'),($1,'process_pending',false,'ask')")
        .bind(origin).execute(&mut *tx).await?;
    let completed = format!("{marker}-completed");
    action(&mut tx, &completed, agent, user, conversation, "conversation_task_submit", "completed").await?;
    for _ in 0..2 {
        move_conversation_policies(&mut tx).await?;
    }
    let intact: bool = sqlx::query_scalar("SELECT
        EXISTS(SELECT FROM public.service_function_state f WHERE f.service_id=$1 AND f.function_name='repository_show' AND f.state='ask') AND
        NOT EXISTS(SELECT FROM public.service_function_state f WHERE f.service_id=$1 AND f.function_name<>'repository_show') AND
        EXISTS(SELECT FROM public.service_function_state f WHERE f.service_id=$2 AND f.function_name='document_show' AND f.state='disabled') AND
        EXISTS(SELECT FROM public.service_function_state f WHERE f.service_id=$3 AND f.function_name='conversation_process_start' AND f.state='ask') AND
        EXISTS(SELECT FROM public.connection_function_state f JOIN public.connections c ON c.id=f.connection_id
            WHERE c.id=$4 AND NOT c.active AND f.function_name='process_pending' AND f.state='ask') AND
        EXISTS(SELECT FROM public.connection_function_state f JOIN public.connections c ON c.id=f.connection_id
            JOIN public.service_action_authorizations a ON a.connection_id=c.id AND a.service_id=c.service_id
            WHERE c.service_id=$5 AND c.active AND f.function_name='conversation_work_submit' AND f.state='ask'
            AND a.operation_key=$6 AND a.status='completed' AND a.capability_name='conversation_task_submit'
            AND a.encrypted_receipt='synthetic receipt')")
        .bind(conversation).bind(document).bind(process).bind(disabled_process).bind(task).bind(&completed)
        .fetch_one(&mut *tx).await?;
    assert!(intact);
    tx.rollback().await?;
    Ok(())
}
