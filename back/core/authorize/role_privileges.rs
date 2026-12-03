//! SQLx projection of effective privileges from live role assignments.

use std::io::{BufRead, Write};

use galaris_database::{Error, PgConnection, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::json;

/// Read the live user, assignment and grants in the same PostgreSQL statement.
/// The role from a signed access token is a scope, not proof of an assignment.
pub async fn active_role_codes(
    connection: &mut PgConnection,
    user_id: i32,
    role_id: i32,
) -> Result<Vec<String>, Error> {
    effective_codes(connection, user_id, Some(role_id)).await
}

/// Read assigned codes across all live roles only when no active role is set.
/// Virtual `user` and `guest` privileges still belong to the authorization policy.
pub async fn effective_codes(
    connection: &mut PgConnection,
    user_id: i32,
    active_role_id: Option<i32>,
) -> Result<Vec<String>, Error> {
    query_scalar(
        "SELECT DISTINCT privilege.code
         FROM public.assignments AS assignment
         JOIN public.users AS account ON account.id = assignment.user_id
         JOIN public.role_privileges AS role_grant ON role_grant.role_id = assignment.role_id
         JOIN public.privileges AS privilege ON privilege.id = role_grant.privilege_id
         WHERE assignment.user_id = $1 AND ($2::INTEGER IS NULL OR assignment.role_id = $2)
           AND assignment.deleted_at IS NULL AND account.is_active
         ORDER BY privilege.code",
    )
    .bind(user_id)
    .bind(active_role_id)
    .fetch_all(connection)
    .await
}

/// Hold an active account and one exact authorizing grant through the caller's
/// mutation. Use READ COMMITTED and the account-before-grants lock order.
pub async fn lock_effective_privilege(
    transaction: &mut Transaction<'_, Postgres>,
    user_id: i32,
    active_role_id: Option<i32>,
    required: &str,
) -> Result<bool, Error> {
    let active = query_scalar::<_, i32>(
        "SELECT id FROM public.users WHERE id = $1 AND is_active FOR SHARE",
    )
    .bind(user_id)
    .fetch_optional(&mut **transaction)
    .await?;
    if active.is_none() {
        return Ok(false);
    }
    let grant = query_scalar::<_, i32>(
        "SELECT assignment.id
         FROM public.assignments AS assignment
         JOIN public.role_privileges AS role_grant ON role_grant.role_id = assignment.role_id
         JOIN public.privileges AS privilege ON privilege.id = role_grant.privilege_id
         WHERE assignment.user_id = $1 AND assignment.deleted_at IS NULL
           AND ($2::INTEGER IS NULL OR assignment.role_id = $2)
           AND privilege.code = $3
         ORDER BY assignment.id
         LIMIT 1 FOR SHARE OF assignment, role_grant, privilege",
    )
    .bind(user_id)
    .bind(active_role_id)
    .bind(required)
    .fetch_optional(&mut **transaction)
    .await?;
    Ok(grant.is_some())
}

/// Role hints included in a browser access token, not a grant decision.
#[derive(Debug, PartialEq, Eq)]
pub struct SignedRoleProjection {
    pub role_id: i32,
    pub role_code: String,
    pub role_name: Option<String>,
    pub assignment_id: i32,
}

/// Preserve an explicitly selected role only when it is still assigned.
/// Without a requested role, prefer the default over other live assignments.
pub async fn selected_role_for_user(
    connection: &mut PgConnection,
    user_id: i32,
    requested_role_id: Option<i32>,
) -> Result<Option<SignedRoleProjection>, Error> {
    select_role(connection, user_id, requested_role_id, false).await
}

/// Hold an explicitly requested live assignment and role through issuance.
/// The caller has already locked the authenticated account and its credential.
pub async fn lock_selected_role(
    transaction: &mut Transaction<'_, Postgres>,
    user_id: i32,
    role_id: i32,
) -> Result<Option<SignedRoleProjection>, Error> {
    select_role(transaction, user_id, Some(role_id), true).await
}

/// A renewal retains a selected role exactly. Only a token which never
/// specified a role can take the live default or first assignment.
pub async fn lock_role_for_renewal(
    transaction: &mut Transaction<'_, Postgres>,
    user_id: i32,
    role_id: Option<i32>,
) -> Result<Option<SignedRoleProjection>, Error> {
    select_role(transaction, user_id, role_id, true).await
}

async fn select_role(
    connection: &mut PgConnection,
    user_id: i32,
    requested_role_id: Option<i32>,
    lock: bool,
) -> Result<Option<SignedRoleProjection>, Error> {
    let statement = format!(
        "SELECT role.id AS role_id, role.code AS role_code,
                role.display_name AS role_name, assignment.id AS assignment_id
         FROM public.assignments AS assignment
         JOIN public.users AS account ON account.id = assignment.user_id
         JOIN public.roles AS role ON role.id = assignment.role_id
         WHERE assignment.user_id = $1 AND ($2::INTEGER IS NULL OR role.id = $2)
           AND assignment.deleted_at IS NULL AND account.is_active
         ORDER BY assignment.is_default DESC, assignment.id
         LIMIT 1{}",
        if lock { " FOR SHARE OF assignment, role" } else { "" },
    );
    let row = query(&statement)
    .bind(user_id)
    .bind(requested_role_id)
    .fetch_optional(connection)
    .await?;
    row.map(|row| {
        Ok(SignedRoleProjection {
            role_id: row.try_get("role_id")?,
            role_code: row.try_get("role_code")?,
            role_name: row.try_get("role_name")?,
            assignment_id: row.try_get("assignment_id")?,
        })
    })
    .transpose()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    database: Settings,
    user_id: i32,
    role_id: i32,
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: Request =
        serde_json::from_value(receive(input)?).map_err(|_| "invalid role privileges request")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("could not start role privileges runtime: {error}"))?;
    let privileges = runtime.block_on(async {
        let mut connection = request
            .database
            .connect_read_only("galaris-authorize-role-privileges")
            .await?;
        active_role_codes(&mut connection, request.user_id, request.role_id)
            .await
            .map_err(|error| request.database.diagnostic(&error))
    })?;
    send(output, json!(privileges)).map_err(str::to_owned)
}
