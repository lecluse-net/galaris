//! Project Document access inside the Team owner's live membership transaction.

use std::sync::LazyLock;

use galaris_database::{Postgres, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::sql_diagnostic;

use crate::{effective_sharing, sharing_inheritance};

const TEAM_POLICIES: &str = "
    SELECT d.share_id AS id FROM share_grants g JOIN documents d ON d.share_id = g.share_id
    WHERE g.team_id = $1
    UNION
    SELECT d.share_id FROM documents d JOIN share_configs c ON c.id = d.share_id
    WHERE c.group_access > 0 AND (
        d.owner_agent_id IN (SELECT agent_id FROM agent_teams WHERE team_id = $1)
        OR d.owner_user_id IN (SELECT user_id FROM team_users WHERE team_id = $1)
    )";

static MEMBERSHIP: LazyLock<String> = LazyLock::new(|| {
    include_str!("effective_sharing.sql")
        .replace("{policies}", TEAM_POLICIES)
        .replace("{source_scope}", "c.user_id = $2")
        .replace("{target_scope}", "e.user_id = $2")
});

static ARCHIVAL: LazyLock<String> = LazyLock::new(|| {
    include_str!("effective_sharing.sql")
        .replace("{policies}", TEAM_POLICIES)
        .replace("{source_scope}", "true")
        .replace("{target_scope}", "true")
});

/// An individual change is scoped to the member plus their own old group
/// policies. Archival recomputes all beneficiaries of the affected policies.
/// The caller holds the same resource sharing lock through commit.
pub async fn project_team_access(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    team: i32,
    member: Option<i32>,
) -> Result<(), String> {
    query("SET LOCAL search_path TO pg_catalog, public")
        .execute(&mut **tx)
        .await
        .map_err(|error| {
            sql_diagnostic(database, "select the Document team-access schema", &error)
        })?;
    let Some(user) = member else {
        query(&ARCHIVAL)
            .bind(team)
            .execute(&mut **tx)
            .await
            .map_err(|error| {
                sql_diagnostic(
                    database,
                    "retract the archived team's Document access",
                    &error,
                )
            })?;
        return Ok(());
    };
    let legacy: Vec<String> = query_scalar(
        "SELECT node.share_id::text FROM (
            SELECT d.share_id FROM documents AS d
             WHERE d.owner_user_id = $1 AND d.deleted_at IS NULL
            UNION ALL
            SELECT t.share_id FROM document_tags AS t
             WHERE t.user_id = $1 AND t.deleted_at IS NULL
         ) AS node JOIN share_configs AS policy ON policy.id = node.share_id
         WHERE policy.deleted_at IS NULL AND policy.group_access > 0",
    )
    .bind(user)
    .fetch_all(&mut **tx)
    .await
    .map_err(|error| {
        sql_diagnostic(
            database,
            "inspect the member's legacy Document sharing",
            &error,
        )
    })?;
    if !legacy.is_empty() {
        // A legacy owner's new membership can change the policies of their
        // descendants. Even when no derived policy text changed, their own
        // effective recipients can still have changed.
        sharing_inheritance::reconcile_in_transaction(tx, database).await?;
        effective_sharing::project(tx, database, Some(&legacy)).await?;
    }
    query(&MEMBERSHIP)
        .bind(team)
        .bind(user)
        .execute(&mut **tx)
        .await
        .map_err(|error| {
            sql_diagnostic(database, "project the member's Document access", &error)
        })?;
    Ok(())
}
