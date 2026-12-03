//! Minimal Agent choices for the resource pickers, not operational grants.

use galaris_database::{Error, PgConnection, Row, query};
use serde::Serialize;
use serde_json::Value;

use crate::{authorization::managed_scope_for_read, dialogue::human_scope_for_read};

#[derive(Clone, Copy)]
pub enum Scope {
    Catalogue,
    Management,
    Dialogue,
    Teams,
}

#[derive(Serialize)]
pub struct SelectionOption {
    id: i32,
    agent_id: i32,
    label: String,
    has_avatar: bool,
    updated_at: Option<String>,
    driver: Option<String>,
    teams: Value,
}

/// The caller supplies live role codes from the reading transaction. A team
/// composition request without its route privilege returns `None`, distinct
/// from an authenticated picker whose current scope is empty.
pub async fn options(
    connection: &mut PgConnection,
    user: i32,
    live_codes: &[String],
    scope: Scope,
) -> Result<Option<Vec<SelectionOption>>, Error> {
    let allowed = match scope {
        Scope::Catalogue | Scope::Dialogue => {
            Some(human_scope_for_read(connection, user, live_codes).await?)
        }
        Scope::Management => managed_scope_for_read(connection, user, live_codes).await?,
        Scope::Teams if live_codes.iter().any(|code| code == "TEAM_ACCESS") => None,
        Scope::Teams => return Ok(None),
    };
    if allowed.as_ref().is_some_and(Vec::is_empty) {
        return Ok(Some(Vec::new()));
    }
    let rows = query(
        "SELECT a.id, a.first_name, a.last_name, a.avatar IS NOT NULL AS has_avatar,
           CASE WHEN $2 THEN to_char(a.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') END AS updated_at,
           CASE WHEN $3 THEN a.agent_driver END AS driver,
           COALESCE((SELECT jsonb_agg(jsonb_build_object('id', t.id, 'name', t.name, 'order', t.\"order\")
                                    ORDER BY t.\"order\", t.id)
                     FROM public.agent_teams am
                     JOIN public.agent_groups t ON t.id = am.team_id AND t.deleted_at IS NULL
                     WHERE am.agent_id = a.id), '[]'::jsonb) AS teams
         FROM public.agents a
         WHERE a.deleted_at IS NULL AND ($1::int[] IS NULL OR a.id = ANY($1))
         ORDER BY lower(a.first_name) COLLATE \"und-x-icu\", lower(a.last_name) COLLATE \"und-x-icu\", a.id",
    )
    .bind(allowed)
    .bind(matches!(scope, Scope::Catalogue | Scope::Management))
    .bind(matches!(scope, Scope::Management))
    .fetch_all(connection)
    .await?;
    rows.iter()
        .map(|row| {
            let id = row.try_get("id")?;
            let first: &str = row.try_get("first_name")?;
            let last: &str = row.try_get("last_name")?;
            let updated_at: Option<String> = row.try_get("updated_at")?;
            Ok(SelectionOption {
                id,
                agent_id: id,
                label: format!("{first} {last}")
                    .trim_matches(|ch: char| ch.is_whitespace() || matches!(ch, '\x1c'..='\x1f'))
                    .to_owned(),
                has_avatar: row.try_get("has_avatar")?,
                updated_at: updated_at.map(|timestamp| match timestamp.strip_suffix(".000000Z") {
                    Some(seconds) => format!("{seconds}Z"),
                    None => timestamp,
                }),
                driver: row.try_get("driver")?,
                teams: row.try_get("teams")?,
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}
