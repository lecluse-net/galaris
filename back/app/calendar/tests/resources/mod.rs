use super::*;
use crate::core::{database, settings::Settings};
use serde_json::json;
use uuid::Uuid;

async fn agent(tx: &mut Tx<'_>) -> Result<i32, sqlx::Error> {
    let code = format!("cal-{}", Uuid::new_v4().simple());
    sqlx::query_scalar(
        "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','N') RETURNING id),
              manager AS (INSERT INTO public.users(email,hashed_password,is_active)
                  VALUES($1,'unused',true) RETURNING id)
         INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
         SELECT $2,manager.id,title.id,'Synthetic','Reader' FROM manager,title RETURNING id",
    ).bind(format!("{code}@example.invalid")).bind(code).fetch_one(&mut **tx).await
}

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_calendar_directory_rechecks_delegation_and_hides_provider_data()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let owner = agent(&mut tx).await?;
    let reader = agent(&mut tx).await?;
    let user: i32 = sqlx::query_scalar("SELECT user_id FROM public.agents WHERE id=$1")
        .bind(owner).fetch_one(&mut *tx).await?;
    super::super::feeds::personal(&mut tx, user).await?;
    let personal = managed(&mut tx, user, false, "", 0, 1).await?.remove(0);
    assert!(personal.agent_id.is_none());
    let locator = personal.id.to_string();
    assert!(browse_files(&mut tx, None, Some(&locator), "", 0, 1).await?.is_empty());
    assert_eq!(fetch(&mut tx, owner, personal.id).await, Err(InferenceError::Forbidden));
    let account: i32 = sqlx::query_scalar(
        "WITH provider AS (
            INSERT INTO public.services(code,label,description,connection_schema)
            VALUES($1,'Synthetic provider','','{}') RETURNING id)
         INSERT INTO public.connections(agent_id,service_id,active)
         SELECT $2,id,true FROM provider RETURNING id",
    )
    .bind(format!("cal-{}", Uuid::new_v4().simple()))
    .bind(owner)
    .fetch_one(&mut *tx)
    .await?;
    let mut ids = Vec::new();
    for (label, active) in [("A calendar", true), ("B_50%", false), ("B_50%", true)] {
        let feed:i32=sqlx::query_scalar(
            "INSERT INTO public.calendar_feeds(connection_id,label,owner_label,source_kind,active,
                url_encrypted,username_encrypted,password_encrypted,sync_token_encrypted,last_error)
             VALUES($1,$2,'Synthetic owner','caldav',$3,
                'private-url','private-user','private-password','private-token','private-error')
             RETURNING id"
        ).bind(account).bind(label).bind(active).fetch_one(&mut *tx).await?;
        ids.push(feed);
    }
    let target = ids[1];
    let feed = fetch(&mut tx, owner, target).await.unwrap();
    assert_eq!(feed["active"], false);
    assert_eq!(feed["agent_id"], owner);
    assert_eq!(feed["uri"], format!("galaris://calendar/{target}"));
    assert_eq!(feed.as_object().unwrap().len(), 11);
    assert!(!feed.to_string().contains("private-"));
    assert!(feed.get("connection_id").is_none());
    let locator = target.to_string();
    assert_eq!(
        browse_files(&mut tx, Some(&[owner]), Some(&locator), "", 0, 1).await?,
        vec![feed.clone()]
    );
    assert!(browse_files(&mut tx, Some(&[reader]), Some(&locator), "", 0, 1)
        .await?.is_empty());
    let team: i32 =
        sqlx::query_scalar("INSERT INTO public.agent_groups(name) VALUES($1) RETURNING id")
            .bind(format!("Calendar {}", Uuid::new_v4()))
            .fetch_one(&mut *tx)
            .await?;
    sqlx::query("INSERT INTO public.agent_teams(team_id,agent_id) VALUES($1,$2),($1,$3)")
        .bind(team)
        .bind(owner)
        .bind(reader)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        fetch(&mut tx, reader, target).await,
        Err(InferenceError::Forbidden)
    );
    let grant:i32=sqlx::query_scalar(
        "WITH account AS (
            INSERT INTO public.connections(agent_id,service_id,active)
            SELECT $1,id,true FROM public.services WHERE code='calendar'
            ON CONFLICT(service_id,agent_id,singleton_key) DO UPDATE SET active=true RETURNING id)
         INSERT INTO public.connection_params(connection_id,param_name,param_value)
         SELECT id,'services.management_scope','team' FROM account
         ON CONFLICT(connection_id,param_name) DO UPDATE SET param_value='team'
         RETURNING connection_id"
    ).bind(reader).fetch_one(&mut *tx).await?;
    assert_eq!(fetch(&mut tx, reader, target).await.unwrap(), feed);
    // Membership alone must not extend another service's personal scope.
    assert_eq!((access().owners)(&mut tx, reader, "goal").await.unwrap(), Some(vec![reader]));
    sqlx::query("UPDATE agent_groups SET deleted_at=now() WHERE id=$1")
        .bind(team).execute(&mut *tx).await?;
    assert_eq!(fetch(&mut tx, reader, target).await, Err(InferenceError::Forbidden));
    sqlx::query("UPDATE agent_groups SET deleted_at=NULL WHERE id=$1")
        .bind(team).execute(&mut *tx).await?;
    assert_eq!(
        matching(&mut tx, reader, " b_50% ", 0, 1).await.unwrap(),
        vec![feed.clone()]
    );
    assert_eq!(
        matching(&mut tx, reader, "%", 1, 1).await.unwrap()[0]["id"],
        json!(ids[2])
    );
    assert_eq!(
        matching(&mut tx, reader, "OWNER", 0, 5)
            .await
            .unwrap()
            .len(),
        3
    );

    sqlx::query("DELETE FROM public.agent_teams WHERE team_id=$1 AND agent_id=$2")
        .bind(team)
        .bind(reader)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        fetch(&mut tx, reader, target).await,
        Err(InferenceError::Forbidden)
    );
    assert!(
        matching(&mut tx, reader, "%", 1, 1)
            .await
            .unwrap()
            .is_empty()
    );
    sqlx::query(
        "UPDATE public.connection_params SET param_value='all'
        WHERE connection_id=$1 AND param_name='services.management_scope'",
    )
    .bind(grant)
    .execute(&mut *tx)
    .await?;
    assert_eq!(fetch(&mut tx, reader, target).await.unwrap(), feed);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(grant)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        fetch(&mut tx, reader, target).await,
        Err(InferenceError::Forbidden)
    );
    sqlx::query("UPDATE public.calendar_feeds SET deleted_at=now() WHERE id=$1")
        .bind(target)
        .execute(&mut *tx)
        .await?;
    assert!(browse_files(&mut tx, None, Some(&locator), "", 0, 1).await?.is_empty());
    assert_eq!(
        fetch(&mut tx, owner, target).await,
        Err(InferenceError::Forbidden)
    );
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(account)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        fetch(&mut tx, owner, ids[0]).await,
        Err(InferenceError::Forbidden)
    );
    assert!(
        matching(&mut tx, owner, "OWNER", 0, 5)
            .await
            .unwrap()
            .is_empty()
    );
    tx.rollback().await?;
    Ok(())
}
