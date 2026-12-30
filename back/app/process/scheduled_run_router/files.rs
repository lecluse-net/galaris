//! Run-owned manifest. The caller has authorized this run in the same snapshot.
//! Listing a URI does not grant permission to download its contents.
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

pub(super) async fn read(db: &mut PgConnection, run: Uuid, user: i32, global: bool, agent: Option<i32>, admin: bool) -> Result<Value, sqlx::Error> {
    let scope = super::super::run_access::file_scope();
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "{scope} SELECT coalesce(jsonb_agg(jsonb_strip_nulls(jsonb_build_object(
            'uri', link.uri, 'description', link.description,
            'filename', coalesce(stored.name, link.name), 'origin_uri', link.origin_uri,
            'content_type', stored.media_type, 'size', stored.size_bytes, 'sha256', stored.sha256
         )) ORDER BY link.position, link.created_at, link.id), '[]'::jsonb)
         FROM public.process_run_files link
         LEFT JOIN public.files stored ON stored.id=link.file_id AND stored.deleted_at IS NULL
         WHERE link.id IN (SELECT id FROM readable_files)",
    )))
    .bind(run).bind(user).bind(global).bind(agent).bind(admin)
    .fetch_one(db)
    .await
}

#[cfg(test)]
pub(super) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    base: &str,
    run: Uuid,
    owner: &str,
    reader: &str,
) {
    use serde_json::json;

    let file = Uuid::new_v4();
    let managed = format!("file://{file}");
    let source = format!("data://{}", Uuid::new_v4());
    let digest = "a".repeat(64);
    sqlx::query(
        "WITH stored AS (
            INSERT INTO public.files(id,name,media_type,size_bytes,sha256,backend,storage_key)
            VALUES($1,'report.txt','text/plain',0,$2,'disk',$3) RETURNING id
         )
         INSERT INTO public.process_run_files
            (id,run_id,file_id,uri,name,description,origin_uri,position,deleted_at)
         VALUES
            (gen_random_uuid(),$4,(SELECT id FROM stored),$5,'obsolete.txt','Output',$6,2,NULL),
            (gen_random_uuid(),$4,NULL,$6,'input.json',NULL,NULL,1,NULL),
            (gen_random_uuid(),$4,NULL,$6,'retired.json',NULL,NULL,0,now())",
    )
    .bind(file)
    .bind(&digest)
    .bind(format!("synthetic/{file}"))
    .bind(run)
    .bind(&managed)
    .bind(&source)
    .execute(pool)
    .await
    .unwrap();

    let endpoint = format!("{base}/internal/runs/{run}?page_size=1");
    for token in [owner, reader] {
        let detail = client
            .get(&endpoint)
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(
            detail["files"],
            json!([
                {"uri":source,"filename":"input.json"},
                {"uri":managed,"filename":"report.txt","description":"Output","origin_uri":source,
                 "content_type":"text/plain","size":0,"sha256":digest}
            ])
        );
    }
}
