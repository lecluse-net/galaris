//! Observations only. Each enabled attachment mechanism independently owns
//! its receipts, even where text extraction and document analysis overlap.
use crate::{app::contact::reconciliation, core::params};
use sqlx::PgConnection;
use std::collections::BTreeSet;

const MECHANISMS: [(&str, &str); 4] = [
    ("memory.attachment_text", "DREAM_ATTACHMENT_TEXT_ENABLED"),
    (
        "memory.attachment_document",
        "DREAM_ATTACHMENT_DOCUMENT_ENABLED",
    ),
    ("memory.attachment_image", "DREAM_ATTACHMENT_IMAGE_ENABLED"),
    ("memory.attachment_video", "DREAM_ATTACHMENT_VIDEO_ENABLED"),
];

pub(super) async fn counts(
    db: &mut PgConnection,
) -> Result<(i64, Vec<(&'static str, i64)>), sqlx::Error> {
    // Capture controls scheduling. Monitoring still reports unresolved pairs
    // when capture is off, excluding every previously observed fingerprint.
    let handled: BTreeSet<_> = sqlx::query_scalar::<_, String>(
        "SELECT subject_id FROM public.dream_receipts WHERE mechanism_key='contact.reconcile'",
    )
    .fetch_all(&mut *db)
    .await?
    .into_iter()
    .collect();
    let contacts = i64::try_from(reconciliation::count(db, &handled).await?)
        .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
    let settings = params::stored_values_in(&mut *db, &MECHANISMS.map(|(_, name)| name)).await?;
    let enabled = MECHANISMS.map(|(_, name)| {
        params::normalized_runtime_value(name, settings.get(name).and_then(|v| v.as_deref()))
            .as_deref()
            == Some("true")
    });
    let pending = if enabled.contains(&true) {
        sqlx::query_as::<_, (i64, i64, i64, i64)>(include_str!("attachments.sql"))
            .bind(MECHANISMS.map(|(key, _)| key).as_slice())
            .bind(enabled.as_slice())
            .fetch_one(&mut *db)
            .await?
    } else {
        (0, 0, 0, 0)
    };
    Ok((
        contacts,
        MECHANISMS
            .into_iter()
            .map(|(key, _)| key)
            .zip([pending.0, pending.1, pending.2, pending.3])
            .collect(),
    ))
}

#[cfg(test)]
pub(in crate::app::dream::scheduler) async fn verify(
    db: &mut PgConnection,
    document: uuid::Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.params(name,value)
         SELECT setting,'true' FROM unnest($1::text[]) setting
         ON CONFLICT(name) DO UPDATE SET value=excluded.value",
    )
    .bind(MECHANISMS.map(|(_, name)| name).as_slice())
    .execute(&mut *db)
    .await?;
    let (contacts, baseline) = counts(db).await?;
    let agent =
        sqlx::query_scalar::<_, i32>("SELECT owner_agent_id FROM public.documents WHERE id=$1")
            .bind(document)
            .fetch_one(&mut *db)
            .await?;
    sqlx::query(
        "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash,
            source_managed,managed_source_kind,managed_source_ref,read_only)
         SELECT gen_random_uuid(),$1,gen_random_uuid()::text,title,repeat('0',64),
            true,'messenger_contact',gen_random_uuid()::text,true
         FROM (VALUES ('Contact — Cassia Field'),('Contact — Field Cassia')) names(title)",
    )
    .bind(agent)
    .execute(&mut *db)
    .await?;
    let pdf = uuid::Uuid::new_v4();
    sqlx::query(
        "WITH file AS (
             INSERT INTO public.files(id,name,media_type,size_bytes,sha256,backend,storage_key)
             VALUES ($1,'Fixture.PDF','application/octet-stream',1,repeat('d',64),'disk',$1::uuid::text)
             RETURNING id
         ), companion AS (
             INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,content_hash,
                 node_kind,file_media_type,size_bytes,source_managed,managed_source_kind,managed_source_ref,read_only)
             VALUES ($1,$2,gen_random_uuid()::text,'Fixture.PDF',repeat('0',64),
                     'attachment','application/octet-stream',0,true,'attachment',$1::uuid::text,true)
             RETURNING id
         )
         INSERT INTO public.document_attachments(id,document_id,memory_item_id,active)
         SELECT file.id,$3,companion.id,true FROM file,companion",
    )
    .bind(pdf)
    .bind(agent)
    .bind(document)
    .execute(&mut *db)
    .await?;
    let mut expected = baseline.clone();
    expected[0].1 += 1;
    expected[1].1 += 1;
    assert_eq!(counts(db).await?, (contacts + 1, expected.clone()));
    let pair = reconciliation::candidates(db, &BTreeSet::new(), usize::MAX)
        .await?
        .into_iter()
        .find(|pair| pair.agent_id == agent)
        .expect("fixture contact pair");
    sqlx::query(
        "INSERT INTO public.dream_receipts(id,mechanism_key,subject_kind,subject_id,status)
         SELECT gen_random_uuid(),'memory.attachment_text','attachment',concat(id,':',revision),'error'
         FROM public.memory_items WHERE id=$1
         UNION ALL SELECT gen_random_uuid(),'contact.reconcile','contact_pair',$2,'success'",
    )
    .bind(pdf)
    .bind(pair.fingerprint)
    .execute(&mut *db)
    .await?;
    expected[0].1 -= 1;
    assert_eq!(counts(db).await?, (contacts, expected.clone()));
    sqlx::query("UPDATE public.memory_items SET revision=revision+1 WHERE id=$1")
        .bind(pdf)
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "UPDATE public.params SET value='false' WHERE name='DREAM_ATTACHMENT_DOCUMENT_ENABLED'",
    )
    .execute(&mut *db)
    .await?;
    expected[0].1 += 1;
    expected[1].1 = 0;
    assert_eq!(counts(db).await?, (contacts, expected));
    Ok(())
}
