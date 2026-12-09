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
    core::editorial::safe_text,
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
    fn validate(mut self) -> Result<Self, EditError> {
        if self.title.chars().count() > 500
            || self.description.chars().count() > 4_000
            || self.keywords.len() > 20
        {
            return Err(EditError::InvalidDraft);
        }
        self.title = self.title.trim().to_owned();
        self.description = self.description.trim().to_owned();
        if self.title.is_empty()
            || [&self.title, &self.description]
                .into_iter()
                .chain(self.keywords.iter())
                .any(|value| value.contains('\0') || !safe_text(value))
        {
            return Err(EditError::InvalidDraft);
        }
        self.keywords = normalize_keywords(&self.keywords);
        Ok(self)
    }
}

fn normalize_keywords(values: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .iter()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .map(|value| value.chars().take(80).collect::<String>())
        .filter(|value| seen.insert(value.clone()))
        .collect()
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

fn escape_into(target: &mut String, value: &str) {
    for character in value.chars() {
        match character {
            '<' => target.push_str("&lt;"),
            '>' => target.push_str("&gt;"),
            '&' => target.push_str("&amp;"),
            _ => target.push(character),
        }
    }
}

fn projection_body(draft: &Draft, locale: &str) -> (String, String) {
    // Topics own plain metadata. Build the public representation using only
    // escaped values rather than trusting description or keyword HTML.
    let keyword_label = match locale {
        "fr" => "Mots-clés",
        "zh" => "关键词",
        _ => "Keywords",
    };
    let mut html = String::from("<h1>");
    escape_into(&mut html, &draft.title);
    html.push_str("</h1>");
    let mut visible = draft.title.clone();
    if !draft.description.is_empty() {
        let text = draft.description.replace("\r\n", "\n").replace('\r', "\n");
        for paragraph in text
            .split("\n\n")
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            html.push_str("<p>");
            for (position, line) in paragraph.lines().enumerate() {
                if position != 0 {
                    html.push_str("<br>");
                }
                escape_into(&mut html, line);
            }
            html.push_str("</p>");
            visible.push('\n');
            visible.push_str(paragraph);
        }
    }
    if !draft.keywords.is_empty() {
        let summary = format!("{keyword_label}: {}", draft.keywords.join(", "));
        html.push_str("<p>");
        escape_into(&mut html, &summary);
        html.push_str("</p>");
        visible.push('\n');
        visible.push_str(&summary);
    }
    (html, visible)
}

async fn project(
    db: &mut PgConnection,
    topic: Uuid,
    current: Option<Uuid>,
    draft: &Draft,
    locale: &str,
) -> Result<Uuid, EditError> {
    let (html, search_text) = projection_body(draft, locale);
    Ok(sync_topic_projection(
        db,
        TopicProjection {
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

async fn create_record(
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
    let item = project(db, id, None, &draft, locale).await?;
    sqlx::query(
        "UPDATE public.topics SET memory_item_id=$2, revision=revision+1,
                 updated_at=now(), updated_by=$3 WHERE id=$1",
    )
    .bind(id)
    .bind(item)
    .bind(author)
    .execute(&mut *db)
    .await?;
    detail(db, id).await?.ok_or(EditError::Missing)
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
    .validate()?;
    let item = project(
        db,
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

#[derive(Serialize)]
pub(super) struct MutationResult {
    topic: Topic,
    moved_memory_links: u64,
    reassigned_tasks: u64,
    reassigned_voice_sessions: u64,
    reassigned_voice_turns: u64,
    reassigned_messages: u64,
    reassigned_conversation_rounds: u64,
}

async fn add_relation(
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
    if !(1..=5_000).contains(&selected.len()) {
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
        reassigned_tasks: 0,
        reassigned_voice_sessions: 0,
        reassigned_voice_turns: 0,
        reassigned_messages: 0,
        reassigned_conversation_rounds: 0,
    })
}

struct Reassigned {
    tasks: u64,
    messages: u64,
    conversation_rounds: u64,
}

async fn reassign_relations(
    db: &mut PgConnection,
    source: Uuid,
    replacement: Option<Uuid>,
) -> Result<Reassigned, sqlx::Error> {
    reassign_retired_topic(db, source, replacement).await?;
    let change = |query| sqlx::query(query).bind(source).bind(replacement);
    let tasks = change("UPDATE public.work SET topic_id=$2 WHERE topic_id=$1")
        .execute(&mut *db)
        .await?
        .rows_affected();
    let messages = change(
        "UPDATE public.messenger_messages
         SET topic_id=$2,topic_overridden=topic_overridden AND $2::uuid IS NOT NULL
         WHERE topic_id=$1",
    )
    .execute(&mut *db)
    .await?
    .rows_affected();
    change("UPDATE public.messenger_rooms SET topic_id=$2 WHERE topic_id=$1")
        .execute(&mut *db)
        .await?;
    let conversation_rounds =
        change("UPDATE public.conversation_rounds SET topic_id=$2 WHERE topic_id=$1")
            .execute(db)
            .await?
            .rows_affected();
    Ok(Reassigned {
        tasks,
        messages,
        conversation_rounds,
    })
}

async fn retire(
    db: &mut PgConnection,
    source: Uuid,
    projection: Option<Uuid>,
    author: i32,
) -> Result<(), EditError> {
    purge_topic_projection(db, source, projection).await?;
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
    retire(db, source, Some(source_item), author).await?;
    add_relation(db, target, "merged_topic_ids", source, author).await?;
    let topic = detail(db, target).await?.ok_or(EditError::Missing)?;
    Ok(MutationResult {
        topic,
        moved_memory_links,
        reassigned_tasks: reassigned.tasks,
        reassigned_voice_sessions: 0,
        reassigned_voice_turns: 0,
        reassigned_messages: reassigned.messages,
        reassigned_conversation_rounds: reassigned.conversation_rounds,
    })
}

pub(super) async fn delete(db: &mut PgConnection, id: Uuid, author: i32) -> Result<(), EditError> {
    let record = lock_records(db, &[id])
        .await?
        .pop()
        .ok_or(EditError::Missing)?;
    reassign_relations(db, id, None).await?;
    retire(db, id, record.memory_item_id, author).await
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
        id,
        current,
        &draft,
        language(persisted_language.as_deref()),
    )
    .await?;
    sqlx::query(
        "UPDATE public.topics SET title=$2, description=$3, keywords=$4, memory_item_id=$5,
           revision=revision+1, updated_at=now(), updated_by=$6
         WHERE id=$1 AND (title,description,keywords,memory_item_id) IS DISTINCT FROM ($2,$3,$4,$5)",
    )
    .bind(id).bind(&draft.title).bind(&draft.description).bind(Json(&draft.keywords))
    .bind(item).bind(author).execute(&mut *db).await?;
    detail(db, id).await?.ok_or(EditError::Missing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_metadata_produces_an_inert_public_projection() {
        let draft = Draft {
            title: " Thème & détails ".into(),
            description: "Bonjour\n\n<tag>& second paragraphe".into(),
            keywords: vec![" classe ".into(), "classe".into(), " ".into()],
        }
        .validate()
        .ok()
        .unwrap();
        assert_eq!(draft.keywords, ["classe"]);
        let (html, text) = projection_body(&draft, "fr");
        assert_eq!(
            html,
            "<h1>Thème &amp; détails</h1><p>Bonjour</p><p>&lt;tag&gt;&amp; second paragraphe</p><p>Mots-clés: classe</p>"
        );
        assert_eq!(
            text,
            "Thème & détails\nBonjour\n<tag>& second paragraphe\nMots-clés: classe"
        );
    }
}
