//! Catalogue observations ordered by the start of the operation, never by
//! arrival time. A new occupant of a deleted URI cannot inherit its notes.
use super::{Facts, Scope, Uuid, Value, events, json};
use crate::app::{file_share::console_browser::uri, memory::catalogue_projection as memory};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;

mod moves;

#[derive(Default)]
pub(super) struct Links(std::collections::BTreeSet<(String, String)>);

impl Links {
    pub(super) fn add(&mut self, parent: &str, child: &str) {
        self.0.insert((key(parent), key(child)));
    }

    pub(super) async fn publish(self, db: &mut PgConnection, scope: &Scope) -> Result<(), sqlx::Error> {
        if self.0.is_empty() {
            return Ok(());
        }
        let (parents, children): (Vec<_>, Vec<_>) = self.0.into_iter().unzip();
        memory::link_paths(db, scope.connection_id, &scope.stamp, &scope.runtime, &parents, &children).await
    }
}

pub(super) fn invalid() -> sqlx::Error {
    sqlx::Error::Protocol("Invalid catalogue observation".into())
}

fn key(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

#[derive(Deserialize)]
struct Descriptor {
    uri: String,
    #[serde(default)]
    name: String,
    label_code: Option<String>,
    #[serde(default)]
    is_collection: bool,
    #[serde(default = "default_media")]
    media_type: String,
    size: Option<i64>,
    modified_at: Option<String>,
    revision: Option<i32>,
    lock_version: Option<i32>,
    checksum: Option<String>,
    etag: Option<String>,
    attachment_collection_uri: Option<String>,
}

fn default_media() -> String {
    "application/octet-stream".into()
}

impl Descriptor {
    // Do not store provider metadata, credentials or capabilities in the index.
    fn stored(&self, uri: &str, entry_name: &str) -> Value {
        let mut value = json!({
            "uri":uri,"entry_name":entry_name,"name":self.name,"label_code":self.label_code,
            "is_collection":self.is_collection,"media_type":self.media_type,"size":self.size,
            "modified_at":self.modified_at,"revision":self.revision,"lock_version":self.lock_version,
            "checksum":self.checksum,"etag":self.etag
        });
        if let Some(reference) = &self.attachment_collection_uri {
            value["attachment_collection_uri"] = json!(reference);
        }
        value
    }
}

fn version(descriptor: &Value) -> String {
    // Python used sorted, spaced JSON without ASCII escaping. Only scalar
    // values participate, so renames do not invalidate content analysis.
    let fields = [
        "checksum",
        "etag",
        "is_collection",
        "media_type",
        "modified_at",
        "revision",
        "size",
    ]
    .map(|field| format!("\"{field}\": {}", descriptor[field]));
    key(&format!("{{{}}}", fields.join(", ")))
}

// Partial listings often omit the version or label. Only compare values
// actually reported by both observations, never a provider's missing field.
fn changed(before: &Value, after: &Value, fields: &[&str]) -> bool {
    fields.iter().any(|field| {
        let (old, new) = (&before[*field], &after[*field]);
        !old.is_null() && !new.is_null() && old != "" && new != "" && old != new
    })
}

impl Scope {
    pub(super) async fn lock_catalogue(&self, db: &mut PgConnection) -> Result<(), sqlx::Error> {
        super::runs::lock_catalogue(db, self.connection_id, &self.stamp, &self.runtime).await
    }

    pub(super) async fn lock(&self, db: &mut PgConnection) -> Result<bool, sqlx::Error> {
        self.lock_catalogue(db).await?;
        sqlx::query_scalar(concat!(
            include_str!("../live_bindings.sql"),
            "
          SELECT EXISTS(SELECT FROM live_bindings WHERE connection_id=$2 AND binding_stamp=$3
              AND service_code=$4)"
        ))
        .bind(self.agent_id)
        .bind(self.connection_id)
        .bind(&self.stamp)
        .bind(&self.scheme)
        .fetch_one(db)
        .await
    }

    pub(super) fn canonical(&self, reference: &str) -> Result<String, sqlx::Error> {
        let (scheme, path) = reference.trim().split_once("://").ok_or_else(invalid)?;
        if scheme != self.scheme {
            return Err(invalid());
        }
        let decoded = uri::relative_path(path).ok_or_else(invalid)?;
        // The Messenger room locator is a single opaque segment. Expanding
        // an encoded slash here would break the archived-attachment ACL.
        if path.contains("%2F") || path.contains("%2f") {
            return Ok(format!("{scheme}://{path}"));
        }
        let suffix = if decoded != "." && path.ends_with('/') {
            "/"
        } else {
            ""
        };
        let path = if decoded == "." {
            String::new()
        } else {
            uri::encode(&decoded, b"/!$&'()*+,;=@:")
        };
        Ok(format!("{scheme}://{path}{suffix}"))
    }

    pub(super) async fn observe(
        &self,
        db: &mut PgConnection,
        input: &Value,
        facts: &mut Facts,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        let mut links = Links::default();
        let entry = self.project(db, input, facts, &mut links).await?;
        links.publish(db, self).await?;
        Ok(entry)
    }

    pub(super) async fn project(
        &self,
        db: &mut PgConnection,
        input: &Value,
        facts: &mut Facts,
        links: &mut Links,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        let descriptor: Descriptor =
            serde_json::from_value(input.clone()).map_err(|_| invalid())?;
        if descriptor.size.is_some_and(|n| n < 0)
            || descriptor.revision.is_some_and(|n| n < 1)
            || descriptor.lock_version.is_some_and(|n| n < 1)
        {
            return Err(invalid());
        }
        let reference = self.canonical(&descriptor.uri)?;
        let path = uri::relative_path(reference.split_once("://").ok_or_else(invalid)?.1)
            .ok_or_else(invalid)?;
        let name = if path == "." {
            &self.scheme
        } else {
            path.rsplit('/').next().unwrap_or(&path)
        };
        let value = descriptor.stored(&reference, name);
        let fingerprint = version(&value);
        let hash = key(&reference);
        // A missing occupant is a new entry. No row at all means that a
        // newer observation of this URI or deletion of an ancestor won.
        let root = descriptor.is_collection && path == ".";
        let row: Option<(Option<Uuid>, i32, bool, bool, Value, Option<String>)> = sqlx::query_as(
            "WITH occupant AS (
                SELECT id,generation,present,file_sha256,fingerprint_version,descriptor,operation_started_at
                FROM file_catalog_entries WHERE connection_id=$1 AND binding_stamp=$2
                  AND runtime=$3 AND uri_key=$4 FOR UPDATE
             )
             SELECT e.id,coalesce(e.generation,0),coalesce(e.present,false),
                    e.file_sha256 IS NOT NULL AND e.fingerprint_version IS DISTINCT FROM $5,
                    coalesce(e.descriptor,'{}'::jsonb),
                    CASE WHEN $8::text IS NOT NULL THEN (SELECT label FROM public.services WHERE code=$8) END
             FROM (VALUES (1)) AS guard LEFT JOIN occupant e ON true
             WHERE (e.id IS NULL OR e.operation_started_at<=$6)
               AND NOT EXISTS(SELECT FROM file_catalog_entries
                   WHERE connection_id=$1 AND binding_stamp=$2 AND runtime=$3
                     AND operation_started_at>$6 AND present IS FALSE
                     AND starts_with($7,rtrim(uri,'/')||'/'))",
        )
        .bind(self.connection_id)
        .bind(&self.stamp)
        .bind(&self.runtime)
        .bind(&hash)
        .bind(&fingerprint)
        .bind(self.started_at)
        .bind(&reference)
        .bind(root.then_some(self.scheme.as_str()))
        .fetch_optional(&mut *db)
        .await?;
        let Some((id, generation, present, stale, old, label)) = row else { return Ok(None) };
        let existing = id.map(|id| (id, generation, present, stale, old));
        let previous = existing.as_ref().filter(|row| row.2);
        let (id, generation) = match existing.as_ref() {
            Some((id, generation, false, _, _)) => {
                sqlx::query("UPDATE file_catalog_entries SET uri_key=$2 WHERE id=$1")
                    .bind(id)
                    .bind(key(&format!("retained:{id}")))
                    .execute(&mut *db)
                    .await?;
                (Uuid::new_v4(), generation + 1)
            }
            Some((id, generation, true, true, _)) => {
                memory::detach(db, *id).await?;
                facts.add(events::INDEX_STALE, *id);
                (*id, generation + 1)
            }
            Some((id, generation, true, false, _)) => (*id, *generation),
            None => (Uuid::new_v4(), 1),
        };
        if !descriptor.is_collection {
            if let Some((_, _, _, _, old)) = previous {
                if changed(old, input, &["checksum", "etag", "revision", "size", "modified_at"]) {
                    facts.add(events::VERSION_CHANGED, id);
                }
                if changed(old, input, &["name", "label_code"]) {
                    facts.add(events::METADATA_CHANGED, id);
                }
            } else {
                facts.add(events::OBSERVED, id);
            }
        }
        sqlx::query("INSERT INTO file_catalog_entries AS e
            (id,agent_id,connection_id,binding_stamp,runtime,uri,uri_key,generation,descriptor,notes,
             source_version,enrichment_text,present,operation_started_at,last_seen_at)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,'',$10,'',true,$11,clock_timestamp())
             ON CONFLICT(id) DO UPDATE SET descriptor=EXCLUDED.descriptor,generation=EXCLUDED.generation,
             source_version=EXCLUDED.source_version,operation_started_at=EXCLUDED.operation_started_at,
             last_seen_at=EXCLUDED.last_seen_at,
             file_sha256=CASE WHEN $12 THEN NULL ELSE e.file_sha256 END,
             fingerprint_version=CASE WHEN $12 THEN NULL ELSE e.fingerprint_version END,
             memory_url_id=CASE WHEN $12 THEN NULL ELSE e.memory_url_id END,
             enrichment_text=CASE WHEN e.enrichment_version=$10 THEN e.enrichment_text ELSE '' END")
             .bind(id).bind(self.agent_id).bind(self.connection_id).bind(&self.stamp).bind(&self.runtime)
             .bind(&reference).bind(&hash).bind(generation).bind(&value).bind(&fingerprint)
             .bind(self.started_at).bind(stale).execute(&mut *db).await?;
        let title = if root {
            label
                .filter(|s| !matches!(s.trim(), "" | "." | "/"))
                .unwrap_or_else(|| reference.clone())
        } else if descriptor.is_collection && matches!(descriptor.name.trim(), "" | "." | "/") {
            name.to_owned()
        } else if descriptor.name.is_empty() {
            reference.clone()
        } else {
            descriptor.name
        };
        memory::project(db, id, &title).await?;
        if !descriptor.is_collection
            && let Some((parent, _)) = reference.rsplit_once('/')
        {
            links.add(&format!("{parent}/"), &reference);
        }
        Ok(Some(id))
    }

}
