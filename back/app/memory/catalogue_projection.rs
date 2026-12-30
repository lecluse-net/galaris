//! Project service-owned catalogue entries within the observing transaction.
//! Memory holds the editorial notes and references only, never provider bytes.
use super::{
    forgetting,
    projection::{digest, fingerprint, snapshot_revision, stage_index, strip},
    realtime,
};
use crate::core::editorial::safe_text;
use serde_json::{Value, json};
use sqlx::{PgConnection, types::Json};
use uuid::Uuid;

mod locations;
#[cfg(test)]
#[path = "tests/catalogue_projection/mod.rs"]
mod tests;
pub(crate) use locations::{detach, link_paths, move_entry};

#[derive(sqlx::FromRow)]
struct Entry {
    id: Uuid,
    agent: i32,
    uri: String,
    generation: i32,
    descriptor: Value,
    notes: String,
    enrichment_text: String,
    file_sha256: Option<String>,
    node: Option<Uuid>,
    linked_uri: Option<String>,
}

fn invalid() -> sqlx::Error {
    sqlx::Error::Protocol("Invalid catalogue projection or ownership".into())
}

impl Entry {
    async fn load(db: &mut PgConnection, id: Uuid) -> Result<Self, sqlx::Error> {
        sqlx::query_as(
            "SELECT e.id,e.agent_id AS agent,e.uri,e.generation,e.descriptor,e.notes,e.enrichment_text,
                    e.file_sha256,u.memory_node_id AS node,u.url AS linked_uri
             FROM public.file_catalog_entries e LEFT JOIN public.memory_urls u ON u.id=e.memory_url_id
             WHERE e.id=$1 AND e.present FOR UPDATE OF e"
        ).bind(id).fetch_one(db).await
    }

    fn reference(&self) -> String {
        if self.generation == 1 {
            self.id.to_string()
        } else {
            format!("{}:generation:{}", self.id, self.generation)
        }
    }

    async fn current(&self, db: &mut PgConnection) -> Result<Option<Item>, sqlx::Error> {
        let Some(id) = self.node else { return Ok(None) };
        let current = sqlx::query_as::<_, Item>(
            "SELECT id,revision,title,metadata,content_hash,keywords,file_media_type,file_size_bytes FROM public.memory_items
             WHERE id=$1 AND owner_agent_id=$2 AND deleted_at IS NULL AND provider_code='native'
               AND managed_source_kind='file_catalogue' AND node_kind IN ('file','directory')
               AND (managed_source_ref=$3 OR (file_sha256=$4 AND node_kind='file'))
             FOR UPDATE",
        )
        .bind(id)
        .bind(self.agent)
        .bind(self.reference())
        .bind(&self.file_sha256)
        .fetch_one(db)
        .await?;
        Ok(Some(current))
    }
}

#[derive(sqlx::FromRow)]
struct Item {
    id: Uuid,
    revision: i32,
    title: String,
    metadata: Value,
    content_hash: String,
    keywords: Json<Vec<String>>,
    file_media_type: Option<String>,
    file_size_bytes: Option<i64>,
}

fn body(notes: &str, enrichment: &str) -> Result<(String, String), sqlx::Error> {
    let raw = [notes, enrichment]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    if raw.is_empty() {
        return Ok((String::new(), String::new()));
    }
    if !safe_text(&raw) {
        return Err(invalid());
    }
    let escaped = raw
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;");
    let visible = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    Ok((format!("<p>{escaped}</p>"), visible))
}

pub(crate) async fn project(
    db: &mut PgConnection,
    entry: Uuid,
    title: &str,
) -> Result<(), sqlx::Error> {
    let entry = Entry::load(db, entry).await?;
    let current = entry.current(db).await?;
    let id = if entry.file_sha256.is_some() && current.is_some() {
        // A shared fingerprint owns the current summary and title.
        entry.node.ok_or_else(invalid)?
    } else {
        write(db, &entry, title, current).await?
    };
    locations::associate(db, &entry, id, &entry.uri).await
}

/// Manual enrichment may replace an earlier generated description, but not
/// a concurrent edit or content explicitly authored by the user.
pub(crate) async fn describe(
    db: &mut PgConnection,
    entry_id: Uuid,
    item: Uuid,
    agent: i32,
    revision: i32,
    shared_hash: Option<&str>,
    text: &str,
) -> Result<bool, sqlx::Error> {
    let mut entry = Entry::load(db, entry_id).await?;
    if entry.node != Some(item) || entry.agent != agent || entry.descriptor["is_collection"] == true
    {
        return Ok(false);
    }
    let Some(mut current) = entry.current(db).await? else {
        return Ok(false);
    };
    if current.revision != revision || text.trim().is_empty() || !safe_text(text) {
        return Ok(false);
    }
    if let Some(sha) = shared_hash {
        let metadata = current.metadata.as_object_mut().ok_or_else(invalid)?;
        metadata.insert("file_summary_sha256".into(), json!(sha));
        metadata.insert("file_summary".into(), json!(text));
    }
    sqlx::query(
        "UPDATE public.file_catalog_entries e
         SET enrichment_text=$2,enrichment_version=source_version
         WHERE e.id=$1 OR (e.agent_id=$3 AND e.file_sha256=$4 AND EXISTS(
           SELECT FROM public.memory_urls u WHERE u.id=e.memory_url_id AND u.memory_node_id=$5))",
    )
    .bind(entry.id)
    .bind(text)
    .bind(agent)
    .bind(shared_hash)
    .bind(item)
    .execute(&mut *db)
    .await?;
    entry.enrichment_text = text.to_owned();
    let title = current.title.clone();
    let id = write(db, &entry, &title, Some(current)).await?;
    locations::associate(db, &entry, id, &entry.uri).await?;
    Ok(true)
}

async fn write(
    db: &mut PgConnection,
    entry: &Entry,
    title: &str,
    current: Option<Item>,
) -> Result<Uuid, sqlx::Error> {
    let directory = entry.descriptor["is_collection"] == true;
    let kind = if directory { "directory" } else { "file" };
    let mime = entry.descriptor["media_type"]
        .as_str()
        .filter(|_| !directory);
    let size = entry.descriptor["size"].as_i64().filter(|_| !directory);
    let mut title = if title.is_empty() { &entry.uri } else { title }
        .chars()
        .take(500)
        .collect::<String>();
    let (content, search) = body(&entry.notes, &entry.enrichment_text)?;
    let mut metadata = current
        .as_ref()
        .map(|m| m.metadata.clone())
        .unwrap_or_else(|| json!({}));
    if !metadata.is_object() {
        return Err(invalid());
    }
    metadata["catalogue_ref"] = json!(entry.id);
    metadata["catalogue_editable"] = json!(true);
    if let Some(item) = &current {
        if matches!(strip(&item.title), "" | "." | "/") {
            metadata
                .as_object_mut()
                .unwrap()
                .remove("catalogue_manual_title");
        } else if metadata["catalogue_manual_title"] == true {
            title = item.title.clone();
        }
    }
    let manual = metadata["catalogue_manual_content"] == true;
    if !manual {
        metadata["html_text_version"] = json!(1);
    }
    let hash = if manual {
        current.as_ref().ok_or_else(invalid)?.content_hash.clone()
    } else {
        digest(&content)
    };
    let keywords = current
        .as_ref()
        .map(|item| item.keywords.0.as_slice())
        .unwrap_or_default();
    let semantic = fingerprint(&hash, &title, keywords, "text", "text/html", "");
    let id = if let Some(item) = current {
        let changed = item.title != title || item.metadata != metadata || item.content_hash != hash;
        if item.file_media_type.as_deref() != mime || item.file_size_bytes != size {
            sqlx::query(
                "UPDATE public.memory_items SET file_media_type=$2,file_size_bytes=$3,
                 lock_version=lock_version+1,updated_at=clock_timestamp()
                 WHERE id=$1 AND (file_media_type,file_size_bytes) IS DISTINCT FROM ($2,$3)",
            )
            .bind(item.id)
            .bind(mime)
            .bind(size)
            .execute(&mut *db)
            .await?;
        }
        if !changed {
            return Ok(item.id);
        }
        sqlx::query(
            "UPDATE public.memory_items SET title=$2,node_kind=$3,metadata=$4,content_hash=$5,
             semantic_fingerprint=$6,resource_id=CASE WHEN $7 THEN resource_id ELSE gen_random_uuid()::text END,
             content=CASE WHEN $7 THEN content ELSE $8 END,size_bytes=CASE WHEN $7 THEN size_bytes ELSE $9 END,
             search_text=CASE WHEN $7 THEN search_text ELSE $10 END,revision=revision+1,
             lock_version=lock_version+1,updated_at=clock_timestamp() WHERE id=$1"
        ).bind(item.id).bind(title).bind(kind).bind(metadata).bind(hash).bind(&semantic)
          .bind(manual).bind(&content).bind(content.len() as i64).bind(search).execute(&mut *db).await?;
        item.id
    } else {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO public.memory_items(id,owner_agent_id,resource_id,title,node_kind,
              content,content_type,media_type,content_profile_version,metadata,read_only,
              deletion_protected,source_managed,managed_source_kind,managed_source_ref,content_hash,
              size_bytes,search_text,file_media_type,file_size_bytes,semantic_fingerprint,created_at)
             VALUES($1,$2,gen_random_uuid()::text,$3,$4,$5,'text','text/html',1,$6,false,true,true,
                 'file_catalogue',$7,$8,$9,$10,$11,$12,$13,clock_timestamp())"
        ).bind(id).bind(entry.agent).bind(title).bind(kind).bind(&content).bind(metadata).bind(entry.reference())
           .bind(hash).bind(content.len() as i64).bind(search).bind(mime).bind(size).bind(&semantic).execute(&mut *db).await?;
        id
    };
    snapshot_revision(db, id, None).await?;
    stage_index(db, id, &semantic).await?;
    realtime::projection_updated(db, id).await?;
    Ok(id)
}
