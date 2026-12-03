//! Preserve the legacy resource ACLs before removing the old storage bindings.

use galaris_database::{Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};
use serde_json::Value;

pub mod runtime;

const NAMESPACE_URL: [u8; 16] = [0x6b, 0xa7, 0xb8, 0x11, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30, 0xc8];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LegacyResource {
    Document,
    DocumentTag,
    MemoryItem,
    Dataset,
    ProcessDefinition,
}

use LegacyResource::*;

// Expansion leaves the old tables in place until their evidence has been
// consumed. Transfer old Memory-backed Documents before visiting Documents.
const TRANSFER_ORDER: &[LegacyResource] = &[MemoryItem, Document, DocumentTag, Dataset, ProcessDefinition];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Principal { Agent, User, Team }

struct Binding {
    table: &'static str,
    identity_type: &'static str,
    kind: &'static str,
    grant_sources: &'static [(&'static str, &'static str, Option<Principal>)],
}

impl LegacyResource {
    fn binding(self) -> Binding {
        let (table, kind, identity_type, grant_sources) = match self {
            Document => ("documents", "document", "uuid", &[][..]),
            DocumentTag => ("document_tags", "document", "uuid", &[][..]),
            MemoryItem => ("memory_items", "memory", "uuid", &[
                ("memory_item_grants", "item_id", Some(Principal::Agent)),
                ("document_user_grants", "item_id", Some(Principal::User)),
                ("document_team_grants", "item_id", Some(Principal::Team)),
            ][..]),
            Dataset => ("datasets", "dataset", "uuid", &[("dataset_grants", "dataset_id", None)][..]),
            ProcessDefinition => ("process_definitions", "process", "integer", &[("process_definition_grants", "process_id", None)][..]),
        };
        Binding { table, identity_type, kind, grant_sources }
    }
}

#[derive(PartialEq, Eq)]
struct Grant {
    agent_id: Option<i32>,
    user_id: Option<i32>,
    team_id: Option<i32>,
    can_write: bool,
}

impl Grant {
    fn from_source(row: &Value, principal: Option<Principal>) -> Result<Self, String> {
        let identity = |column, kind| match row.get(column) {
            _ if principal.is_some_and(|p| p != kind) => Ok(None),
            None | Some(Value::Null) => Ok(None),
            Some(value) => value.as_i64().and_then(|id| i32::try_from(id).ok())
                .map(Some).ok_or("Malformed legacy sharing principal"),
        };
        let can_write = match row.get("can_write") {
            Some(Value::Bool(value)) => *value,
            Some(Value::Null) => false,
            _ => return Err("Malformed legacy sharing write flag".into()),
        };
        Ok(Self {
            agent_id: identity("agent_id", Principal::Agent)?,
            user_id: identity("user_id", Principal::User)?,
            team_id: identity("team_id", Principal::Team)?,
            can_write,
        })
    }

    fn principal_key(&self) -> Result<String, String> {
        [("agent_id", self.agent_id), ("user_id", self.user_id), ("team_id", self.team_id)].iter()
            .find_map(|(name, id)| id.map(|id| format!("{name}:{id}")))
            .ok_or_else(|| "Legacy sharing grant has no principal".into())
    }

    fn legacy_json(&self) -> String {
        // The historical digest uses Python json.dumps(sort_keys=True) with
        // default spaces. A noncanonical encoding changes upgrade identities.
        let integer = |id: Option<i32>| id.map_or_else(|| "null".to_owned(), |id| id.to_string());
        format!(r#"{{"agent_id": {}, "can_write": {}, "team_id": {}, "user_id": {}}}"#,
            integer(self.agent_id), self.can_write, integer(self.team_id), integer(self.user_id))
    }
}

fn legacy_acl_hash(global: i32, group: i32, grants: &[Grant]) -> String {
    let rows = grants.iter().map(Grant::legacy_json).collect::<Vec<_>>().join(", ");
    let snapshot = format!(r#"{{"global_access": {global}, "grants": [{rows}], "group_access": {group}}}"#);
    format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(snapshot.as_bytes()))
}

fn uuid5(namespace: &[u8; 16], name: &str) -> [u8; 16] {
    let mut sha = <sha1::Sha1 as sha1::Digest>::new();
    sha1::Digest::update(&mut sha, namespace);
    sha1::Digest::update(&mut sha, name.as_bytes());
    let hash = sha1::Digest::finalize(sha);
    let mut id = [0u8; 16];
    id.copy_from_slice(&hash[..16]);
    id[6] = 0x50 | (id[6] & 0x0f);
    id[8] = 0x80 | (id[8] & 0x3f);
    id
}

fn uuid_text(id: &[u8; 16]) -> String {
    let hex = id.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

fn access(source: &Value, field: &str, fallback: i32) -> Result<i32, String> {
    match source.get(field) {
        None | Some(Value::Null) => Ok(fallback),
        Some(value) => value.as_i64().and_then(|number| i32::try_from(number).ok())
            .map(|number| if number == 0 { fallback } else { number })
            .ok_or_else(|| "Malformed legacy sharing access level".into()),
    }
}

async fn access_projection(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, table: &str,
) -> Result<String, String> {
    const FIELDS: &[&str] = &["global_access", "group_access", "visibility", "node_kind"];
    let columns: Vec<String> = query_scalar(
        "SELECT column_name::text FROM information_schema.columns
         WHERE table_schema = 'public' AND table_name = $1 AND column_name = ANY($2::text[])",
    ).bind(table).bind(FIELDS).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "inspect legacy access evidence", &error))?;
    // Read only the old access values, without loading content or making the
    // historical optional columns a prerequisite of current resources.
    let fields = FIELDS.iter().map(|name| {
        if columns.iter().any(|column| column.as_str() == *name) {
            format!("'{name}', r.{name}")
        } else {
            format!("'{name}', NULL")
        }
    }).collect::<Vec<_>>().join(", ");
    Ok(format!("jsonb_build_object({fields})"))
}

/// Backfill one previously declared legacy binding in the caller's transaction.
/// This function performs no commits and never modifies a bound policy.
pub async fn transfer_resource_acl(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, resource: LegacyResource,
) -> Result<(), String> {
    let binding = resource.binding();
    let access = access_projection(tx, database, binding.table).await?;
    let document_access = if resource == MemoryItem {
        Some(access_projection(tx, database, "documents").await?)
    } else {
        None
    };
    let scan = format!(
        "SELECT id::text AS identity, {access} AS source FROM public.{} r
         WHERE share_id IS NULL ORDER BY id LIMIT 100 FOR UPDATE",
        binding.table,
    );
    loop {
        let rows = query(&scan).fetch_all(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "read the next batch of legacy sharing sources", &error))?;
        if rows.is_empty() {
            break;
        }
        for row in rows {
            let decode = |error| sql_diagnostic(database, "decode legacy sharing source", &error);
            let identity: &str = row.try_get("identity").map_err(decode)?;
            let source: Value = row.try_get("source").map_err(decode)?;
            transfer_row(tx, database, &binding, document_access.as_deref(), identity, source).await?;
        }
    }
    if resource == MemoryItem {
        query("UPDATE public.documents d SET share_id = m.share_id, share_kind = 'document'
               FROM public.memory_items m WHERE m.id = d.memory_item_id AND d.share_id IS NULL")
            .execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "attach historical Document policies", &error))?;
    }
    Ok(())
}

async fn transfer_row(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, binding: &Binding,
    document_access: Option<&str>, identity: &str, mut source: Value,
) -> Result<(), String> {
    let mut kind = binding.kind;
    if let Some(document_access) = document_access {
        if source["node_kind"] == "document" {
            kind = "document";
        }
        if let Some(document) = query_scalar::<_, Value>(&format!(
            "SELECT {document_access} FROM public.documents r WHERE memory_item_id = $1::text::uuid",
        )).bind(identity).fetch_optional(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "read historical Document access levels", &error))?
        {
            source = document;
            kind = "document";
        }
    }
    let global = access(&source, "global_access", i32::from(source["visibility"] == "public"))?;
    let group = access(&source, "group_access", 0)?;
    let mut grants = Vec::new();
    for (table, foreign, principal) in binding.grant_sources {
        let sql = format!("SELECT to_jsonb(g) FROM public.{table} g WHERE {foreign} = $1::text::{}", binding.identity_type);
        for row in query_scalar::<_, Value>(&sql).bind(identity).fetch_all(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "read legacy resource grants", &error))?
        {
            grants.push(Grant::from_source(&row, *principal)?);
        }
    }
    grants.sort_by_cached_key(Grant::legacy_json);
    let digest = legacy_acl_hash(global, group, &grants);
    let policy = uuid5(&NAMESPACE_URL, &format!("galaris:sharing:{}:{identity}", binding.table));
    let policy_id = uuid_text(&policy);
    query("INSERT INTO public.share_configs (id, resource_kind, global_access, group_access, revision, legacy_acl_hash)
           VALUES ($1::text::uuid, $2, $3, $4, 1, $5) ON CONFLICT (id) DO NOTHING")
        .bind(&policy_id).bind(kind).bind(global).bind(group).bind(&digest).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "insert an exclusive legacy share policy", &error))?;
    let existing = query("SELECT resource_kind, legacy_acl_hash FROM public.share_configs WHERE id = $1::text::uuid")
        .bind(&policy_id).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "check an existing legacy share policy identity", &error))?;
    let decode = |error| sql_diagnostic(database, "decode an existing share policy", &error);
    if existing.try_get::<&str, _>("resource_kind").map_err(decode)? != kind
        || existing.try_get::<Option<&str>, _>("legacy_acl_hash").map_err(decode)? != Some(digest.as_str())
    {
        return Err("Legacy sharing identity conflicts with an existing configuration".into());
    }
    for grant in &grants {
        let grant_id = uuid_text(&uuid5(&policy, &grant.principal_key()?));
        query("INSERT INTO public.share_grants (id, share_id, agent_id, user_id, team_id, can_write)
               VALUES ($1::text::uuid, $2::text::uuid, $3, $4, $5, $6) ON CONFLICT (id) DO NOTHING")
            .bind(grant_id).bind(&policy_id).bind(grant.agent_id).bind(grant.user_id).bind(grant.team_id).bind(grant.can_write)
            .execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "copy a legacy resource grant", &error))?;
    }
    let mut copied = query_scalar::<_, Value>(
        "SELECT jsonb_build_object('agent_id', agent_id, 'user_id', user_id, 'team_id', team_id, 'can_write', can_write)
         FROM public.share_grants WHERE share_id = $1::text::uuid",
    ).bind(&policy_id).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read copied resource grants", &error))?
        .iter().map(|row| Grant::from_source(row, None)).collect::<Result<Vec<_>, _>>()?;
    copied.sort_by_cached_key(Grant::legacy_json);
    if copied != grants {
        return Err("Legacy sharing transfer did not preserve all grants".into());
    }
    let sql = format!(
        "UPDATE public.{} SET share_id = $1::text::uuid, share_kind = $2 WHERE id = $3::text::{}",
        binding.table, binding.identity_type,
    );
    query(&sql).bind(&policy_id).bind(kind).bind(identity).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "attach the verified legacy share policy", &error))?;
    Ok(())
}

async fn has_column(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, table: &str, column: &str,
) -> Result<bool, String> {
    query_scalar("SELECT EXISTS (SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public' AND table_name = $1 AND column_name = $2)")
        .bind(table).bind(column).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "inspect the legacy sharing schema", &error))
}

/// Transfer every present legacy binding using the caller's transaction.
/// Domain migrations can compose this with their own durable writes.
pub async fn transfer_legacy_sharing(
    tx: &mut Transaction<'_, Postgres>, database: &Settings,
) -> Result<(), String> {
    for &resource in TRANSFER_ORDER {
        if has_column(tx, database, resource.binding().table, "share_id").await? {
            transfer_resource_acl(tx, database, resource).await?;
        }
    }
    Ok(())
}

async fn complete(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
    for resource in [Document, DocumentTag, MemoryItem, Dataset, ProcessDefinition] {
        let table = resource.binding().table;
        if has_column(tx, database, table, "share_id").await?
            && query_scalar::<_, bool>(&format!(
                "SELECT EXISTS (SELECT 1 FROM public.{table} r LEFT JOIN public.share_configs s ON s.id = r.share_id
                 WHERE r.share_id IS NULL OR s.id IS NULL OR s.resource_kind IS DISTINCT FROM r.share_kind)",
            )).fetch_one(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "verify migrated resource policies", &error))?
        {
            return Ok(false);
        }
    }
    if has_column(tx, database, "documents", "memory_item_id").await?
        && has_column(tx, database, "memory_items", "share_id").await?
        && query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM public.documents d JOIN public.memory_items m ON m.id = d.memory_item_id
             WHERE d.share_id IS DISTINCT FROM m.share_id)",
        ).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify historical Document policy bindings", &error))?
    {
        return Ok(false);
    }
    query_scalar("SELECT NOT EXISTS (
        SELECT share_id FROM (
            SELECT share_id FROM public.documents UNION ALL SELECT share_id FROM public.document_tags
            UNION ALL SELECT share_id FROM public.datasets UNION ALL SELECT share_id FROM public.process_definitions
        ) owners WHERE share_id IS NOT NULL GROUP BY share_id HAVING count(*) > 1
    )").fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "verify exclusive legacy resource policy ownership", &error))
}

struct ResourceAcls;

impl NativeAction for ResourceAcls {
    fn spec(&self) -> ActionSpec {
        ActionSpec {
            key: "app.share.resource_acls",
            phase: "after_expand",
            checksum: "exclusive-configs-preserve-grants-and-live-owner-groups-v1",
            required: true,
            compatible_checksums: &[],
            requires_schema: &[],
            when_any: &[
                Trigger::TableAdded("share_configs"),
                Trigger::ColumnAdded("documents.share_id"),
                Trigger::ColumnAdded("document_tags.share_id"),
                Trigger::ColumnAdded("datasets.share_id"),
                Trigger::ColumnAdded("process_definitions.share_id"),
            ],
        }
    }

    async fn satisfied(&self, tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<bool, String> {
        complete(tx, database).await
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        transfer_legacy_sharing(tx, database).await
    }
}

pub fn register_actions(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.share", ResourceAcls)
}
