//! Metadata for registered checkouts. File Sharing admits the operation and
//! Code rechecks the exact agent grant without opening a Console or editor.
use super::repositories;
use crate::app::harness::contracts::InferenceError;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(sqlx::FromRow)]
struct Checkout {
    id: Uuid,
    home: String,
    root: String,
    branch: Option<String>,
    head: Option<String>,
}

impl Checkout {
    fn metadata(self) -> Result<Value, InferenceError> {
        let label = repositories::label(&self.home, &self.root)
            .filter(|path| !path.split('/').any(|part| part == ".."))
            .ok_or(InferenceError::Forbidden)?;
        Ok(json!({
            "id": self.id,
            "label": label,
            "branch": self.branch,
            "head": self.head,
            "uri": format!("galaris://code/{}", self.id),
            "description": "Current shared Git checkout; this reference is not a historical snapshot."
        }))
    }
}

async fn visible(
    tx: &mut Tx<'_>,
    agent: i32,
    id: Option<Uuid>,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, InferenceError> {
    // The stored label is the searchable repository name. Only the path
    // relative to the registered home is displayed. Neither a human grant
    // nor ownership of the Console substitutes for an agent grant.
    sqlx::query_as::<_, Checkout>(
        "SELECT w.id,w.home,w.root,w.branch,w.head
         FROM public.code_workspaces w
         JOIN public.code_grants g ON g.workspace_id=w.id AND g.agent_id=$1
         JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
         JOIN public.users u ON u.id=a.user_id AND u.is_active AND NOT u.invitation_pending
         WHERE ($2::uuid IS NULL OR w.id=$2) AND g.mode IN ('read','edit')
           AND ($3='' OR strpos(lower(w.label), lower($3))>0)
         ORDER BY w.created_at DESC,w.id OFFSET $4 LIMIT $5
         FOR SHARE OF g,w,a,u",
    )
    .bind(agent)
    .bind(id)
    .bind(query)
    .bind(offset.max(0))
    .bind(limit.clamp(1, 501))
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?
    .into_iter()
    .map(Checkout::metadata)
    .collect()
}

pub(crate) async fn fetch(
    tx: &mut Tx<'_>,
    agent: i32,
    id: Uuid,
) -> Result<Value, InferenceError> {
    visible(tx, agent, Some(id), "", 0, 1)
        .await?
        .pop()
        .ok_or(InferenceError::Forbidden)
}

pub(crate) async fn matching(
    tx: &mut Tx<'_>,
    agent: i32,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, InferenceError> {
    visible(tx, agent, None, query, offset, limit).await
}

#[cfg(test)]
mod tests {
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
        assert!(!sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.code_sessions WHERE workspace_id=ANY($1))"
        )
        .bind(&ids)
        .fetch_one(&mut *tx)
        .await?);
        tx.rollback().await?;
        Ok(())
    }
}
