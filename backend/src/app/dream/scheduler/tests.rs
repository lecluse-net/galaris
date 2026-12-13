use super::*;
use crate::core::{database, settings::Settings as Environment};

#[tokio::test]
#[ignore = "requires a synchronized disposable PostgreSQL database"]
async fn postgres_dream_scheduler_pauses_reclaims_and_projects_once()
-> Result<(), Box<dyn std::error::Error>> {
    let env = Environment::from_env()?;
    assert_eq!(env.app_env, "test");
    assert_eq!(env.database.name, "rust_test");
    let pool = database::pool(&env.database);
    let mut tx = pool.begin().await?;
    // Keep the global activity and candidate set independent of previous synthetic tests.
    // All fixture changes, including this isolation, disappear on rollback.
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE public.work SET paused=true WHERE status IN ('CREATE','EXEC','DISPATCH','PLAN') AND NOT paused").execute(&mut *tx).await?;
    sqlx::query("UPDATE public.voice_sessions SET status='COMPLETED' WHERE status='ACTIVE'")
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE public.dream_receipts SET status='error' WHERE mechanism_key=$1 AND status IN ('running','retry')").bind(KEY).execute(&mut *tx).await?;
    sqlx::query("UPDATE public.memory_items SET deleted_at=now() WHERE node_kind='document' AND deleted_at IS NULL").execute(&mut *tx).await?;
    sqlx::query("UPDATE public.document_tags SET deleted_at=now() WHERE deleted_at IS NULL")
        .execute(&mut *tx)
        .await?;
    let source = Uuid::new_v4();
    let folder = Uuid::new_v4();
    let (agent,user)=sqlx::query_as::<_,(i32,i32)>(
  "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id),
   usr AS (INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id)
   INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
   SELECT $2,usr.id,title.id,'Ana','Field' FROM title,usr RETURNING id,user_id"
 ).bind(format!("dream-{source}@example.invalid")).bind(format!("dream-{}",source.simple())).fetch_one(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.work(id,label,agent_id,requester_user_id,ai,cost,objective,status)
   VALUES($1,'Synthetic',$2,$3,false,0,'Synthetic objective','CREATE')",
    )
    .bind(source)
    .bind(agent)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    sqlx::query("WITH shares AS (INSERT INTO public.share_configs(id,resource_kind)
   VALUES(gen_random_uuid(),'document') RETURNING id)
   INSERT INTO public.documents(id,share_id,share_kind,title,owner_agent_id,provider_code,resource_id,content,
   content_hash,media_type,size_bytes,summary_pending)
   SELECT $1,id,'document','Synthetic source',$2,'native',$3,'<p>Synthetic</p>',repeat('a',64),'text/html',16,true FROM shares")
   .bind(source).bind(agent).bind(source.to_string()).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content_hash,content,node_kind)
    VALUES($1,$2,$3,repeat('a',64),'existing summary','document')")
   .bind(source).bind(agent).bind(source.to_string()).execute(&mut *tx).await?;
    sqlx::query(
        "WITH shares AS (INSERT INTO public.share_configs(id,resource_kind)
    VALUES(gen_random_uuid(),'document') RETURNING id)
    INSERT INTO public.document_tags(id,user_id,name,share_id,share_kind)
    SELECT $1,$2,'Synthetic folder',id,'document' FROM shares",
    )
    .bind(folder)
    .bind(user)
    .execute(&mut *tx)
    .await?;
    let mut config = settings(&mut tx).await?;
    assert!(config.enabled);
    assert!(select(&mut tx, &config).await?.0.is_none());
    sqlx::query("UPDATE public.work SET next_attempt_at=now()+interval '1 hour' WHERE id=$1")
        .bind(source)
        .execute(&mut *tx)
        .await?;
    assert!(idle(&mut tx).await?);
    config.enabled = false;
    assert!(select(&mut tx, &config).await?.0.is_none());
    config.enabled = true;
    let first = select(&mut tx, &config).await?.0.unwrap();
    assert_eq!(first.identity(), Some(source));
    assert!(select(&mut tx, &config).await?.0.is_none());
    let mut competitor = pool.begin().await?;
    assert!(select(&mut competitor, &config).await?.0.is_none());
    competitor.rollback().await?;
    sqlx::query("WITH s AS (INSERT INTO public.services(code,label,description,connection_schema)
     VALUES($1,'Synthetic voice','','{}') RETURNING id),
     c AS (INSERT INTO public.connections(service_id,agent_id,active,singleton_key)
     SELECT id,$2,false,0 FROM s RETURNING id),
     r AS (INSERT INTO public.messenger_rooms(id,connection_id,external_id,label,kind,conversation_type)
     SELECT gen_random_uuid(),id,'fixture','Synthetic room','direct','audio' FROM c RETURNING id)
     INSERT INTO public.voice_sessions(id,messenger_room_id,started_at) SELECT $3,id,now() FROM r")
    .bind(format!("voice-{}",source.simple())).bind(agent).bind(source).execute(&mut *tx).await?;
    assert!(!apply(&mut tx, &first).await.unwrap());
    settle(&mut tx, &first, config.attempts, true).await?;
    assert!(select(&mut tx, &config).await?.0.is_none());
    sqlx::query("UPDATE public.voice_sessions SET status='COMPLETED' WHERE id=$1")
        .bind(source)
        .execute(&mut *tx)
        .await?;
    let resumed = select(&mut tx, &config).await?.0.unwrap();
    assert_eq!(resumed.id, first.id);
    assert_ne!(resumed.lease_token, first.lease_token);
    assert!(!apply(&mut tx, &first).await.unwrap());
    sqlx::query(
        "UPDATE public.dream_receipts SET lease_expires_at=now()-interval '1 minute' WHERE id=$1",
    )
    .bind(first.id)
    .execute(&mut *tx)
    .await?;
    let recovered = select(&mut tx, &config).await?.0.unwrap();
    assert_eq!(recovered.id, first.id);
    assert!(apply(&mut tx, &recovered).await.unwrap());
    settle(&mut tx, &resumed, config.attempts, false).await?;
    let receipt: (String, i32, i32, Option<Uuid>) = sqlx::query_as(
        "SELECT status,attempts,result_count,lease_token FROM public.dream_receipts WHERE id=$1",
    )
    .bind(first.id)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(receipt, ("success".into(), 2, 1, None));
    let next = select(&mut tx, &config).await?.0.unwrap();
    assert_eq!(next.identity(), Some(folder));
    assert!(apply(&mut tx, &next).await.unwrap());
    assert!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.document_tags t JOIN public.memory_items m
    ON m.id=t.memory_item_id WHERE t.id=$1 AND m.owner_user_id=$2 AND m.node_kind='folder' AND m.deleted_at IS NULL)")
    .bind(folder).bind(user).fetch_one(&mut *tx).await?);
    assert!(select(&mut tx, &config).await?.1);
    sqlx::query("UPDATE public.memory_items SET lock_version=lock_version+1 WHERE id=$1")
        .bind(source)
        .execute(&mut *tx)
        .await?;
    let changed = select(&mut tx, &config).await?.0.unwrap();
    assert_ne!(first.id, changed.id);
    sqlx::query("UPDATE public.dream_receipts SET prepared_payload=$2 WHERE id=$1")
        .bind(changed.id)
        .bind(json!({"identity":folder}))
        .execute(&mut *tx)
        .await?;
    assert!(!apply(&mut tx, &changed).await.unwrap());
    settle(&mut tx, &changed, config.attempts, false).await?;
    assert!(select(&mut tx, &config).await?.1);
    sqlx::query("UPDATE public.dream_receipts SET attempts=$2 WHERE id=$1")
        .bind(changed.id)
        .bind(config.attempts)
        .execute(&mut *tx)
        .await?;
    assert!(select(&mut tx, &config).await?.1);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM public.dream_receipts WHERE id=$1")
            .bind(changed.id)
            .fetch_one(&mut *tx)
            .await?,
        "error"
    );
    tx.rollback().await?;
    Ok(())
}
