//! Reconcile an agent-owned catalogue root without replacing its source or ACL.

use std::collections::BTreeSet;

use galaris_database::{Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::sql_diagnostic;
use galaris_editorial::visible_text;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{agent_source_projection::{read_limit, redact}, source_projection_retention::erase_owned_projection};

pub struct Root<'a> {
    pub catalogue: &'a str,
    pub item: &'a str,
    pub owner: i32,
    pub source_ref: &'a str,
    pub uri: &'a str,
    pub source_title: &'a str,
    pub notes: &'a str,
    pub enrichment: &'a str,
    /// File Share decides which of this same owner's locations remain present.
    pub locations: &'a BTreeSet<String>,
}

pub struct Publication {
    pub revised: bool,
    pub url_id: String,
}

/// An existing catalogue file retains this proof and its row lock until the
/// catalogue owner has updated its observations in the same transaction.
pub struct FingerprintedFile {
    item: String,
    search: String,
    primary: Option<String>,
}

pub async fn lock_fingerprinted_file(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, item: &str, owner: i32, hash: &str,
) -> Result<FingerprintedFile, String> {
    let row = query("SELECT search_text, primary_url FROM public.memory_items WHERE id = $1::text::uuid
        AND deleted_at IS NULL AND owner_agent_id = $2 AND owner_user_id IS NULL
        AND source_managed AND managed_source_kind = 'file_catalogue' AND node_kind = 'file'
        AND file_sha256 = $3 FOR UPDATE")
        .bind(item).bind(owner).bind(hash).fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "lock the former catalogue file by owner and fingerprint", &error))?
        .ok_or("The previous catalogue file fingerprint does not match an active projection of the same owner")?;
    Ok(FingerprintedFile { item: item.to_owned(), search: row.get("search_text"), primary: row.get("primary_url") })
}

impl FingerprintedFile {
    pub async fn reconcile_locations(
        self, tx: &mut Transaction<'_, Postgres>, database: &Settings, locations: &BTreeSet<String>,
    ) -> Result<(), String> {
        if locations.is_empty() {
            // The File Share caller has detached its exact entry and verified
            // that no other present association references this proven file.
            return erase_owned_projection(tx, database, &self.item, true).await;
        }
        let prior = read_locations(tx, database, &self.item).await?;
        let search = location_search(&self.search, &prior, locations);
        let primary = self.primary.as_deref().filter(|uri| locations.contains(*uri)).or_else(|| locations.first().map(String::as_str));
        if search != self.search || primary != self.primary.as_deref() {
            query("UPDATE public.memory_items SET search_text = $2, primary_url = $3,
                    lock_version = lock_version + 1 WHERE id = $1::text::uuid")
                .bind(&self.item).bind(search).bind(primary).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "refresh locations of the retained catalogue file", &error))?;
        }
        retire_locations(tx, database, &self.item, &prior, locations).await
    }
}

struct GeneratedNote {
    html: String,
    search: String,
    hash: String,
}

fn generated_note(notes: &str, enrichment: &str, uri: &str) -> Result<GeneratedNote, String> {
    let text = [notes, enrichment].into_iter().filter(|part| !part.is_empty())
        .collect::<Vec<_>>().join("\n\n");
    if redact(&text).as_deref() != Some(text.as_str()) {
        return Err("The catalogue root notes contain credential-like content".into());
    }
    // This historical publisher escapes the note as one paragraph, not a
    // PlainText import. Newlines and the exact escaping belong to the hash.
    let mut html = String::new();
    if !text.is_empty() {
        html.push_str("<p>");
        for ch in text.chars() {
            match ch {
                '&' => html.push_str("&amp;"), '<' => html.push_str("&lt;"), '>' => html.push_str("&gt;"),
                '"' => html.push_str("&quot;"), '\'' => html.push_str("&#x27;"), _ => html.push(ch),
            }
        }
        html.push_str("</p>");
    }
    let visible = visible_text(&html, false).map_err(|_| "The catalogue root notes cannot be indexed as editorial text")?;
    let search = if visible.is_empty() { uri.to_owned() } else { format!("{visible}\n{uri}") };
    let hash = format!("{:x}", Sha256::digest(html.as_bytes()));
    Ok(GeneratedNote { html, search, hash })
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        Some(Value::String(value)) => !value.is_empty(),
        Some(Value::Array(value)) => !value.is_empty(),
        Some(Value::Object(value)) => !value.is_empty(),
        Some(Value::Number(value)) => value.as_f64() != Some(0.0),
    }
}

fn placeholder(value: &str) -> bool {
    matches!(value.trim_matches(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch)),
        "" | "." | "/")
}

/// Python splitlines also recognizes its historical Unicode line separators.
fn location_search(search: &str, prior: &BTreeSet<String>, present: &BTreeSet<String>) -> String {
    let normalized = search.replace("\r\n", "\n");
    let mut lines: Vec<_> = normalized.split_terminator(['\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}',
        '\u{1e}', '\u{85}', '\u{2028}', '\u{2029}']).filter(|line| !prior.contains(*line)).collect();
    let additions: Vec<_> = present.iter().map(String::as_str).filter(|uri| !lines.contains(uri)).collect();
    lines.extend(additions);
    lines.join("\n")
}

pub async fn publish_root(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, root: Root<'_>,
) -> Result<Publication, String> {
    if !root.locations.contains(root.uri) {
        return Err("The catalogue root is missing from its own locations".into());
    }
    let rendered = generated_note(root.notes, root.enrichment, root.uri)?;
    let row = query(
        "SELECT title, revision, lock_version, metadata::text, content_hash, search_text, primary_url,
                read_only, file_media_type, file_size_bytes
         FROM public.memory_items
         WHERE id = $1::text::uuid AND deleted_at IS NULL AND owner_agent_id = $2
           AND owner_user_id IS NULL AND node_kind IN ('file', 'directory') AND source_managed
           AND managed_source_kind = 'file_catalogue' AND managed_source_ref = $3
           AND provider_code = 'native' AND content_type = 'text' AND file_sha256 IS NULL
         FOR UPDATE",
    ).bind(root.item).bind(root.owner).bind(root.source_ref).fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "lock the owned Memory catalogue root", &error))?
        .ok_or("The catalogue root does not match a live Memory projection of the same owner and source")?;

    let old_title: &str = row.get("title");
    let mut metadata: Value = serde_json::from_str(row.get("metadata"))
        .map_err(|_| "Invalid Memory catalogue root metadata")?;
    let old_metadata = metadata.clone();
    let manual_title = truthy(metadata.get("catalogue_manual_title"));
    let manual_content = truthy(metadata.get("catalogue_manual_content"));
    let editable = truthy(metadata.get("catalogue_editable"));
    let fields = metadata.as_object_mut().ok_or("Invalid Memory catalogue root metadata")?;
    fields.insert("catalogue_ref".into(), json!(root.catalogue));
    fields.insert("catalogue_editable".into(), json!(true));
    if placeholder(old_title) { fields.remove("catalogue_manual_title"); }
    if !manual_content { fields.insert("html_text_version".into(), json!(1)); }
    let target: String = if manual_title && !placeholder(old_title) { old_title.to_owned() }
        else if root.source_title.is_empty() { root.uri.chars().take(500).collect() }
        else { root.source_title.chars().take(500).collect() };
    let revised = old_title != target || old_metadata != metadata
        || (!manual_content && rendered.hash != row.get::<&str, _>("content_hash"));
    let publish_body = revised && !manual_content;
    if publish_body && rendered.html.len() > read_limit(&mut **tx, database).await? {
        return Err("The catalogue root notes exceed the configured Memory byte limit".into());
    }

    let url = associate_location(tx, database, root.item, root.uri).await?;
    let prior = read_locations(tx, database, root.item).await?;
    let old_search: &str = row.get("search_text");
    let search = location_search(if publish_body { &rendered.search } else { old_search }, &prior, root.locations);
    let old_primary: Option<&str> = row.get("primary_url");
    let primary = old_primary.filter(|uri| root.locations.contains(*uri)).or_else(|| root.locations.first().map(String::as_str));
    let locations_changed = primary != old_primary || search != old_search || row.get::<Option<&str>, _>("file_media_type").is_some()
        || row.get::<Option<i64>, _>("file_size_bytes").is_some();
    let revision: i32 = row.get("revision");
    if revised {
        // A pre-revision legacy projection may not have a snapshot. Preserve
        // its original pointer and fields without touching existing history.
        query(&format!("{REVISION} ON CONFLICT (item_id, revision) DO NOTHING"))
            .bind(root.item).bind(revision).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "retain the historical root revision", &error))?;
    }
    if revised || locations_changed {
        let updated = query("UPDATE public.memory_items SET title = $3, metadata = $4::text::jsonb,
            resource_id = CASE WHEN $5::text IS NULL THEN resource_id ELSE gen_random_uuid()::text END,
            content = COALESCE($5, content), content_hash = COALESCE($6, content_hash),
            size_bytes = COALESCE(octet_length($5), size_bytes), search_text = $7, primary_url = $8,
            read_only = CASE WHEN $9 THEN false ELSE read_only END,
            file_media_type = NULL, file_size_bytes = NULL,
            node_kind = CASE WHEN $10 THEN 'directory' ELSE node_kind END,
            revision = revision + CASE WHEN $10 THEN 1 ELSE 0 END, lock_version = lock_version + 1
            WHERE id = $1::text::uuid AND lock_version = $2")
            .bind(root.item).bind(row.get::<i32, _>("lock_version")).bind(target).bind(metadata.to_string())
            .bind(publish_body.then_some(rendered.html.as_str())).bind(publish_body.then_some(rendered.hash.as_str()))
            .bind(search).bind(primary).bind(revised && !editable && row.get::<bool, _>("read_only")).bind(revised)
            .execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "reconcile the Memory root title and locations", &error))?;
        if updated.rows_affected() != 1 {
            return Err("The locked catalogue root changed before publication".into());
        }
    }
    if revised {
        let archived = query(REVISION).bind(root.item).bind(revision + 1).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "publish the revision of the owned Memory root", &error))?;
        if archived.rows_affected() != 1 {
            return Err("The catalogue root revision was not recorded".into());
        }
    }
    retire_locations(tx, database, root.item, &prior, root.locations).await?;
    Ok(Publication { revised, url_id: url })
}

/// A changed remote type gets a new identity, not ownership of the former
/// file's title, revisions, other aliases, curated notes or access policy.
pub async fn create_root(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, root: Root<'_>,
) -> Result<String, String> {
    let rendered = generated_note(root.notes, root.enrichment, root.uri)?;
    if rendered.html.len() > read_limit(&mut **tx, database).await? {
        return Err("The catalogue root notes exceed the configured Memory byte limit".into());
    }
    let title: String = if root.source_title.is_empty() { root.uri.chars().take(500).collect() }
        else { root.source_title.chars().take(500).collect() };
    let metadata = json!({"catalogue_ref": root.catalogue, "catalogue_editable": true, "html_text_version": 1});
    let scope = BTreeSet::from([root.uri.to_owned()]);
    let search = location_search(&rendered.search, &scope, &scope);
    let item: String = query_scalar("INSERT INTO public.memory_items
        (id, owner_agent_id, title, node_kind, title_is_projection, provider_code, resource_id, content,
         content_type, media_type, content_profile_version, read_only, deletion_protected, source_managed,
         managed_source_kind, managed_source_ref, content_hash, size_bytes, search_text, primary_url,
         metadata, created_at)
        VALUES (gen_random_uuid(), $1, $2, 'directory', true, 'native', gen_random_uuid()::text, $3,
                'text', 'text/html', 1, false, true, true, 'file_catalogue', $4, $5, octet_length($3),
                $6, $7, $8::text::jsonb, clock_timestamp()) RETURNING id::text")
        .bind(root.owner).bind(title).bind(rendered.html).bind(root.source_ref).bind(rendered.hash)
        .bind(search).bind(root.uri).bind(metadata.to_string()).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "create the new catalogue collection generation", &error))?;
    query(REVISION).bind(&item).bind(1).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "record the first revision of the new catalogue collection", &error))?;
    associate_location(tx, database, &item, root.uri).await
}

async fn read_locations(tx: &mut Transaction<'_, Postgres>, database: &Settings, item: &str) -> Result<BTreeSet<String>, String> {
    Ok(query_scalar::<_, String>("SELECT url FROM public.memory_urls WHERE memory_node_id = $1::text::uuid FOR UPDATE")
        .bind(item).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read historical catalogue locations", &error))?
        .into_iter().collect())
}

async fn retire_locations(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, item: &str,
    prior: &BTreeSet<String>, locations: &BTreeSet<String>,
) -> Result<(), String> {
    let stale: Vec<_> = prior.difference(locations).cloned().collect();
    if !stale.is_empty() {
        // At least the root remains. This retires stale location rows, not
        // Memory, its historical bytes, its source, or its grants.
        query("DELETE FROM public.memory_urls WHERE memory_node_id = $1::text::uuid AND url = ANY($2::text[])")
            .bind(item).bind(&stale).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "retire obsolete locations of the same catalogue root", &error))?;
    }
    Ok(())
}

async fn associate_location(tx: &mut Transaction<'_, Postgres>, database: &Settings, item: &str, uri: &str) -> Result<String, String> {
    let found = query_scalar("SELECT id::text FROM public.memory_urls WHERE memory_node_id = $1::text::uuid AND url = $2")
        .bind(item).bind(uri).fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "find the Memory root location", &error))?;
    if let Some(id) = found { return Ok(id); }
    query_scalar("INSERT INTO public.memory_urls (id, memory_node_id, url) VALUES (gen_random_uuid(), $1::text::uuid, $2) RETURNING id::text")
        .bind(item).bind(uri).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "associate the proven Memory root location", &error))
}

const REVISION: &str = "INSERT INTO public.memory_revisions
    (id, item_id, revision, provider_code, resource_id, content, content_hash, content_type,
     media_type, content_profile_version, title, filename, keywords, metadata)
    SELECT gen_random_uuid(), id, revision, provider_code, resource_id, content, content_hash,
           content_type, media_type, content_profile_version, title, metadata->>'memory_filename', keywords, metadata
    FROM public.memory_items WHERE id = $1::text::uuid AND revision = $2";
