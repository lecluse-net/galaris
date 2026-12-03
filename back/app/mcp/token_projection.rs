//! Managed-runtime credential checks on the caller's database snapshot.

use galaris_database::{Error, PgConnection, query_scalar};

/// A regular MCP credential cannot authorize the runtime's LLM discovery.
pub(crate) async fn is_managed_runtime(db: &mut PgConnection, bearer: &str) -> Result<bool, Error> {
    query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.agent_mcp_tokens
         WHERE token_hash=pg_catalog.encode(pg_catalog.sha256(pg_catalog.convert_to($1,'UTF8')), 'hex')
           AND enabled AND hidden)",
    ).bind(bearer).fetch_one(db).await
}
