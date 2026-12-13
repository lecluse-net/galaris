use super::*;
use crate::core::{database, settings::Settings};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_dream_file_counters_track_the_current_cursor_binding_and_derivative()
-> Result<(), Box<dyn std::error::Error>> {
    let env = Settings::from_env()?;
    assert_eq!(env.app_env, "test");
    assert_eq!(env.database.name, "rust_test");
    let pool = database::pool(&env.database);
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let run = Uuid::new_v4();
    let code = format!("source-{}", run.simple());
    let agent:i32=sqlx::query_scalar(
      "WITH title AS (INSERT INTO public.titles(label,gender) VALUES('Synthetic','F') RETURNING id),
       usr AS (INSERT INTO public.users(email,hashed_password,is_active) VALUES($1,'synthetic',true) RETURNING id)
       INSERT INTO public.agents(code,user_id,title_id,first_name,last_name)
       SELECT $2,usr.id,title.id,'Ana','Field' FROM title,usr RETURNING id")
       .bind(format!("{code}@example.invalid")).bind(&code).fetch_one(&mut *tx).await?;
    let [catalogue, index, thumbs] = counts(&mut tx).await?;
    let frame = json!({"uri":"test://documents/","cursor":"page","_dream_identity":"saved"});
    sqlx::query("INSERT INTO public.file_index_runs
        (id,agent_id,binding_stamp,runtime,root_uri,status,frontier,started_at,updated_at,
         next_attempt_at,scanned,directories,attempts,max_entries,max_depth)
        VALUES ($1,$2,'synthetic','internal','test://','running',$3,now(),now(),now(),1,1,1,100,10)")
        .bind(run).bind(agent).bind(json!([frame,{"uri":"test://other/"}])).execute(&mut *tx).await?;
    assert_eq!(counts(&mut tx).await?, [catalogue + 2, index, thumbs]);
    let subject = format!("{run}:saved");
    sqlx::query("INSERT INTO public.dream_receipts(id,mechanism_key,subject_kind,subject_id,status,prepared_payload)
     VALUES($1,'memory.file_catalogue','file_directory',$2,'retry',$3)")
        .bind(run).bind(&subject).bind(json!({"discovery":{"identity":subject,"run_id":run}})).execute(&mut *tx).await?;
    assert_eq!(counts(&mut tx).await?[0], catalogue + 1);
    sqlx::query("UPDATE public.dream_receipts SET status='error' WHERE id=$1")
        .bind(run)
        .execute(&mut *tx)
        .await?;
    assert_eq!(counts(&mut tx).await?[0], catalogue);
    sqlx::query("UPDATE public.file_index_runs SET frontier=frontier-0 WHERE id=$1")
        .bind(run)
        .execute(&mut *tx)
        .await?;
    let connection:i32=sqlx::query_scalar("WITH service AS (
        INSERT INTO public.services(code,label,description,connection_schema) VALUES($1,'Synthetic source','','{}') RETURNING id)
        INSERT INTO public.connections(service_id,agent_id,active) SELECT id,$2,true FROM service RETURNING id")
        .bind(&code).bind(agent).fetch_one(&mut *tx).await?;
    let file = Uuid::new_v4();
    sqlx::query("WITH item AS (
        INSERT INTO public.memory_items(id,owner_agent_id,resource_id,content_hash)
        VALUES(gen_random_uuid(),$1,$2,repeat('0',64)) RETURNING id),
      location AS (
        INSERT INTO public.memory_urls(id,memory_node_id,url) SELECT gen_random_uuid(),item.id,$2 FROM item RETURNING id,url)
      INSERT INTO public.file_catalog_entries(id,agent_id,connection_id,binding_stamp,runtime,uri,
        uri_key,generation,descriptor,notes,enrichment_text,present,operation_started_at,last_seen_at,
        memory_url_id,source_version,fingerprint_version,file_sha256)
      SELECT $3,c.agent_id,c.id,
        encode(sha256(convert_to(jsonb_build_array(s.file_share_config,s.global_params,s.connection_schema,
          s.mcp_config,null)::text,'UTF8')),'hex'),'internal',location.url,repeat('d',64),1,$4,'','',
          true,now(),now(),location.id,'revision','revision',repeat('a',64)
      FROM public.connections c JOIN public.services s ON s.id=c.service_id CROSS JOIN location WHERE c.id=$5")
      .bind(agent).bind(format!("{code}://demo.txt")).bind(file)
      .bind(json!({"is_collection":false,"media_type":"text/plain","name":"demo.txt","size":20}))
      .bind(connection).execute(&mut *tx).await?;
    assert_eq!(
        counts(&mut tx).await?,
        [catalogue + 1, index + 1, thumbs + 1]
    );
    sqlx::query("INSERT INTO public.dream_receipts(id,mechanism_key,subject_kind,subject_id,status)
        SELECT gen_random_uuid(),'memory.file_thumbnails','file_thumbnail',
            concat('file:',id,':',encode(sha256(convert_to(source_version||':'||binding_stamp||':'||file_sha256,'UTF8')),'hex')),
            'success' FROM public.file_catalog_entries WHERE id=$1")
        .bind(file).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO public.dream_receipts(id,mechanism_key,subject_kind,subject_id,status)
        VALUES ($1,'resource.index_current_content','file',$2,'success')",
    )
    .bind(file)
    .bind(format!("file:{file}:revision"))
    .execute(&mut *tx)
    .await?;
    // A previous success alone does not establish that the current text is indexed.
    assert_eq!(counts(&mut tx).await?, [catalogue + 1, index + 1, thumbs]);
    sqlx::query("UPDATE public.dream_receipts SET status='retry' WHERE id=$1")
        .bind(file)
        .execute(&mut *tx)
        .await?;
    assert_eq!(counts(&mut tx).await?[1], index);
    sqlx::query("UPDATE public.file_catalog_entries SET descriptor=jsonb_set(descriptor,'{name}',to_jsonb('demo.svg'::text)) WHERE id=$1").bind(file).execute(&mut *tx).await?;
    assert_eq!(counts(&mut tx).await?[2], thumbs + 1);
    sqlx::query("UPDATE public.connections SET active=false WHERE id=$1")
        .bind(connection)
        .execute(&mut *tx)
        .await?;
    assert_eq!(counts(&mut tx).await?, [catalogue + 1, index, thumbs]);
    tx.rollback().await?;
    Ok(())
}
