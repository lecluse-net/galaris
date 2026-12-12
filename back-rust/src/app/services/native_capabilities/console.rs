//! Admission for the internal SSH Console account.
use super::*;

pub(crate) const STATUS: Tool = Tool {
    name: "console_status",
    description: "Check the configured SSH console, home, SFTP, and enhanced session support.",
    default: State::Enabled,
    conversation: false,
};

pub(crate) async fn status_account(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<(i32, i32), InferenceError> {
    lock_active_manager(tx, agent).await?;
    let policy = load_for_execution(tx, "internal")
        .await
        .map_err(|error| match error {
            ReadError::Database(_) => InferenceError::Storage,
            ReadError::InvalidStoredPolicy => InferenceError::Forbidden,
        })?;
    if ["execute", "console_execution"]
        .iter()
        .any(|name| policy.disabled_capabilities.contains(*name))
    {
        return Err(InferenceError::Forbidden);
    }
    let (service, connection) = lock_native_account(tx, agent, "console").await?;
    require_enabled(tx, service, connection, &STATUS).await?;
    Ok((service, connection))
}

/// Sealed Work receipts carry only a hash of the stored account. Changing
/// host, pin, credential, service schema or active release invalidates it.
pub(crate) async fn binding(
    tx: &mut Transaction<'_, Postgres>,
    agent: i32,
) -> Result<(i32, i32, [u8; 32]), InferenceError> {
    use sha2::{Digest, Sha256};
    let (service, connection) = status_account(tx, agent).await?;
    let snapshot:String=sqlx::query_scalar("SELECT jsonb_build_array(c.agent_id,s.id,c.id,s.connection_schema,s.global_params,
        (SELECT jsonb_object_agg(p.param_name,p.param_value) FROM public.connection_params p WHERE p.connection_id=c.id),
        (SELECT jsonb_build_array(k.id,k.connection_scope,k.encrypted_signing_key) FROM public.console_exec_credentials k
            WHERE k.connection_id=c.id AND k.phase='active'))::text
        FROM public.connections c JOIN public.services s ON s.id=c.service_id
        WHERE c.agent_id=$1 AND c.id=$2 AND s.id=$3 AND c.active AND s.code='console'")
        .bind(agent).bind(connection).bind(service).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(InferenceError::Forbidden)?;
    Ok((
        service,
        connection,
        Sha256::digest(snapshot.as_bytes()).into(),
    ))
}
