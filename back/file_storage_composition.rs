//! Declare which local Chat and Document references own legacy attachment bytes.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use galaris_database::{PgRow, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};
use galaris_storage::legacy_read::native_resource_id;
use galaris_storage::migration::{self, Kind, LegacyFile, Operation, Roots};
use serde_json::Value;

const GROUP: &str = "core.storage";
const SCHEMA: &[&str] = &[
    "files", "file_aliases", "file_stores", "documents.metadata", "document_revisions.metadata",
    "memory_items.metadata", "memory_revisions.metadata", "document_attachments", "messenger_files",
    "messenger_messages", "messenger_message_files", "connections", "services",
];

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register(GROUP, MoveAttachments(Operation::Transfer))?;
    catalogue.register(GROUP, MoveAttachments(Operation::Retire))
}

struct MoveAttachments(Operation);

fn roots() -> Roots<'static> {
    Roots { managed: Path::new("/data/files"), chat: Path::new("/data/chat"), document: Path::new("/data/memory") }
}

impl NativeAction for MoveAttachments {
    fn spec(&self) -> ActionSpec {
        let (key, phase) = match self.0 {
            Operation::Transfer => ("core.storage.transfer_internal_files", "after_expand"),
            Operation::Retire => ("core.storage.remove_verified_legacy_sources", "after_contract"),
        };
        ActionSpec {
            key, phase, checksum: "verified-inventory-v1", required: true,
            compatible_checksums: &[], requires_schema: SCHEMA,
            when_any: &[Trigger::TableAdded("files"), Trigger::TableAdded("file_aliases")],
        }
    }

    async fn satisfied(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
        let sources = inventory(tx, database).await?;
        migration::satisfied(tx, database, roots(), sources, self.0).await
    }

    async fn apply(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _completed: bool) -> Result<(), String> {
        let sources = inventory(tx, database).await?;
        migration::apply(tx, database, roots(), sources, self.0).await
    }
}

type Inventory = BTreeMap<(Kind, String), LegacyFile>;

async fn inventory(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<Vec<LegacyFile>, String> {
    let fail = |error| sql_diagnostic(database, "read internal attachment ownership", &error);
    // Keep application ownership stable through the receipt transaction.
    query("SET LOCAL lock_timeout = '10s'").execute(&mut **tx).await.map_err(fail)?;
    query("LOCK TABLE public.documents, public.document_revisions, public.memory_items, public.memory_revisions,
                      public.document_attachments, public.messenger_files, public.messenger_messages,
                      public.messenger_message_files IN SHARE MODE")
        .execute(&mut **tx).await.map_err(fail)?;
    let mut entries = BTreeMap::new();
    let snapshots = query("SELECT id::text AS document_uuid, metadata::text AS metadata FROM public.documents
        UNION ALL SELECT document_id::text, metadata::text FROM public.document_revisions
        UNION ALL SELECT id::text, metadata::text FROM public.memory_items
        UNION ALL SELECT item_id::text, metadata::text FROM public.memory_revisions")
        .fetch_all(&mut **tx).await.map_err(fail)?;
    document_snapshots(&mut entries, snapshots, false, database)?;
    if query_scalar::<_, bool>("SELECT to_regclass('galaris_migration.memory_document_split_rows') IS NOT NULL")
        .fetch_one(&mut **tx).await.map_err(fail)?
    {
        let snapshots = query("SELECT COALESCE(snapshot->>'item_id', snapshot->>'id') AS document_uuid,
                    (snapshot->'metadata')::text AS metadata FROM galaris_migration.memory_document_split_rows
                WHERE table_name IN ('memory_items', 'memory_revisions')")
            .fetch_all(&mut **tx).await.map_err(fail)?;
        document_snapshots(&mut entries, snapshots, true, database)?;
    }
    if query_scalar::<_, bool>("SELECT to_regclass('galaris_migration.document_independence_rows') IS NOT NULL")
        .fetch_one(&mut **tx).await.map_err(fail)?
    {
        let snapshots = query("SELECT COALESCE(snapshot->>'document_id', snapshot->>'item_id', snapshot->>'id') AS document_uuid,
                    (snapshot->'metadata')::text AS metadata FROM galaris_migration.document_independence_rows
                WHERE source IN ('documents', 'document_revisions', 'memory_items', 'memory_revisions')")
            .fetch_all(&mut **tx).await.map_err(fail)?;
        document_snapshots(&mut entries, snapshots, true, database)?;
    }

    // A forget tombstone is only a description. Historical manifests and
    // immutable archives above still own their references to retained bytes.
    let attached = query("SELECT a.id::text AS identifier, a.document_id::text AS document_uuid
         FROM public.document_attachments a JOIN public.documents d ON d.id = a.document_id AND d.deleted_at IS NULL")
        .fetch_all(&mut **tx).await.map_err(fail)?;
    for row in attached {
        let id: String = row.try_get("identifier").map_err(fail)?;
        let document: String = row.try_get("document_uuid").map_err(fail)?;
        if !entries.contains_key(&(Kind::Document, id.clone())) {
            add(&mut entries, Kind::Document, &id, None, None, format!("document://{document}/attachments/{id}"));
        }
    }

    // Journal rows from external connectors stay entirely outside the migration.
    let chats = query("SELECT f.id::text AS identifier, f.name, f.mime_type, m.room_id
         FROM public.messenger_files f JOIN public.connections c ON c.id = f.connection_id
         JOIN public.services t ON t.id = c.service_id AND t.code = 'chat'
         LEFT JOIN public.messenger_message_files a ON a.file_id = f.id
         LEFT JOIN public.messenger_messages m ON m.id = a.message_id ORDER BY f.id, m.room_id")
        .fetch_all(&mut **tx).await.map_err(fail)?;
    for row in chats {
        let id: String = row.try_get("identifier").map_err(fail)?;
        let room: Option<&str> = row.try_get("room_id").map_err(fail)?;
        let alias = match room {
            Some(room) if !room.is_empty() => chat_uri(room, &id)?,
            _ => format!("unattached://{id}"),
        };
        add(&mut entries, Kind::Chat, &id, row.try_get("name").map_err(fail)?, row.try_get("mime_type").map_err(fail)?, alias);
    }
    Ok(entries.into_values().collect())
}

fn document_snapshots(entries: &mut Inventory, rows: Vec<PgRow>, archived: bool, database: &Settings) -> Result<(), String> {
    let fail = |error| sql_diagnostic(database, "decode internal attachment ownership", &error);
    for row in rows {
        let metadata: Option<&str> = row.try_get("metadata").map_err(fail)?;
        let Some(metadata) = metadata else { continue };
        let value: Value = serde_json::from_str(metadata).map_err(|_| "Invalid document attachment metadata")?;
        let Some(metadata) = value.as_object() else { continue };
        let doc = native_resource_id(row.try_get("document_uuid").map_err(fail)?)?;
        for key in ["document_attachments", "retained_document_attachments"] {
            let Some(references) = metadata.get(key) else { continue };
            let references = references.as_array().ok_or("Invalid internal document attachment inventory")?;
            for reference in references {
                let id = native_resource_id(reference.get("id").and_then(Value::as_str)
                    .ok_or("Invalid internal document attachment identity")?)?;
                let name = reference.get("name").and_then(Value::as_str);
                let media_type = reference.get("media_type").and_then(Value::as_str);
                let entry = add(entries, Kind::Document, &id, name, media_type, format!("document://{doc}/attachments/{id}"));
                if archived { entry.aliases.insert(format!("archive-file://memory-document-split/{doc}/{id}")); }
            }
        }
    }
    Ok(())
}

fn add<'a>(
    entries: &'a mut Inventory, kind: Kind, id: &str, name: Option<&str>, media_type: Option<&str>, alias: String,
) -> &'a mut LegacyFile {
    let entry = entries.entry((kind, id.to_owned())).or_insert_with(|| LegacyFile {
        kind, uuid: id.to_owned(), name: name.filter(|name| !name.is_empty()).unwrap_or(id).to_owned(),
        media_type: media_type.filter(|mime| !mime.is_empty()).unwrap_or("application/octet-stream").to_owned(),
        aliases: BTreeSet::new(),
    });
    entry.aliases.insert(alias);
    entry
}

fn chat_uri(room: &str, id: &str) -> Result<String, String> {
    let room = room.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c));
    if room.is_empty() { return Err("Invalid internal Chat room locator".into()); }
    // Match Messenger's attachment_resource_uri, including quoting slashes and '%' signs.
    let mut alias = String::from("chat://");
    for byte in room.bytes() {
        if byte.is_ascii_alphanumeric() || b"!$&'()*+,-.;=@_~:".contains(&byte) {
            alias.push(char::from(byte));
        } else {
            write!(alias, "%{byte:02X}").map_err(|_| "Could not encode internal Chat room locator")?;
        }
    }
    write!(alias, "/{id}").map_err(|_| "Could not encode internal Chat attachment identity")?;
    Ok(alias)
}
