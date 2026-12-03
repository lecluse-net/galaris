//! Reconcile existing collection roots without opening a provider or expanding its grants.

use std::collections::BTreeSet;
use std::io::{BufRead, Write};

use galaris_database::{Acquire, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_memory::catalogue_publication::{Root, create_root, lock_fingerprinted_file, publish_root};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

pub const KEY: &str = "app.file_share.catalogue_root_titles";
pub const GROUP: &str = "app.file_share";
pub const DEPENDENCIES: &[&str] = &["app.services.mandatory.services", "app.memory.catalogue_editability"];

const ROOTS: &str = "
    SELECT e.id::text AS id, e.agent_id, e.connection_id, e.generation, e.uri, e.descriptor::text AS descriptor,
           u.memory_node_id::text AS memory_node_id, u.id::text AS url_id,
           e.notes, e.enrichment_text, e.file_sha256, e.fingerprint_version, e.source_version, e.binding_stamp, e.runtime
    FROM public.file_catalog_entries e JOIN public.memory_urls u ON u.id = e.memory_url_id";
const ROOTS_PAGE: &str = "
    WHERE e.present AND e.uri ~* '^[a-z][a-z0-9+.-]*:///?$' AND ($1::text IS NULL OR e.id > $1::text::uuid)
    ORDER BY e.id LIMIT 100 FOR UPDATE OF e FOR SHARE OF u";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    database: Settings,
}

fn collection_descriptor(text: &str) -> Option<bool> {
    let value: Value = serde_json::from_str(text).ok()?;
    let descriptor = value.as_object()?;
    descriptor.get("uri")?.as_str()?;
    for key in ["name", "media_type"] {
        if descriptor.get(key).is_some_and(|field| !field.is_string()) { return None }
    }
    for key in ["label_code", "modified_at", "checksum", "etag"] {
        if descriptor.get(key).is_some_and(|field| !field.is_null() && !field.is_string()) { return None }
    }
    for (key, minimum) in [("size", 0), ("revision", 1), ("lock_version", 1)] {
        if descriptor.get(key).is_some_and(|field| !field.is_null() && !descriptor_integer(field, minimum)) {
            return None;
        }
    }
    if descriptor.get("metadata").is_some_and(|field| !field.is_object())
        || descriptor.get("capabilities").is_some_and(|field| !field.as_array().is_some_and(|values| values.iter().all(|cap| matches!(
            cap.as_str(), Some("append" | "copy" | "create" | "delete" | "edit" | "info" | "list" | "move" |
                                "read" | "rename" | "search" | "share" | "write")))))
        || descriptor.get("indexing_status").is_some_and(|field| !matches!(field.as_str(), Some("excluded" | "indexed" | "failed")))
    {
        return None;
    }
    match descriptor.get("is_collection") {
        None => Some(false),
        Some(Value::Bool(value)) => Some(*value),
        Some(value) if value.is_number() => match value.as_f64()? {
            0.0 => Some(false), 1.0 => Some(true), _ => None,
        },
        Some(Value::String(value)) => match value.to_ascii_lowercase().as_str() {
            "1" | "on" | "t" | "true" | "y" | "yes" => Some(true),
            "0" | "off" | "f" | "false" | "n" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn descriptor_integer(value: &Value, minimum: u8) -> bool {
    match value {
        Value::Bool(value) => u8::from(*value) >= minimum,
        Value::Number(number) => number.as_f64().is_some_and(|value| value.is_finite() && value.fract() == 0.0 && value >= f64::from(minimum)),
        Value::String(text) => {
            // Pydantic's historical fields accept a signed decimal integer,
            // grouping underscores and a zero-only fraction, not exponents.
            let text = text.trim();
            let negative = text.starts_with('-');
            let text = text.strip_prefix(['+', '-']).unwrap_or(text);
            let (whole, fraction) = match text.split_once('.') {
                Some((whole, fraction)) if !fraction.is_empty() && fraction.bytes().all(|c| c == b'0') => (whole, fraction),
                Some(_) => return false,
                None => (text, ""),
            };
            if whole.len().saturating_add(fraction.len()) > 4300
                || !whole.split('_').all(|digits| !digits.is_empty() && digits.bytes().all(|digit| digit.is_ascii_digit()))
            {
                return false;
            }
            if whole.bytes().any(|c| matches!(c, b'1'..=b'9')) { !negative } else { minimum == 0 }
        }
        _ => false,
    }
}

/// Also used by the retained command transport for older management callers.
pub async fn reconcile_compiled(database: &Settings) -> Result<usize, String> {
    let mut connection = database.connect_for_write("galaris-file-catalogue-roots").await?;
    let mut tx = connection.begin().await.map_err(|cause| error(database, "begin catalogue root repair", &cause))?;
    let result = async {
        query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").execute(&mut *tx).await
            .map_err(|cause| error(database, "freeze catalogue root repair snapshot", &cause))?;
        apply(&mut tx, database, None).await
    }.await;
    match result {
        Ok(changed) => {
            tx.commit().await.map_err(|cause| error(database, "commit catalogue root publications", &cause))?;
            Ok(changed)
        }
        Err(cause) => match tx.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!("{cause}\n{}", self::error(database, "roll back catalogue root publications", &error))),
        },
    }
}

/// Republish only the roots of the Service locked by the definition editor.
/// The caller owns commit and rollback of both the Service and its projections.
pub async fn reconcile_service_in(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, service_id: i32,
) -> Result<usize, String> {
    apply(tx, database, Some(service_id)).await
}

async fn apply(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, service_id: Option<i32>,
) -> Result<usize, String> {
    let mut cursor: Option<String> = None;
    let mut changed = 0;
    // Pin each exact Connection as well as its observation in a scoped write.
    // It must not move away from the editor's Service during publication.
    let sql = if service_id.is_some() {
        format!("{ROOTS}
            JOIN public.connections c ON c.id = e.connection_id AND c.service_id = $2
            {ROOTS_PAGE}, c")
    } else {
        format!("{ROOTS}{ROOTS_PAGE}")
    };
    loop {
        let statement = query(&sql).bind(cursor.as_deref());
        let statement = match service_id { Some(id) => statement.bind(id), None => statement };
        let rows = statement.fetch_all(&mut **tx).await
            .map_err(|cause| error(database, "select catalogue roots", &cause))?;
        for row in &rows {
            let id: &str = row.get("id");
            cursor = Some(id.to_owned());
            if !collection_descriptor(row.get("descriptor")).ok_or("Invalid historical catalogue root descriptor")? {
                continue;
            }
            let uri: &str = row.get("uri");
            let (scheme, _) = uri.split_once("://").ok_or("Invalid historical catalogue root URI")?;
            let scheme = scheme.to_ascii_lowercase();
            if matches!(scheme.as_str(), "http" | "https" | "workspace" | "processus") {
                return Err("Invalid historical catalogue root URI".into());
            }
            let generation: i32 = row.get("generation");
            if generation < 1 { return Err("The catalogue root has an invalid generation".into()); }
            let owner = row.get::<i32, _>("agent_id");
            let connection = row.get::<Option<i32>, _>("connection_id");
            let item: &str = row.get("memory_node_id");
            if let Some(hash) = row.get::<Option<&str>, _>("file_sha256").filter(|hash| !hash.is_empty()) {
                if service_id.is_some() {
                    // This is a former file binding, not a settled root. A
                    // label-only edit cannot retire it and assign a new identity.
                    return Err("The catalogue root still requires a historical file binding repair".into());
                }
                if row.get::<Option<&str>, _>("fingerprint_version") == row.get::<Option<&str>, _>("source_version") {
                    // The historical branch validates this as a file locator
                    // without allowing an empty root. The current evidence is
                    // contradictory, and neither owner may reinterpret it.
                    return Err("A resource URI requires a locator.".into());
                }
                let previous = lock_fingerprinted_file(tx, database, item, owner, hash).await?;
                // A proven old file with a changed provider version is not the
                // new collection. Preserve its other locations, or apply the
                // Memory owner's last-location retirement before starting afresh.
                let next_generation = generation.checked_add(1).ok_or("Catalogue root generation overflow")?;
                let label = title(tx, database, connection, owner, &scheme).await?;
                detach_former_parent(tx, database, id, item, uri, connection, row.get("binding_stamp"), row.get("runtime")).await?;
                query("UPDATE public.file_catalog_entries SET file_sha256 = NULL, fingerprint_version = NULL,
                       memory_url_id = NULL, generation = $2 WHERE id = $1::text::uuid")
                    .bind(id).bind(next_generation).execute(&mut **tx).await
                    .map_err(|cause| error(database, "retire the previous file binding for the catalogue root", &cause))?;
                let locations = locations(tx, database, item, None, owner).await?;
                previous.reconcile_locations(tx, database, &locations).await?;
                let source = format!("{id}:generation:{next_generation}");
                let target = create_root(tx, database, Root { catalogue: id, item, owner, source_ref: &source,
                    uri, source_title: &label, notes: row.get("notes"), enrichment: row.get("enrichment_text"),
                    locations: &locations }).await?;
                bind_location(tx, database, id, &target).await?;
                changed += 1;
                continue;
            }
            let title = title(tx, database, connection, owner, &scheme).await?;
            let locations = locations(tx, database, item, Some(id), owner).await?;
            let source = if generation == 1 { id.to_owned() } else { format!("{id}:generation:{generation}") };
            let publication = publish_root(tx, database, Root { catalogue: id, item, owner, source_ref: &source,
                uri, source_title: &title, notes: row.get("notes"), enrichment: row.get("enrichment_text"), locations: &locations }).await?;
            if publication.url_id != row.get::<&str, _>("url_id") {
                bind_location(tx, database, id, &publication.url_id).await?;
            }
            changed += usize::from(publication.revised);
        }
        if rows.len() < 100 { return Ok(changed); }
    }
}

async fn bind_location(tx: &mut Transaction<'_, Postgres>, database: &Settings, entry: &str, url: &str) -> Result<(), String> {
    let updated = query("UPDATE public.file_catalog_entries SET memory_url_id = $2::text::uuid WHERE id = $1::text::uuid")
        .bind(entry).bind(url).execute(&mut **tx).await
        .map_err(|cause| error(database, "bind the existing catalogue root location", &cause))?;
    if updated.rows_affected() != 1 { return Err("The locked catalogue binding changed during publication".into()); }
    Ok(())
}

async fn detach_former_parent(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, entry: &str, item: &str, uri: &str,
    connection: Option<i32>, stamp: &str, runtime: &str,
) -> Result<(), String> {
    let trimmed = uri.trim_end_matches('/');
    let parent = format!("{}/", trimmed.rsplit_once('/').map_or(trimmed, |(parent, _)| parent));
    let shared: bool = query_scalar("SELECT EXISTS (SELECT 1 FROM public.file_catalog_entries e
           JOIN public.memory_urls u ON u.id = e.memory_url_id
           WHERE e.id <> $1::text::uuid AND e.present AND u.memory_node_id = $2::text::uuid
             AND e.connection_id IS NOT DISTINCT FROM $3 AND e.binding_stamp = $4 AND e.runtime = $5
             AND starts_with(e.uri, $6) AND strpos(substr(e.uri, char_length($6) + 1), '/') = 0)")
        .bind(entry).bind(item).bind(connection).bind(stamp).bind(runtime).bind(&parent)
        .fetch_one(&mut **tx).await.map_err(|cause| error(database, "check remaining parent evidence of the former file", &cause))?;
    if !shared {
        query("UPDATE public.memory_links SET deleted_at = now(), deleted_by = NULL
            WHERE target_item_id = $1::text::uuid AND relation_type = 'parent_of' AND projection_key = 'file_catalogue'
              AND deleted_at IS NULL AND source_item_id IN (
                SELECT u.memory_node_id FROM public.file_catalog_entries e JOIN public.memory_urls u ON u.id = e.memory_url_id
                WHERE e.connection_id IS NOT DISTINCT FROM $2 AND e.binding_stamp = $3 AND e.runtime = $4 AND e.uri = $5)")
            .bind(item).bind(connection).bind(stamp).bind(runtime).bind(parent).execute(&mut **tx).await
            .map_err(|cause| error(database, "detach only the file catalogue parent link", &cause))?;
    }
    Ok(())
}

async fn title(tx: &mut Transaction<'_, Postgres>, database: &Settings, connection: Option<i32>, owner: i32, scheme: &str) -> Result<String, String> {
    if let Some(connection) = connection {
        let service = query(
            "SELECT c.agent_id, s.code, s.label FROM public.connections c JOIN public.services s ON s.id = c.service_id
             WHERE c.id = $1 FOR SHARE OF c, s",
        ).bind(connection).fetch_optional(&mut **tx).await
            .map_err(|cause| error(database, "read the catalogue root Service label", &cause))?;
        if let Some(service) = service {
            if service.get::<i32, _>("agent_id") != owner {
                return Err("The catalogue root connection belongs to another agent".into());
            }
            if service.get::<&str, _>("code") == scheme {
                let raw: &str = service.get("label");
                let label = raw.trim_matches(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch));
                if !raw.is_empty() && !matches!(label, "." | "/") { return Ok(label.to_owned()); }
            }
        }
    }
    Ok(format!("{scheme}://"))
}

async fn locations(tx: &mut Transaction<'_, Postgres>, database: &Settings, item: &str, repairable_root: Option<&str>, owner: i32) -> Result<BTreeSet<String>, String> {
    let rows = query("SELECT e.id::text AS id, e.agent_id, e.uri, u.url FROM public.file_catalog_entries e
         JOIN public.memory_urls u ON u.id = e.memory_url_id
         WHERE e.present AND u.memory_node_id = $1::text::uuid FOR UPDATE OF e FOR SHARE OF u")
        .bind(item).fetch_all(&mut **tx).await
        .map_err(|cause| error(database, "verify the current catalogue root locations", &cause))?;
    let mut values = BTreeSet::new();
    for row in rows {
        let uri: &str = row.get("uri");
        if row.get::<i32, _>("agent_id") != owner
            || (Some(row.get::<&str, _>("id")) != repairable_root && row.get::<&str, _>("url") != uri)
        {
            return Err("The catalogue root has a contradictory location or owner".into());
        }
        values.insert(uri.to_owned());
    }
    Ok(values)
}

fn error(database: &Settings, stage: &str, cause: &galaris_database::Error) -> String {
    if let Some(pg) = cause.as_database_error() {
        return format!("{stage}: SQLSTATE {}", pg.code().as_deref().unwrap_or("unknown"));
    }
    format!("{stage}: {}", database.diagnostic(cause))
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid catalogue root title reconciliation request")?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
        .map_err(|_| "could not start catalogue root title reconciliation")?;
    let changed = runtime.block_on(reconcile_compiled(&request.database))?;
    send(output, json!({"reconciled":true, "updated":changed})).map_err(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn historical_root_descriptor_distinguishes_opaque_times_and_bounded_fields() {
        let historical = json!({"uri":"console:///", "is_collection":"yes", "size":"1_000.0",
            "modified_at":"historical clock value", "revision":"18446744073709551616",
            "lock_version":"+1", "capabilities":["list","info"]});
        assert_eq!(collection_descriptor(&historical.to_string()), Some(true));
        for (field, invalid) in [("modified_at", json!(123)), ("size", json!("1e3")), ("revision", json!(0)),
            ("lock_version", json!("1.5")), ("is_collection", json!("collection"))] {
            let mut candidate = historical.clone();
            candidate[field] = invalid;
            assert_eq!(collection_descriptor(&candidate.to_string()), None, "{field}");
        }
    }
}
