//! Attach the deployment's initial administrator role inside the signup transaction.

use galaris_database::{Error, PgConnection, query};

/// The caller must own the first-account advisory lock and have inserted the
/// initial account in its open transaction. A missing admin role is not a grant.
pub async fn assign_initial_administrator(connection: &mut PgConnection, user_id: i32) -> Result<bool, Error> {
    let rows = query(
        "INSERT INTO public.assignments (user_id, role_id, is_default)
         SELECT $1, id, true FROM public.roles WHERE code = 'admin'",
    ).bind(user_id).execute(connection).await?.rows_affected();
    Ok(rows == 1)
}
