use crate::app::dream::scheduler::directory::identity;
use futures_util::TryStreamExt;
use serde_json::Value;
use sqlx::PgConnection;
pub(super) async fn pending(db: &mut PgConnection) -> Result<i64, sqlx::Error> {
    // Only transfer the first frame of runs with a claim. A stale claim
    // must not hide another page, even when the directory URI is unchanged.
    let mut runs=sqlx::query_as::<_,(String,i32,i32,Option<Value>,Option<Value>)>(
        "WITH claims AS (
           SELECT prepared_payload#>>'{discovery,run_id}' AS run_id,
              jsonb_object_agg(prepared_payload#>>'{discovery,identity}',status) AS statuses
           FROM public.dream_receipts WHERE mechanism_key='memory.file_catalogue' AND subject_kind='file_directory'
             AND status IN ('running','retry','error') AND prepared_payload#>>'{discovery,identity}' IS NOT NULL
           GROUP BY 1)
         SELECT r.id::text, greatest(1,jsonb_array_length(r.frontier)), r.scanned,
             CASE WHEN c.statuses IS NOT NULL THEN coalesce(r.frontier->0,jsonb_build_object('uri',r.root_uri,'cursor',NULL)) END,
             c.statuses FROM public.file_index_runs r LEFT JOIN claims c ON c.run_id=r.id::text
         WHERE r.status IN ('queued','running','retry')").fetch(db);
    let mut total = 0i64;
    while let Some((id, size, scanned, frame, claims)) = runs.try_next().await? {
        let mut count = size;
        if let (Some(frame), Some(claims)) = (frame, claims) {
            let subject = format!("{id}:{}", identity(&frame, scanned));
            match claims[subject].as_str() {
                Some("error") => count = 0,
                Some(_) => count -= 1,
                None => {}
            }
        }
        total += i64::from(count);
    }
    Ok(total)
}

#[test]
fn dream_directory_identity_preserves_python_escapes_and_retry_cursor() {
    use sha2::{Digest, Sha256};
    let frame = serde_json::json!({"uri":"test://é/🌿","cursor":null,"depth":1});
    let source = r#"[{"cursor": null, "depth": 1, "uri": "test://\u00e9/\ud83c\udf3f"}, 9]"#;
    assert_eq!(identity(&frame, 9), hex::encode(Sha256::digest(source)));
    assert_eq!(
        identity(&serde_json::json!({"_dream_identity":"saved"}), 10),
        "saved"
    );
}
