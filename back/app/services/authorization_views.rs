//! Give migration consumers resource identities without exposing authorization payloads.

use std::collections::BTreeMap;

use galaris_database::{Error, PgConnection, Postgres, Row, Settings, Transaction, query};
use galaris_params::ParameterEncryption;
use serde_json::Value;

const PAGE_SIZE: usize = 200;
const CREATED_ORDER: &str = "(extract(epoch FROM created_at) * 1000000)::numeric(24,0)::text AS created_order";

/// Reference only the approvals this human can still decide. The caller has
/// already selected the permitted, persisted context keys.
pub async fn pending_context_ids(
    db: &mut PgConnection,
    approver: i32,
    contexts: &[String],
) -> Result<BTreeMap<String, Vec<String>>, Error> {
    let mut result = BTreeMap::<_, Vec<_>>::new();
    if contexts.is_empty() {
        return Ok(result);
    }
    for row in query(
        "SELECT context_key,id::text FROM public.service_action_authorizations
         WHERE approver_user_id=$1 AND context_key=ANY($2) AND status='pending'
           AND (expires_at IS NULL OR expires_at>now())
         ORDER BY created_at,id LIMIT 50",
    ).bind(approver).bind(contexts).fetch_all(db).await? {
        result.entry(row.try_get("context_key")?).or_default().push(row.try_get("id")?);
    }
    Ok(result)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct CreationOrder(i128);

pub struct PreparedLink {
    pub authorization_id: String,
    pub resource_id: String,
    pub agent_id: i32,
    pub connection_id: Option<i32>,
    pub approver_user_id: i32,
    pub created: CreationOrder,
}

pub struct PreparedPage {
    pub links: Vec<PreparedLink>,
    pub next_cursor: Option<String>,
}

#[derive(Default)]
pub struct PreparedReader {
    encryption: Option<ParameterEncryption>,
}

fn diagnostic(database: &Settings, stage: &str, error: &Error) -> String {
    // Neither SQL bind arguments nor payload contents belong in the migration journal.
    if let Some(pg) = error.as_database_error() {
        return format!("{stage}: SQLSTATE {}", pg.code().as_deref().unwrap_or("unknown"));
    }
    format!("{stage}: {}", database.diagnostic(error))
}

fn creation_order(row: &galaris_database::PgRow, database: &Settings) -> Result<CreationOrder, String> {
    let order: String = row.try_get("created_order")
        .map_err(|error| diagnostic(database, "decode authorization creation time", &error))?;
    // Preserve PostgreSQL's full microsecond precision, without floating-point
    // tie breaking or timezone-dependent timestamp strings.
    order.parse().map(CreationOrder).map_err(|_| "invalid authorization creation time".into())
}

fn resource_uuid(value: &str) -> Option<String> {
    // Historical prepared payloads used Python UUID text (including compact,
    // braced and urn:uuid forms). Normalize them to the database's canonical text.
    let clean = value.replace("urn:", "").replace("uuid:", "");
    let hex = clean.trim_matches(['{', '}']).replace('-', "");
    (hex.len() == 32 && hex.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| {
        let hex = hex.to_ascii_lowercase();
        format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
    })
}

impl PreparedReader {
    fn decode_resource(&mut self, token: &str, resource_key: &str) -> Result<Option<String>, String> {
        if self.encryption.is_none() {
            let master = std::env::var("ENCRYPTION_MASTER_KEY")
                .map_err(|_| "Missing encryption key for prepared authorization migration")?;
            self.encryption = Some(ParameterEncryption::new(&master)
                .map_err(|_| "Invalid encryption key for prepared authorization migration")?);
        }
        let encryption = self.encryption.as_ref().expect("encryption was initialized above");
        let decoded = encryption.decrypt_credential(token)
            .map_err(|_| "Could not decrypt a prepared authorization")?;
        let payload: Value = serde_json::from_str(&decoded)
            .map_err(|_| "Invalid JSON in a prepared authorization")?;
        Ok(payload.get("prepared").unwrap_or(&payload)
            .get(resource_key).and_then(Value::as_str).and_then(resource_uuid))
    }

    pub async fn page(
        &mut self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
        capabilities: &[&str], resource_key: &str, after: Option<&str>,
    ) -> Result<PreparedPage, String> {
        let sql = format!(
            "SELECT id::text, agent_id, connection_id, approver_user_id,
                    encrypted_arguments, encrypted_receipt, {CREATED_ORDER}
             FROM public.service_action_authorizations AS candidate
             WHERE capability_name = ANY($1)
               AND ($2::text IS NULL OR id > $2::text::uuid)
             ORDER BY candidate.id LIMIT {PAGE_SIZE}",
        );
        let rows = query(&sql).bind(capabilities).bind(after).fetch_all(&mut **tx).await
            .map_err(|error| diagnostic(database, "read prepared authorizations", &error))?;
        let more = rows.len() == PAGE_SIZE;
        let mut next_cursor = None;
        let mut links = Vec::new();
        let decode = |error| diagnostic(database, "decode prepared authorization metadata", &error);
        for row in rows {
            let authorization_id: String = row.try_get("id").map_err(decode)?;
            if more {
                next_cursor = Some(authorization_id.clone());
            }
            for field in ["encrypted_arguments", "encrypted_receipt"] {
                if let Some(token) = row.try_get::<Option<&str>, _>(field).map_err(decode)?
                    && let Some(resource_id) = self.decode_resource(token, resource_key)?
                {
                    links.push(PreparedLink {
                        authorization_id,
                        resource_id,
                        agent_id: row.try_get("agent_id").map_err(decode)?,
                        connection_id: row.try_get("connection_id").map_err(decode)?,
                        approver_user_id: row.try_get("approver_user_id").map_err(decode)?,
                        created: creation_order(&row, database)?,
                    });
                    break;
                }
            }
        }
        Ok(PreparedPage { links, next_cursor })
    }
}

pub async fn authorization_orders(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, ids: &[&str],
) -> Result<BTreeMap<String, CreationOrder>, String> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let sql = format!(
        "SELECT id::text, {CREATED_ORDER} FROM public.service_action_authorizations
         WHERE id IN (SELECT unnest($1::text[])::uuid)",
    );
    query(&sql).bind(ids).fetch_all(&mut **tx).await
        .map_err(|error| diagnostic(database, "read existing authorization order", &error))?
        .into_iter().map(|row| {
            let id = row.try_get("id")
                .map_err(|error| diagnostic(database, "decode existing authorization identity", &error))?;
            Ok((id, creation_order(&row, database)?))
        }).collect()
}
