use super::*;
use crate::core::{database, settings::Settings};

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_code_directory_rechecks_agent_grants_and_projects_only_metadata()
-> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let tag = format!("code-{}", Uuid::new_v4().simple());
    let (owner, agent, peer, connection): (i32, i32, i32, i32) = sqlx::query_as(
        "WITH manager AS (
            INSERT INTO users(email,hashed_password,is_active)
            VALUES ($1,'unused',true) RETURNING id
         ), title AS (
            INSERT INTO titles(label,gender) VALUES ($2,'N') RETURNING id
         ), agents_created AS (
            INSERT INTO agents(code,user_id,title_id,first_name,last_name)
            SELECT $2||i,manager.id,title.id,'Synthetic','Code' FROM manager,title,generate_series(1,2) i
            RETURNING id,code,user_id
         ), service AS (
            INSERT INTO services(code,label,description,connection_schema)
            VALUES ($2,$2,'Synthetic','{}') RETURNING id
         ), account AS (
            INSERT INTO connections(service_id,agent_id,active)
            SELECT service.id,a.id,true FROM service,agents_created a WHERE a.code=$2||'1'
            RETURNING id,agent_id
         )
         SELECT a.user_id,a.id,b.id,c.id FROM account c
         JOIN agents_created a ON a.id=c.agent_id JOIN agents_created b ON b.id<>a.id",
    )
    .bind(format!("{tag}@example.invalid"))
    .bind(&tag)
    .fetch_one(&mut *tx)
    .await?;
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "WITH created AS (INSERT INTO public.code_workspaces
         (id,connection_id,agent_id,owner_user_id,label,root,home,git_paths,
          generation,connection_fingerprint,branch,head,created_at)
         SELECT gen_random_uuid(),$1,$2,$3,name,'/home/synthetic/team/'||name,
                '/home/synthetic','[]',i::text,'private-fingerprint','main','abc',
                now()-i*interval '1 minute'
         FROM (VALUES (1,'RepoAXY'),(2,'Repo%_A'),(3,'Repo%_B')) names(i,name)
         RETURNING id,created_at)
         SELECT id FROM created ORDER BY created_at DESC,id",
    )
    .bind(connection)
    .bind(agent)
    .bind(owner)
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.code_grants(id,workspace_id,user_id,agent_id,mode)
         VALUES(gen_random_uuid(),$1,$4,NULL,'edit'),
               (gen_random_uuid(),$1,NULL,$5,'read'),
               (gen_random_uuid(),$2,NULL,$5,'edit'),
               (gen_random_uuid(),$3,NULL,$5,'read')",
    )
    .bind(ids[1])
    .bind(ids[2])
    .bind(ids[0])
    .bind(owner)
    .bind(peer)
    .execute(&mut *tx)
    .await?;
    let id = ids[1];
    assert!(matches!(fetch(&mut tx, agent, id).await, Err(InferenceError::Forbidden)));
    assert!(matching(&mut tx, agent, "", 0, 10).await?.is_empty());
    assert!(directory(&mut tx, agent, Some(id), "", 0, 1).await?.is_empty());
    let human = directory(&mut tx, peer, None, "repo%_", 0, 1).await?;
    assert_eq!(human.len(), 1);
    assert_eq!(human[0]["label"], "Repo%_A");
    assert_eq!(human[0]["id"], json!(id));
    assert!(!human[0].to_string().contains("/home/synthetic"));
    let metadata = fetch(&mut tx, peer, id).await?;
    assert_eq!(metadata["label"], "team/Repo%_A");
    assert_eq!(metadata["uri"], format!("galaris://code/{id}"));
    assert_eq!(metadata["branch"], "main");
    assert_eq!(metadata["head"], "abc");
    assert!(!metadata.to_string().contains("/home/synthetic"));
    assert!(!metadata.to_string().contains("private-fingerprint"));
    assert_eq!(matching(&mut tx, peer, "repo%_", 0, 1).await?, [metadata]);
    let next = matching(&mut tx, peer, "repo%_", 1, 1).await?;
    assert_eq!(next[0]["id"], json!(ids[2]));
    sqlx::query("DELETE FROM public.code_grants WHERE workspace_id=$1 AND agent_id=$2")
        .bind(id)
        .bind(peer)
        .execute(&mut *tx)
        .await?;
    assert!(matches!(fetch(&mut tx, peer, id).await, Err(InferenceError::Forbidden)));
    assert_eq!(matching(&mut tx, peer, "repo%_", 0, 10).await?, next);
    sqlx::query(
        "WITH extra AS (
           INSERT INTO code_workspaces(id,connection_id,agent_id,owner_user_id,label,
               root,home,git_paths,generation,connection_fingerprint)
           SELECT gen_random_uuid(),$1,$2,$3,'Bulk '||i,'/home/synthetic/team/'||i,
                  '/home/synthetic','[]',i::text,'private-fingerprint'
           FROM generate_series(1,502) i RETURNING id
         )
         INSERT INTO code_grants(id,workspace_id,agent_id,mode)
         SELECT gen_random_uuid(),id,$4,'read' FROM extra",
    )
    .bind(connection)
    .bind(agent)
    .bind(owner)
    .bind(peer)
    .execute(&mut *tx)
    .await?;
    assert_eq!(matching(&mut tx, peer, "Bulk ", 0, 502).await?.len(), 502);
    assert!(matching(&mut tx, agent, "Bulk ", 0, 502).await?.is_empty());
    assert!(directory(&mut tx, peer, Some(id), "", 0, 1).await?.is_empty());
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM public.code_sessions WHERE workspace_id=ANY($1))"
    )
    .bind(&ids)
    .fetch_one(&mut *tx)
    .await?);
    tx.rollback().await?;
    Ok(())
}
