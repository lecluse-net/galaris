//! Initial local connection policy for a newly created installation assistant.

use sqlx::PgConnection;

/// Grants are scoped to one owned, newly inserted connection. Call within the
/// same transaction as the agent so an incomplete policy cannot become live.
pub(crate) async fn grant_initial_connection(
    connection: &mut PgConnection,
    agent: i32,
    service: i32,
    management: bool,
    voice: bool,
    functions: &[&str],
) -> Result<(), sqlx::Error> {
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO public.connections (service_id, agent_id, active)
         VALUES ($1, $2, true) RETURNING id",
    )
    .bind(service)
    .bind(agent)
    .fetch_one(&mut *connection)
    .await?;
    let parameters = [
        management.then_some(("services.management_scope", "all")),
        voice.then_some(("voice.auto_answer", "true")),
    ];
    for (name, value) in parameters.into_iter().flatten() {
        sqlx::query(
            "INSERT INTO public.connection_params (connection_id, param_name, param_value)
             VALUES ($1, $2, $3)",
        )
        .bind(id)
        .bind(name)
        .bind(value)
        .execute(&mut *connection)
        .await?;
    }
    if !functions.is_empty() {
        sqlx::query(
            "INSERT INTO public.connection_function_state (connection_id, function_name, enabled, state)
             SELECT $1, name, true, 'enabled' FROM unnest($2::text[]) AS names(name)",
        )
        .bind(id)
        .bind(functions)
        .execute(connection)
        .await?;
    }
    Ok(())
}
