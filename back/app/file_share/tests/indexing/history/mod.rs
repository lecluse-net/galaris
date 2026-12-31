use super::*;
use crate::app::file_share::test_support::{agent, user};
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_file_index_history_keeps_current_root_pending_work_and_shared_passages()
-> Result<(), sqlx::Error> {
    let pool =
        PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap()).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (owner, _) = user(&pool, &[]).await;
    let agent = agent(&pool, owner).await;
    let mut tx = pool.begin().await?;
    let code = format!("index-{}", Uuid::new_v4().simple());
    let connection:i32=sqlx::query_scalar("WITH service AS (
        INSERT INTO public.services(code,label,description,connection_schema)
        VALUES($1,$1,'Synthetic history','{}') RETURNING id
    ) INSERT INTO public.connections(agent_id,service_id,active) SELECT $2,id,true FROM service RETURNING id")
        .bind(&code).bind(agent).fetch_one(&mut *tx).await?;
    let stamp: String = sqlx::query_scalar(concat!(
        include_str!(concat!(env!("OUT_DIR"), "/live_bindings.sql")),
        "SELECT binding_stamp FROM live_bindings WHERE connection_id=$2"
    ))
    .bind(agent)
    .bind(connection)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO public.file_index_runs
        (id,agent_id,connection_id,binding_stamp,runtime,root_uri,status,frontier,started_at,updated_at,
         next_attempt_at,scanned,directories,attempts,max_entries,max_depth)
        SELECT gen_random_uuid(),$1,$2,$3,'internal',$4||'://'||suffix,status,'[]',
            now()-age*interval '1 day',now()-age*interval '1 day',now(),age,0,0,100,10
        FROM (VALUES (45,'success',''),(40,'success',''),(39,'error','sub'),(38,'retry','sub'),(1,'error','sub')) t(age,status,suffix)")
        .bind(agent).bind(connection).bind(&stamp).bind(&code).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.file_observation_repairs
        (id,agent_id,binding_stamp,runtime,started_at,payload,status,attempts,next_attempt_at)
        SELECT gen_random_uuid(),$1,$2,'internal',now()-interval '31 days','{}',status,1,now()
        FROM (VALUES ('error'),('pending')) repairs(status)",
    )
    .bind(agent)
    .bind(&stamp)
    .execute(&mut *tx)
    .await?;
    let content = Uuid::new_v4();
    sqlx::query("INSERT INTO public.resource_index_contents(id,analysis_key,content_hash,generated_summary,generated_keywords)
        VALUES($1,$1::uuid::text,'version','Synthetic','[]')")
        .bind(content).execute(&mut *tx).await?;
    let entry:Uuid=sqlx::query_scalar("INSERT INTO public.file_catalog_entries
        (id,agent_id,connection_id,binding_stamp,runtime,uri,uri_key,generation,descriptor,notes,source_version,
         enrichment_text,present,operation_started_at,last_seen_at)
        VALUES(gen_random_uuid(),$1,$2,$3,'internal',$4,'key',1,'{}','','version','',true,now(),now()) RETURNING id")
        .bind(agent).bind(connection).bind(&stamp).bind(format!("{code}://entry")).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO public.resource_index_sources(id,source_kind,source_key,uri,fingerprint,content_id)
        VALUES(gen_random_uuid(),'file',$1,$2,'version',$3),
              (gen_random_uuid(),'document',gen_random_uuid(),'document://stale','old',$3)")
        .bind(entry).bind(format!("{code}://entry")).bind(content).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.resource_index_passages(id,content_id,position,locator,text)
        VALUES(gen_random_uuid(),$1,0,'{}','Synthetic passage')",
    )
    .bind(content)
    .execute(&mut *tx)
    .await?;
    prune(&mut tx).await?;
    let runs = sqlx::query_scalar::<_, i32>(
        "SELECT scanned FROM public.file_index_runs WHERE agent_id=$1 ORDER BY scanned",
    )
    .bind(agent)
    .fetch_all(&mut *tx)
    .await?;
    assert_eq!(runs, vec![1, 38, 40]);
    let repairs = sqlx::query_scalar::<_, String>(
        "SELECT status FROM public.file_observation_repairs WHERE agent_id=$1",
    )
    .bind(agent)
    .fetch_all(&mut *tx)
    .await?;
    assert_eq!(repairs, vec!["pending"]);
    let sources=sqlx::query_scalar::<_,Uuid>("SELECT s.source_key FROM public.resource_index_sources s JOIN public.resource_index_passages p ON p.content_id=s.content_id WHERE s.content_id=$1")
        .bind(content).fetch_all(&mut *tx).await?;
    assert_eq!(sources, vec![entry]);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&mut *tx)
        .await?;
    prune(&mut tx).await?;
    let removed: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM public.resource_index_contents WHERE id=$1)
        AND NOT EXISTS(SELECT FROM public.resource_index_passages WHERE content_id=$1)
        AND NOT EXISTS(SELECT FROM public.file_index_runs WHERE agent_id=$2 AND scanned=40)",
    )
    .bind(content)
    .bind(agent)
    .fetch_one(&mut *tx)
    .await?;
    assert!(removed);
    tx.rollback().await
}
