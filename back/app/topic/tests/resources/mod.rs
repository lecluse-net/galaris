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
    let page = browse_files(&mut tx, reader, None, &term, 1, 1).await?;
    assert_eq!(page.len(), 1);
    assert_eq!(page[0]["id"], json!(second));
    assert!(page[0]["description"].is_null());
    let id = first.to_string();
    let detail = browse_files(&mut tx, reader, Some(&id), "", 0, 1).await?;
    assert_eq!(detail[0]["description"], "Public description");
    assert!(detail[0].get("metadata").is_none());

    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(account)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        fetch(&mut tx, reader, first).await,
        Err(InferenceError::Forbidden)
    );
    assert!(matching(&mut tx, reader, &term, 1, 501).await?.is_empty());
    assert!(browse_files(&mut tx, reader, Some(&id), "", 0, 1).await?.is_empty());
    tx.rollback().await?;
    Ok(())
}
