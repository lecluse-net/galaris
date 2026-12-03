//! Public, ownerless managed Memory for a canonical Topic.

use std::collections::BTreeSet;

use galaris_database::{Error, Postgres, Row, Settings, Transaction, query, query_scalar};
use serde_json::json;

use super::agent_source_projection::{prepare, publish_projection_receipts, read_limit, redact};

type Tx<'a> = Transaction<'a, Postgres>;

pub struct Source<'a> {
    pub topic: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub keywords: &'a [String],
    pub language: &'a str,
    pub keywords_label: &'a str,
    pub pointed: Option<&'a str>,
    pub actor: i32,
}

/// Stage the Topic's native projection with the caller's row lock and
/// transaction. Never adopt an unrelated or externally stored resource.
pub async fn publish(
    tx: &mut Tx<'_>,
    settings: &Settings,
    source: Source<'_>,
) -> Result<String, Error> {
    let reference = format!("topic:{}", source.topic);
    let mut markdown = format!("# {}", source.title);
    if !source.description.is_empty() {
        markdown.push_str("\n\n");
        markdown.push_str(source.description);
    }
    if !source.keywords.is_empty() {
        markdown.push_str("\n\n");
        markdown.push_str(source.keywords_label);
        markdown.push_str(": ");
        markdown.push_str(&source.keywords.join(", "));
    }
    if redact(&markdown).as_deref() != Some(markdown.as_str()) {
        return Err(Error::Protocol(
            "The Topic projection contains unsafe material".into(),
        ));
    }
    let mut keys = BTreeSet::new();
    let keywords = source
        .keywords
        .iter()
        .filter_map(|raw| {
            let word: String = raw.trim().chars().take(100).collect();
            (!word.is_empty() && keys.insert(galaris_editorial::casefold(&word))).then_some(word)
        })
        .take(50)
        .collect::<Vec<_>>();
    let limit = read_limit(tx, settings).await.map_err(Error::Protocol)?;
    let rendered = prepare(
        source.title.to_owned(),
        markdown,
        &[],
        json!(keywords),
        json!({"memory_role":"topic", "topic_id":source.topic, "language":source.language}),
        format!("topic-{}.md", source.topic),
        limit,
    )
    .map_err(Error::Protocol)?;
    let mut rows = query(
        "SELECT id::text, topic_id::text, owner_agent_id, owner_user_id, node_kind,
                provider_code, source_managed, read_only, managed_source_kind, managed_source_ref, deleted_at IS NOT NULL AS retired,
                title, content_hash, content IS NULL AS missing_body,
                content_type, media_type, content_profile_version, semantic_fingerprint,
                metadata=$4::jsonb AS same_metadata, keywords=$5::jsonb AS same_keywords
         FROM public.memory_items
         WHERE id=$1::text::uuid OR topic_id=$2::text::uuid OR (managed_source_kind='topic' AND managed_source_ref=$3)
         ORDER BY id LIMIT 2 FOR UPDATE",
    ).bind(source.pointed).bind(source.topic).bind(&reference).bind(&rendered.metadata)
        .bind(&rendered.keywords).fetch_all(&mut **tx).await?;
    if rows.len() > 1 {
        return Err(Error::Protocol(
            "The Topic points to conflicting Memory projections".into(),
        ));
    }
    let (item, revision, enqueue) = if let Some(old) = rows.pop() {
        if old.try_get::<Option<&str>, _>("topic_id")? != Some(source.topic)
            || old.try_get::<Option<i32>, _>("owner_agent_id")?.is_some()
            || old.try_get::<Option<i32>, _>("owner_user_id")?.is_some()
            || old.try_get::<&str, _>("node_kind")? != "memory"
            || old.try_get::<&str, _>("provider_code")? != "native"
            || !old.try_get::<bool, _>("source_managed")?
            || old.try_get::<bool, _>("retired")?
            || old.try_get::<Option<&str>, _>("managed_source_kind")? != Some("topic")
            || old.try_get::<Option<&str>, _>("managed_source_ref")? != Some(reference.as_str())
        {
            return Err(Error::Protocol(
                "The Topic points to an incompatible Memory projection".into(),
            ));
        }
        let id: String = old.try_get("id")?;
        let body = old.try_get::<&str, _>("content_hash")? != rendered.digest
            || old.try_get::<bool, _>("missing_body")?;
        let words = !old.try_get::<bool, _>("same_keywords")?;
        let revised = body
            || words
            || !old.try_get::<bool, _>("same_metadata")?
            || old.try_get::<&str, _>("title")? != rendered.title
            || old.try_get::<&str, _>("content_type")? != "text"
            || old.try_get::<&str, _>("media_type")? != "text/html"
            || !old.try_get::<bool, _>("read_only")?;
        let index = old.try_get::<&str, _>("semantic_fingerprint")? != rendered.semantic;
        if revised || index || old.try_get::<Option<i32>, _>("content_profile_version")? != Some(1)
        {
            query(
                "UPDATE public.memory_items SET title=$2,metadata=$3::jsonb,keywords=$4::jsonb,
                     read_only=true, content_type='text',media_type='text/html',content_profile_version=1,
                     content=CASE WHEN $9 THEN $5 ELSE content END,
                     resource_id=CASE WHEN $9 THEN gen_random_uuid()::text ELSE resource_id END,
                     content_hash=CASE WHEN $9 THEN $6 ELSE content_hash END,
                     size_bytes=CASE WHEN $9 THEN octet_length($5) ELSE size_bytes END,
                     search_text=CASE WHEN $9 THEN $7 ELSE search_text END,
                     semantic_fingerprint=$8, updated_at=CASE WHEN $10 THEN clock_timestamp() ELSE updated_at END,
                     revision=revision+$11::bool::int,lock_version=lock_version+1,updated_by=$12
                 WHERE id=$1::text::uuid",
            ).bind(&id).bind(&rendered.title).bind(&rendered.metadata).bind(&rendered.keywords)
                .bind(&rendered.html).bind(&rendered.digest).bind(&rendered.search).bind(&rendered.semantic)
                .bind(body).bind(body || words).bind(revised).bind(source.actor).execute(&mut **tx).await?;
        }
        (id, revised, index)
    } else {
        let id: String = query_scalar(
            "INSERT INTO public.memory_items (id, topic_id, resource_id, title, content,
                    content_type, media_type, content_profile_version, metadata, keywords, read_only, source_managed,
                    managed_source_kind, managed_source_ref, content_hash, size_bytes, search_text, semantic_fingerprint,
                    created_by,updated_by)
             VALUES(gen_random_uuid(),$1::text::uuid,gen_random_uuid()::text,$2,$3,'text','text/html',1,$4::jsonb,$5::jsonb,
                    true,true,'topic',$6,$7,octet_length($3),$8,$9,$10,$10) RETURNING id::text",
        ).bind(source.topic).bind(&rendered.title).bind(&rendered.html).bind(&rendered.metadata).bind(&rendered.keywords)
            .bind(&reference).bind(&rendered.digest).bind(&rendered.search).bind(&rendered.semantic).bind(source.actor)
            .fetch_one(&mut **tx).await?;
        (id, true, true)
    };
    publish_projection_receipts(
        tx, settings, &item, "topic", &reference, &rendered, revision, enqueue,
    )
    .await
    .map_err(Error::Protocol)?;
    Ok(item)
}
