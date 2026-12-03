//! Metadata choices for the Connection policy editor. No settings are read.

use galaris_database::{Error, PgConnection, Row, query};
use galaris_services::management_read::can_edit_service;

pub const READ_PRIVILEGES: &[&str] = &["PERMISSION_ACCESS", "PERMISSION_DECIDE", "PERMISSION_REVOKE"];
pub const DEFAULT_LIMIT: i64 = 50;
pub const MAX_LIMIT: i64 = 500;

pub struct OptionRow {
    pub id: i32,
    pub agent_id: i32,
    pub service_id: i32,
    pub service_code: String,
    pub service_label: String,
    pub service_can_disable: bool,
    pub service_can_edit: bool,
    /// Portable Service icon, encoded as JSON independently of account data.
    pub service_icon_json: Option<String>,
}

/// Scope on active managed agents before ordering or dropping any page rows.
/// Dialogue/team access doesn't grant management over a connection.
pub async fn read(
    db: &mut PgConnection,
    user: i32,
    codes: &[String],
    skip: i64,
    limit: i64,
) -> Result<Vec<OptionRow>, Error> {
    let global = codes.iter().any(|code| code == "AGENT_MANAGE_ALL");
    let rows = query(
        "SELECT c.id, c.agent_id, c.service_id, s.code, s.label, s.can_disable, s.icon::text AS icon
         FROM public.connections c
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         JOIN public.services s ON s.id=c.service_id
         WHERE c.active AND (a.user_id=$1 OR $2)
         ORDER BY c.id OFFSET $3 LIMIT $4",
    )
    .bind(user).bind(global).bind(skip).bind(limit).fetch_all(db).await?;
    rows.into_iter()
        .map(|row| {
            let code: String = row.try_get("code")?;
            let can_disable: bool = row.try_get("can_disable")?;
            Ok(OptionRow {
                id: row.try_get("id")?,
                agent_id: row.try_get("agent_id")?,
                service_id: row.try_get("service_id")?,
                service_can_edit: can_edit_service(&code, can_disable),
                service_code: code,
                service_label: row.try_get("label")?,
                service_can_disable: can_disable,
                service_icon_json: row.try_get("icon")?,
            })
        })
        .collect()
}
