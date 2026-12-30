use super::*;
use crate::core::{database, settings::Settings};
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_dream_resource_counts_follow_revision_subjects_and_complete_indexes()
-> Result<(), Box<dyn std::error::Error>> {
    let env = Settings::from_env()?;
    assert_eq!(env.app_env, "test");
    assert_eq!(env.database.name, "rust_test");
    let pool = database::pool(&env.database);
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let key = Uuid::new_v4().simple().to_string().repeat(2);
    let model = Some(key.as_str());
    let base = pending(&mut tx, model).await?;
    let delta = |values: [i64; 5]| std::array::from_fn::<_, 5, _>(|i| values[i] - base[i]);
    let text = Uuid::new_v4();
    let data = Uuid::new_v4();
    let map = Uuid::new_v4();
    for (id, format, media) in [
        (text, "text", "text/html"),
        (map, "mindmap", "application/vnd.galaris.mindmap+json"),
        (data, "data", "application/json"),
    ] {
        sqlx::query(
            "WITH config AS (INSERT INTO public.share_configs(id,resource_kind)
                VALUES(gen_random_uuid(),'document') RETURNING id)
             INSERT INTO public.documents(id,share_id,share_kind,title,provider_code,resource_id,
                 content,content_hash,document_format,media_type,summary_pending,revision,lock_version,created_at)
             SELECT $1,id,'document','Synthetic resource','native',$1::uuid::text,
                 '[]',repeat('a',64),$2,$3,true,3,7,now()-interval '10 minutes' FROM config",
        )
        .bind(id).bind(format).bind(media).execute(&mut *tx).await?;
    }
    assert_eq!(delta(pending(&mut tx, model).await?), [2, 1, 1, 2, 1]);
    assert_eq!(pending(&mut tx, None).await?[2], 0);
    sqlx::query("UPDATE public.documents SET created_at=now() WHERE id=$1")
        .bind(map)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO public.document_automation_jobs(id,kind,idempotency_key,status)
        VALUES(gen_random_uuid(),'document_revision',concat('document_revision:', $1::uuid),'error')")
        .bind(data).execute(&mut *tx).await?;
    assert_eq!(delta(pending(&mut tx, model).await?), [1, 0, 1, 1, 0]);
    sqlx::query(
        "UPDATE public.document_automation_jobs SET status='success'
        WHERE idempotency_key=concat('document_revision:', $1::uuid)",
    )
    .bind(data)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.dream_receipts(id,mechanism_key,subject_kind,subject_id,status)
        SELECT gen_random_uuid(),k.mechanism,k.kind,k.subject,'retry' FROM public.documents d
        CROSS JOIN LATERAL (VALUES
            ('resource.summarize_document','document',concat(d.id,':7')),
            ('topic.classify_document','document',concat(d.id,':3:',d.created_at))
        ) k(mechanism,kind,subject) WHERE d.id=$1",
    )
    .bind(text)
    .execute(&mut *tx)
    .await?;
    assert_eq!(delta(pending(&mut tx, model).await?), [0, 1, 1, 0, 1]);
    let index: Uuid = sqlx::query_scalar(
        "INSERT INTO public.dataset_search_indexes(id,dataset_id,source_revision,source_title,
           source_keywords,source_summary,model_key,dimensions,chunk_count)
         SELECT gen_random_uuid(),id,revision,title,keywords,'',$2,2,1 FROM public.documents
         WHERE id=$1 RETURNING id",
    )
    .bind(data)
    .bind(&key)
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(delta(pending(&mut tx, model).await?)[2], 1);
    sqlx::query("INSERT INTO public.dataset_search_chunks(id,index_id,chunk_index,json_pointer,text,embedding)
        VALUES(gen_random_uuid(),$1,0,'','Synthetic','[1,0,0]')")
        .bind(index).execute(&mut *tx).await?;
    assert_eq!(delta(pending(&mut tx, model).await?)[2], 1);
    sqlx::query("UPDATE public.dataset_search_indexes SET dimensions=3 WHERE id=$1")
        .bind(index)
        .execute(&mut *tx)
        .await?;
    assert_eq!(delta(pending(&mut tx, model).await?)[2], 0);
    sqlx::query("UPDATE public.documents SET summary_content='New summary' WHERE id=$1")
        .bind(data)
        .execute(&mut *tx)
        .await?;
    assert_eq!(delta(pending(&mut tx, model).await?)[2], 1);
    sqlx::query(
        "INSERT INTO public.dream_receipts(id,mechanism_key,subject_kind,subject_id,status)
        SELECT gen_random_uuid(),k.mechanism,'dataset',k.subject,'success' FROM public.documents d
        CROSS JOIN LATERAL (VALUES
            ('resource.summarize_dataset',concat(d.id,':7')),
            ('topic.classify_dataset',concat(d.id,':7:',d.created_at)),
            ('resource.index_dataset',concat(d.id,':7:',$2::text))
        ) k(mechanism,subject) WHERE d.id=$1",
    )
    .bind(data)
    .bind(&key)
    .execute(&mut *tx)
    .await?;
    assert_eq!(delta(pending(&mut tx, model).await?), [0; 5]);
    sqlx::query("UPDATE public.documents SET lock_version=8 WHERE id IN ($1,$2)")
        .bind(text)
        .bind(data)
        .execute(&mut *tx)
        .await?;
    assert_eq!(delta(pending(&mut tx, model).await?), [1, 1, 1, 0, 1]);
    tx.rollback().await?;
    Ok(())
}
