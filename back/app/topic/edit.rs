use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgConnection, types::Json};
use uuid::Uuid;

use super::read::{Topic, detail};
use crate::{
    app::{
        document::reassign_retired_topic,
        memory::topic_projection::{
            ProjectionError, TopicProjection, move_topic_links, purge_topic_projection,
            sync_topic_projection,
        },
    },
    core::editorial::{redact_secrets, safe_text},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Draft {
    pub(super) title: String,
    #[serde(default)]
    pub(super) description: String,
    #[serde(default)]
    pub(super) keywords: Vec<String>,
}

pub(super) enum EditError {
    InvalidDraft,
    Missing,
    Conflict,
    Storage(sqlx::Error),
}

impl From<sqlx::Error> for EditError {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(error)
    }
}

impl From<ProjectionError> for EditError {
    fn from(error: ProjectionError) -> Self {
        match error {
            ProjectionError::Conflict => Self::Conflict,
            ProjectionError::Storage(error) => Self::Storage(error),
        }
    }
}

impl Draft {
    // Tool proposals and generated projections can omit credentials. A
    // direct edit must never silently rewrite the user's submitted text.
    pub(super) fn managed(mut self) -> Result<Self, EditError> {
        for field in [&mut self.title, &mut self.description]
            .into_iter()
            .chain(self.keywords.iter_mut())
        {
            *field = redact_secrets(field).ok_or(EditError::InvalidDraft)?;
        }
        self.validate()
    }

    fn validate(mut self) -> Result<Self, EditError> {
        for field in [&mut self.title, &mut self.description]
            .into_iter()
            .chain(self.keywords.iter_mut())
        {
            if field.contains('\0') || !safe_text(field) {
                return Err(EditError::InvalidDraft);
            }
            *field = field.trim().to_owned();
        }
        if self.title.is_empty() || self.title.chars().count() > 500 {
            return Err(EditError::InvalidDraft);
        }
        let mut seen = HashSet::new();
        self.keywords
            .retain(|word| !word.is_empty() && seen.insert(word.clone()));
        Ok(self)
    }
}

fn language(value: Option<&str>) -> &'static str {
    fn normalized(value: &str) -> Option<&'static str> {
        match value
            .trim()
            .split('-')
            .next()?
            .to_ascii_lowercase()
            .as_str()
        {
            "en" => Some("en"),
            "fr" => Some("fr"),
            "zh" => Some("zh"),
            _ => None,
        }
    }
    value
        .and_then(normalized)
        .or_else(|| {
            std::env::var("DEFAULT_LANGUAGE")
                .ok()
                .as_deref()
                .and_then(normalized)
        })
        .unwrap_or("en")
}

fn projection_body(draft: &Draft, locale: &str) -> Result<(String, String), EditError> {
    use crate::core::editorial::fragment::{Profile, normalize_fragment, parse_fragment};
    use pulldown_cmark::{Event, Options, Parser, html};

    let mut markdown = format!("# {}", draft.title);
    if !draft.description.is_empty() {
        markdown.push_str("\n\n");
        markdown.push_str(&draft.description);
    }
    if !draft.keywords.is_empty() {
        let label = match locale {
            "fr" => "Mots-clés",
            "zh" => "关键词",
            _ => "Keywords",
        };
        markdown.push_str(&format!("\n\n{label}: {}", draft.keywords.join(", ")));
    }
    // The historical Markdown source disables raw HTML. Never promote user
    // tags to executable markup, even if they look like safe editorial nodes.
    let events = Parser::new_ext(&markdown, Options::ENABLE_TABLES).map(|event| match event {
        Event::Html(value) | Event::InlineHtml(value) => Event::Text(value),
        other => other,
    });
    let mut rendered = String::new();
    html::push_html(&mut rendered, events);
    let html = normalize_fragment(&rendered, Profile::RichText)
        .map_err(|_| EditError::InvalidDraft)?;
    let search_text = parse_fragment(&html, Profile::RichText)
        .and_then(|fragment| fragment.visible_text())
        .map_err(|_| EditError::InvalidDraft)?;
    Ok((html, search_text))
}

async fn project(
    db: &mut PgConnection,
    author: i32,
    topic: Uuid,
    current: Option<Uuid>,
    draft: &Draft,
    locale: &str,
) -> Result<Uuid, EditError> {
    let (html, search_text) = projection_body(draft, locale)?;
    Ok(sync_topic_projection(
        db,
        TopicProjection {
            author,
            topic,
            current,
            title: &draft.title,
            html: &html,
            search_text: &search_text,
            keywords: &draft.keywords,
            language: locale,
        },
    )
    .await?)
}

pub(super) async fn create(
    db: &mut PgConnection,
    draft: Draft,
    author: i32,
    locale: Option<&str>,
) -> Result<Topic, EditError> {
    create_record(db, draft, author, locale, "manual").await
}

pub(super) async fn create_record(
    db: &mut PgConnection,
    draft: Draft,
    author: i32,
    locale: Option<&str>,
    origin: &str,
) -> Result<Topic, EditError> {
    let draft = draft.validate()?;
    let locale = language(locale);
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO public.topics(id,title,description,keywords,metadata,created_by)
         VALUES($1,$2,$3,$4,$5,$6)",
    )
    .bind(id)
    .bind(&draft.title)
    .bind(&draft.description)
    .bind(Json(&draft.keywords))
    .bind(json!({"language": locale, "created_by": origin}))
    .bind(author)
    .execute(&mut *db)
    .await?;
    let item = project(db, author, id, None, &draft, locale).await?;
    sqlx::query_as(
        "UPDATE public.topics SET memory_item_id=$2, revision=revision+1,
                 updated_at=now(), updated_by=$3 WHERE id=$1
         RETURNING id,revision,title,description,keywords,memory_item_id,created_at,updated_at",
    )
    .bind(id)
    .bind(item)
    .bind(author)
    .fetch_one(db)
    .await
    .map_err(EditError::Storage)
}

#[derive(sqlx::FromRow)]
struct TopicRecord {
    id: Uuid,
    memory_item_id: Option<Uuid>,
    title: String,
    description: String,
    keywords: Json<Vec<String>>,
    language: Option<String>,
}

async fn lock_records(
    db: &mut PgConnection,
    ids: &[Uuid],
) -> Result<Vec<TopicRecord>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,memory_item_id,title,description,keywords,metadata->>'language' AS language
         FROM public.topics WHERE id=ANY($1) AND deleted_at IS NULL ORDER BY id FOR UPDATE",
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

async fn ensure_projection(
    db: &mut PgConnection,
    record: TopicRecord,
    author: i32,
) -> Result<Uuid, EditError> {
    if let Some(item) = record.memory_item_id {
        return Ok(item);
    }
    let draft = Draft {
        title: record.title,
        description: record.description,
        keywords: record.keywords.0,
    }
    .managed()?;
    let item = project(
        db,
        author,
        record.id,
        None,
        &draft,
        language(record.language.as_deref()),
    )
    .await?;
    sqlx::query("UPDATE public.topics SET memory_item_id=$2,revision=revision+1,updated_at=now(),updated_by=$3 WHERE id=$1")
        .bind(record.id).bind(item).bind(author).execute(db).await?;
    Ok(item)
}

pub(crate) async fn ensure_memory(
    db: &mut PgConnection,
    topic: Uuid,
    author: i32,
) -> Result<Option<Uuid>, sqlx::Error> {
    let Some(record) = lock_records(db, &[topic]).await?.pop() else {
        return Ok(None);
    };
    match ensure_projection(db, record, author).await {
        Ok(item) => Ok(Some(item)),
        Err(EditError::Storage(error)) => Err(error),
        Err(_) => Ok(None),
    }
}

/// Older Topics may predate their Memory projection. Recheck under the
/// Topic row lock so simultaneous openings share one projection and revision.
pub(super) async fn materialize_projection(
    db: &mut PgConnection,
    topic: &mut Topic,
    author: i32,
) -> Result<(), EditError> {
    if topic.memory_item_id.is_none() {
        let record = lock_records(db, &[topic.id]).await?.pop().ok_or(EditError::Missing)?;
        topic.memory_item_id = Some(ensure_projection(db, record, author).await?);
    }
    Ok(())
}

#[derive(Serialize)]
pub(super) struct MutationResult {
    topic: Topic,
    moved_memory_links: u64,
    reassigned_work_items: u64,
    reassigned_voice_sessions: u64,
    reassigned_voice_turns: u64,
    reassigned_messages: u64,
    reassigned_conversation_rounds: u64,
}

pub(super) async fn add_relation(
    db: &mut PgConnection,
    topic: Uuid,
    key: &str,
    related: Uuid,
    author: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.topics SET metadata=jsonb_set(metadata,ARRAY[$2::text],
            coalesce(metadata->$2::text,'[]'::jsonb)||to_jsonb($3::text)),
            revision=revision+1,updated_at=now(),updated_by=$4
         WHERE id=$1 AND NOT (coalesce(metadata->$2::text,'[]'::jsonb)?$3)",
    )
    .bind(topic)
    .bind(key)
    .bind(related.to_string())
    .bind(author)
    .execute(db)
    .await?;
    Ok(())
}

pub(super) async fn split(
    db: &mut PgConnection,
    source: Uuid,
    draft: Draft,
    mut selected: Vec<Uuid>,
    author: i32,
    locale: Option<&str>,
) -> Result<MutationResult, EditError> {
    if selected.is_empty() {
        return Err(EditError::InvalidDraft);
    }
    selected.sort_unstable();
    selected.dedup();
    let source_record = lock_records(db, &[source])
        .await?
        .pop()
        .ok_or(EditError::Missing)?;
    let source_item = ensure_projection(db, source_record, author).await?;
    let topic = create_record(db, draft, author, locale, "manual_split").await?;
    let target_item = topic.memory_item_id.ok_or(EditError::Conflict)?;
    let moved_memory_links = move_topic_links(
        db,
        (source, source_item),
        (topic.id, target_item),
        Some(&selected),
    )
    .await?;
    add_relation(db, source, "split_topic_ids", topic.id, author).await?;
    Ok(MutationResult {
        topic,
        moved_memory_links,
        reassigned_work_items: 0,
        reassigned_voice_sessions: 0,
        reassigned_voice_turns: 0,
        reassigned_messages: 0,
        reassigned_conversation_rounds: 0,
    })
}

struct Reassigned {
    work_items: u64,
    messages: u64,
    conversation_rounds: u64,
}

async fn reassign_relations(
    db: &mut PgConnection,
    source: Uuid,
    replacement: Option<Uuid>,
) -> Result<Reassigned, sqlx::Error> {
    reassign_retired_topic(db, source, replacement).await?;
    let work_items = crate::app::work::reassign_retired_topic(db, source, replacement).await?;
    let messages = crate::app::messenger::reassign_retired_topic(db, source, replacement).await?;
    let conversation_rounds =
        crate::app::conversation::reassign_retired_topic(db, source, replacement).await?;
    Ok(Reassigned {
        work_items,
        messages,
        conversation_rounds,
    })
}

async fn retire(
    db: &mut PgConnection,
    source: Uuid,
    projection: Option<Uuid>,
    author: i32,
    cleanup_available: bool,
) -> Result<(), EditError> {
    purge_topic_projection(db, source, projection, cleanup_available).await?;
    sqlx::query(
        "UPDATE public.topics SET memory_item_id=NULL,revision=revision+1,deleted_at=now(),
           updated_at=now(),deleted_by=$2,updated_by=$2 WHERE id=$1",
    )
    .bind(source)
    .bind(author)
    .execute(db)
    .await?;
    Ok(())
}

pub(super) async fn merge(
    db: &mut PgConnection,
    source: Uuid,
    target: Uuid,
    author: i32,
    cleanup_available: bool,
) -> Result<MutationResult, EditError> {
    if source == target {
        return Err(EditError::Conflict);
    }
    let mut records = lock_records(db, &[source, target]).await?;
    let right = records.pop().ok_or(EditError::Missing)?;
    let left = records.pop().ok_or(EditError::Missing)?;
    let (source_record, target_record) = if left.id == source {
        (left, right)
    } else {
        (right, left)
    };
    let source_item = ensure_projection(db, source_record, author).await?;
    let target_item = ensure_projection(db, target_record, author).await?;
    let moved_memory_links =
        move_topic_links(db, (source, source_item), (target, target_item), None).await?;
    let reassigned = reassign_relations(db, source, Some(target)).await?;
    retire(db, source, Some(source_item), author, cleanup_available).await?;
    add_relation(db, target, "merged_topic_ids", source, author).await?;
    let topic = detail(db, target).await?.ok_or(EditError::Missing)?;
    Ok(MutationResult {
        topic,
        moved_memory_links,
        reassigned_work_items: reassigned.work_items,
        reassigned_voice_sessions: 0,
        reassigned_voice_turns: 0,
        reassigned_messages: reassigned.messages,
        reassigned_conversation_rounds: reassigned.conversation_rounds,
    })
}

pub(super) async fn delete(
    db: &mut PgConnection,
    id: Uuid,
    author: i32,
    cleanup_available: bool,
) -> Result<(), EditError> {
    let record = lock_records(db, &[id])
        .await?
        .pop()
        .ok_or(EditError::Missing)?;
    reassign_relations(db, id, None).await?;
    retire(db, id, record.memory_item_id, author, cleanup_available).await
}

pub(super) async fn update(
    db: &mut PgConnection,
    id: Uuid,
    revision: i32,
    draft: Draft,
    author: i32,
) -> Result<Topic, EditError> {
    let draft = draft.validate()?;
    if revision < 1 {
        return Err(EditError::InvalidDraft);
    }
    let (actual, current, persisted_language): (i32, Option<Uuid>, Option<String>) =
        sqlx::query_as(
            "SELECT revision, memory_item_id, metadata->>'language'
         FROM public.topics WHERE id=$1 AND deleted_at IS NULL FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *db)
        .await?
        .ok_or(EditError::Missing)?;
    if actual != revision {
        return Err(EditError::Conflict);
    }
    let item = project(
        db,
        author,
        id,
        current,
        &draft,
        language(persisted_language.as_deref()),
    )
    .await?;
    let updated = sqlx::query_as(
        "UPDATE public.topics SET title=$2, description=$3, keywords=$4, memory_item_id=$5,
           revision=revision+1, updated_at=now(), updated_by=$6
         WHERE id=$1 AND (title,description,keywords,memory_item_id) IS DISTINCT FROM ($2,$3,$4,$5)
         RETURNING id,revision,title,description,keywords,memory_item_id,created_at,updated_at",
    )
    .bind(id).bind(&draft.title).bind(&draft.description).bind(Json(&draft.keywords))
    .bind(item).bind(author).fetch_optional(&mut *db).await?;
    match updated {
        Some(topic) => Ok(topic),
        None => detail(db, id).await?.ok_or(EditError::Missing),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_topic_metadata_preserves_text_but_never_plain_credentials() {
        let words = (0..21)
            .map(|i| format!("{}-{i}", "w".repeat(101)))
            .collect::<Vec<_>>();
        let mut keywords = words.clone();
        keywords.push("password=synthetic-secret".to_owned());
        let draft = Draft {
            title: " title ".into(),
            description: format!("{} password=synthetic-secret end", "d".repeat(4_001)),
            keywords,
        }
        .managed()
        .ok()
        .unwrap();
        assert_eq!(draft.title, "title");
        assert!(draft.description.ends_with("password=[redacted] end"));
        assert_eq!(&draft.keywords[..21], words.as_slice());
        assert_eq!(draft.keywords[21], "password=[redacted]");
        let (html, text) = projection_body(&draft, "en").ok().unwrap();
        assert!(
            Draft {
                title: "Test".into(),
                description: "-----BEGIN PRIVATE KEY-----".into(),
                keywords: Vec::new(),
            }
            .managed()
            .is_err()
        );
        assert!(!html.contains("synthetic-secret") && !text.contains("synthetic-secret"));
        for title in [
            "a".repeat(501),
            "invalid\0text".to_owned(),
            " ".to_owned(),
            "password=synthetic-secret".to_owned(),
        ] {
            assert!(
                Draft {
                    title,
                    description: String::new(),
                    keywords: Vec::new()
                }
                .validate()
                .is_err()
            );
        }
    }

    #[test]
    fn normalized_metadata_produces_an_inert_public_projection() {
        let draft = Draft {
            title: " Thème & détails ".into(),
            description: "**Bonjour**\n\n<tag>& second paragraphe".into(),
            keywords: vec![" classe ".into(), "classe".into(), " ".into()],
        }
        .validate()
        .ok()
        .unwrap();
        assert_eq!(draft.keywords, ["classe"]);
        let (html, text) = projection_body(&draft, "fr").ok().unwrap();
        assert_eq!(
            html,
            "<h1>Thème &amp; détails</h1><p><strong>Bonjour</strong></p><p>&lt;tag&gt;&amp; second paragraphe</p><p>Mots-clés: classe</p>"
        );
        assert_eq!(
            text,
            "Thème & détails\nBonjour\n<tag>& second paragraphe\nMots-clés: classe"
        );
    }
}
