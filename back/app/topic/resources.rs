//! Topic metadata exposed to an agent through File Sharing.
//! A Topic account does not grant access to the records attached to it.
use super::read::Topic;
use crate::app::harness::contracts::InferenceError;
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) async fn fetch(tx: &mut Tx<'_>, agent: i32, id: Uuid) -> Result<Value, InferenceError> {
    rows(tx, agent, Some(id), "", 0, 1)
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
    rows(tx, agent, None, query, offset, limit).await
}

async fn rows(
    tx: &mut Tx<'_>,
    agent: i32,
    id: Option<Uuid>,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, InferenceError> {
    // Hold one live account through the caller's transaction. Lack of access
    // produces an empty directory and does not reveal whether a given ID exists.
    let topics = sqlx::query_as::<_, Topic>(
        "WITH account AS MATERIALIZED (
            SELECT c.id FROM public.connections c
            JOIN public.services s ON s.id=c.service_id AND s.code='topic'
            JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
            JOIN public.users u ON u.id=a.user_id AND u.is_active AND NOT u.invitation_pending
            WHERE c.agent_id=$1 AND c.active
            ORDER BY c.id LIMIT 1 FOR SHARE OF a,u,c,s
         )
         SELECT t.id,t.revision,t.title,t.description,t.keywords,t.memory_item_id,t.created_at,t.updated_at
         FROM account CROSS JOIN public.topics t
         WHERE t.deleted_at IS NULL AND ($2::uuid IS NULL OR t.id=$2)
           AND ($3::text='' OR strpos(lower(t.title),lower($3))>0
                OR strpos(lower(t.description),lower($3))>0)
         ORDER BY t.title,t.id OFFSET $4 LIMIT $5 FOR SHARE OF t",
    )
    .bind(agent)
    .bind(id)
    .bind(query)
    .bind(offset.max(0))
    .bind(limit.clamp(0, 501))
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    topics
        .into_iter()
        .map(|topic| serde_json::to_value(topic).map_err(|_| InferenceError::Storage))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{database, settings::Settings};
    use serde_json::json;

    #[tokio::test]
    #[ignore = "requires synchronized disposable PostgreSQL"]
    async fn postgres_topic_directory_limits_metadata_and_rechecks_account_access()
    -> Result<(), Box<dyn std::error::Error>> {
        let env = Settings::from_env()?;
        assert_eq!(env.app_env, "test");
        assert_eq!(env.database.name, "rust_test");
        let pool = database::pool(&env.database);
        let mut tx = pool.begin().await?;
        let nonce = Uuid::new_v4().simple().to_string();
        let agents: Vec<i32> = sqlx::query_scalar(
            "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','N') RETURNING id),
                  manager AS (INSERT INTO public.users(email,hashed_password,is_active)
                      VALUES($1,'unused',true) RETURNING id)
             INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
             SELECT concat('topic-',n,'-',$2::text),manager.id,title.id,'Synthetic','Operator'
             FROM manager,title,generate_series(1,2) n RETURNING id",
        )
        .bind(format!("topic-{nonce}@example.invalid"))
        .bind(&nonce)
        .fetch_all(&mut *tx)
        .await?;
        let (reader, peer) = (agents[0], agents[1]);
        let account: i32 = sqlx::query_scalar(
            "INSERT INTO public.connections(agent_id,service_id,active)
             SELECT $1,id,true FROM public.services WHERE code='topic' RETURNING id",
        )
        .bind(reader)
        .fetch_one(&mut *tx)
        .await?;
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let term = format!("{nonce}%_");
        sqlx::query(
            "INSERT INTO public.topics(id,title,description,keywords,revision,metadata,deleted_at)
             VALUES($1,'Alpha '||$3::text,'Public description','[\"public\"]',7,$4,NULL),
                   ($2,'Beta '||$5::text,upper($3),'[]',2,'{}',NULL),
                   (gen_random_uuid(),'Extra '||$5,'Other','[]',1,'{}',NULL),
                   (gen_random_uuid(),'Deleted '||$3,'Hidden','[]',1,'{}',now())",
        )
        .bind(first)
        .bind(second)
        .bind(&term)
        .bind(json!({"private":"internal-marker"}))
        .bind(format!("{nonce}xy"))
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO public.work(id,agent_id,label,ai,cost,topic_id)
            VALUES(gen_random_uuid(),$1,'Private related work',false,0,$2)",
        )
        .bind(peer)
        .bind(first)
        .execute(&mut *tx)
        .await?;

        let topic = fetch(&mut tx, reader, first).await?;
        assert_eq!(topic["revision"], 7);
        assert_eq!(topic["title"], format!("Alpha {term}"));
        assert_eq!(topic["keywords"], json!(["public"]));
        assert_eq!(topic["description"], "Public description");
        assert!(!topic.to_string().contains("internal-marker"));
        assert!(!topic.to_string().contains("Private related work"));
        assert!(topic.get("metadata").is_none());
        assert_eq!(matching(&mut tx, reader, &term, 0, 1).await?, vec![topic]);
        let tail = matching(&mut tx, reader, &term, 1, 501).await?;
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0]["id"], json!(second));
        assert_eq!(
            fetch(&mut tx, peer, first).await,
            Err(InferenceError::Forbidden)
        );
        assert!(matching(&mut tx, peer, "", 0, 10).await?.is_empty());

        sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
            .bind(account)
            .execute(&mut *tx)
            .await?;
        assert_eq!(
            fetch(&mut tx, reader, first).await,
            Err(InferenceError::Forbidden)
        );
        assert!(matching(&mut tx, reader, &term, 1, 501).await?.is_empty());
        tx.rollback().await?;
        Ok(())
    }
}
