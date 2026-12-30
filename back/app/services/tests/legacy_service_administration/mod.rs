use sqlx::Acquire;

use super::*;
use crate::core::{database, settings::Settings};

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL rust_test"]
async fn postgres_legacy_administration_preserves_scope_policy_and_history()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let marker = uuid::Uuid::new_v4().simple().to_string();
    let owner: i32 = sqlx::query_scalar(
        "INSERT INTO public.users (email,hashed_password,is_active)
         VALUES($1,'synthetic',true) RETURNING id",
    ).bind(format!("{marker}@example.invalid")).fetch_one(&mut *tx).await?;
    let title: i32 = sqlx::query_scalar(
        "INSERT INTO public.titles (label,gender) VALUES('Fixture','N') RETURNING id",
    ).fetch_one(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.services(code,label,description,connection_schema) VALUES('service','Services','Fixture','{}')
         ON CONFLICT(code) DO NOTHING",
    ).execute(&mut *tx).await?;
    let source: i32 = sqlx::query_scalar(
        "INSERT INTO public.services(code,label,description,connection_schema)
         VALUES('galaris_admin','Historic Administration','Fixture','{}') RETURNING id",
    ).fetch_one(&mut *tx).await?;
    let mut accounts = Vec::new();
    for (index, archived) in [false, false, true].into_iter().enumerate() {
        let agent: i32 = sqlx::query_scalar(
            "INSERT INTO public.agents(code,user_id,title_id,first_name,last_name,deleted_at)
             VALUES($1,$2,$3,'Synthetic','Administrator',CASE WHEN $4 THEN now() END)
             RETURNING id",
        ).bind(format!("{marker}-{index}")).bind(owner).bind(title).bind(archived)
            .fetch_one(&mut *tx).await?;
        let account: i32 = sqlx::query_scalar(
            "INSERT INTO public.connections(agent_id,service_id,active) VALUES($1,$2,$3) RETURNING id",
        ).bind(agent).bind(source).bind(index == 0).fetch_one(&mut *tx).await?;
        accounts.push((agent, account));
    }
    let original_scope: i32 = sqlx::query_scalar(
        "INSERT INTO public.connection_params(connection_id,param_name,param_value) VALUES($1,$2,'all') RETURNING id",
    ).bind(accounts[0].1).bind(MANAGEMENT_SCOPE).fetch_one(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.connection_function_state(connection_id,function_name,state,enabled)
         VALUES($1,'llm_call','disabled',false),($2,'llm_call','disabled',false)",
    ).bind(accounts[0].1).bind(accounts[2].1).execute(&mut *tx).await?;
    let receipt = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.service_action_authorizations
           (id,operation_key,agent_id,approver_user_id,service_id,connection_id,
            source,capability_kind,capability_name,runtime,context_key,fingerprint,
            configuration_fingerprint,policy_source,mode,status,policy_version,preview)
         VALUES($1,$2,$3,$4,$5,$6,'mcp','tool','conversation_round_get','internal','synthetic',
                'synthetic','synthetic','tool','ask','pending',1,'Synthetic request')",
    ).bind(receipt).bind(&marker).bind(accounts[0].0).bind(owner).bind(source).bind(accounts[0].1)
        .execute(&mut *tx).await?;
    let mut blocked = tx.begin().await?;
    assert!(synchronize(&mut blocked).await.unwrap_err().to_string().contains("in progress"));
    blocked.rollback().await?;
    sqlx::query("UPDATE public.service_action_authorizations SET status='completed' WHERE id=$1")
        .bind(receipt).execute(&mut *tx).await?;

    let mut blocked = tx.begin().await?;
    sqlx::query("CREATE TABLE public.administration_reference_fixture
                 (connection_id integer REFERENCES public.connections(id) ON DELETE CASCADE)")
        .execute(&mut *blocked).await?;
    sqlx::query("INSERT INTO public.administration_reference_fixture VALUES($1)")
        .bind(accounts[0].1).execute(&mut *blocked).await?;
    assert!(synchronize(&mut blocked).await.unwrap_err().to_string().contains("still references"));
    let original: i32 = sqlx::query_scalar("SELECT connection_id FROM public.administration_reference_fixture")
        .fetch_one(&mut *blocked).await?;
    assert_eq!(original, accounts[0].1);
    blocked.rollback().await?;

    synchronize(&mut tx).await?;
    synchronize(&mut tx).await?;
    let old_exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM public.services WHERE id=$1)")
        .bind(source).fetch_one(&mut *tx).await?;
    assert!(!old_exists);
    let active_scope: (String, String, i32) = sqlx::query_as(
        "SELECT s.code,p.param_value,p.id FROM public.connection_params p
         JOIN public.connections c ON c.id=p.connection_id JOIN public.services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.active AND p.param_name=$2",
    ).bind(accounts[0].0).bind(MANAGEMENT_SCOPE).fetch_one(&mut *tx).await?;
    assert_eq!(active_scope, ("service".into(), "all".into(), original_scope));
    let policies: Vec<(bool, String)> = sqlx::query_as(
        "SELECT c.active,f.state FROM public.connection_function_state f
         JOIN public.connections c ON c.id=f.connection_id JOIN public.services s ON s.id=c.service_id
         WHERE s.code='galaris' AND c.agent_id=$1 AND f.function_name='llm_call'",
    ).bind(accounts[2].0).fetch_all(&mut *tx).await?;
    assert_eq!(policies, vec![(false, "disabled".to_owned())]);
    let (active, inactive): (String, String) = sqlx::query_as(
        "SELECT
            max(f.state) FILTER (WHERE c.agent_id=$1),
            max(f.state) FILTER (WHERE c.agent_id=$2)
         FROM public.connection_function_state f JOIN public.connections c ON c.id=f.connection_id
         JOIN public.services s ON s.id=c.service_id
         WHERE s.code='galaris' AND f.function_name='documentation_search'",
    ).bind(accounts[0].0).bind(accounts[1].0).fetch_one(&mut *tx).await?;
    assert_eq!((active.as_str(), inactive.as_str()), ("enabled", "disabled"));
    let history: (String, i32, String, String) = sqlx::query_as(
        "SELECT s.code,c.agent_id,a.capability_name,a.status FROM public.service_action_authorizations a
         JOIN public.services s ON s.id=a.service_id JOIN public.connections c ON c.id=a.connection_id
         WHERE a.id=$1 AND c.service_id=s.id",
    ).bind(receipt).fetch_one(&mut *tx).await?;
    assert_eq!(history, ("chat".into(), accounts[0].0, "conversation_round_get".into(), "completed".into()));
    tx.rollback().await?;
    Ok(())
}
