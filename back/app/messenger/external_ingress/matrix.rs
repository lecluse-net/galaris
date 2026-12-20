//! An opaque Matrix sync token belongs to one homeserver and verified identity.
//! The caller locks the exact account before inspecting or writing this state.
use super::{IngressError, Scope, Tx};

/// Sending requires a positively matched sync identity. A first sync may
/// independently establish one with the compare-and-set below.
pub(crate) async fn bound(db: &mut Tx<'_>, scope: Scope, binding: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.messenger_listener_state
         WHERE connection_id=$1 AND protocol_cursors->>'matrix_account'=$2 FOR SHARE)",
    )
    .bind(scope.connection_id)
    .bind(binding)
    .fetch_one(&mut **db)
    .await
}

pub(crate) async fn cursor(
    db: &mut Tx<'_>,
    scope: Scope,
    binding: &str,
) -> Result<Option<String>, IngressError> {
    if scope.protocol != "matrix" {
        return Err(IngressError::Revoked);
    }
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT coalesce(protocol_cursors->>'matrix',CASE WHEN platform='matrix' THEN cursor END),
          protocol_cursors->>'matrix_account'
         FROM public.messenger_listener_state WHERE connection_id=$1 FOR UPDATE",
    )
    .bind(scope.connection_id)
    .fetch_optional(&mut **db)
    .await?;
    let (cursor, account) = row.unwrap_or_default();
    if account.is_some_and(|id| id != binding) {
        return Err(IngressError::Revoked);
    }
    Ok(cursor)
}

pub(crate) async fn acknowledge(
    db: &mut Tx<'_>,
    scope: Scope,
    binding: &str,
    prior: Option<&str>,
    next: &str,
    received: bool,
) -> Result<(), IngressError> {
    if scope.protocol != "matrix" || next.is_empty() || next.contains('\0') {
        return Err(IngressError::Invalid);
    }
    let result=sqlx::query(
        "INSERT INTO public.messenger_listener_state AS state
            (connection_id,platform,cursor,protocol_cursors,available,last_event_at)
         VALUES($1,'matrix',$2,jsonb_build_object('matrix',$2::text,'matrix_account',$3::text),true,
               CASE WHEN $4 THEN clock_timestamp() END)
         ON CONFLICT(connection_id) DO UPDATE SET
            platform='matrix',cursor=excluded.cursor,
            protocol_cursors=state.protocol_cursors || excluded.protocol_cursors,
            available=true,last_event_at=coalesce(excluded.last_event_at,state.last_event_at),
            last_error=NULL,updated_at=clock_timestamp()
         WHERE coalesce(state.protocol_cursors->>'matrix', CASE WHEN state.platform='matrix' THEN state.cursor END)
               IS NOT DISTINCT FROM $5
           AND coalesce(state.protocol_cursors->>'matrix_account',$3)=$3"
    ).bind(scope.connection_id).bind(next).bind(binding).bind(received).bind(prior).execute(&mut **db).await?;
    if result.rows_affected() != 1 {
        return Err(IngressError::CursorMoved(None));
    }
    Ok(())
}

pub(crate) async fn failed(db: &mut Tx<'_>, scope: Scope) -> Result<(), IngressError> {
    if scope.protocol != "matrix" {
        return Err(IngressError::Revoked);
    }
    sqlx::query(
        "INSERT INTO public.messenger_listener_state AS state
           (connection_id,platform,available,last_error,reconnect_count)
         VALUES($1,'matrix',false,'Matrix sync failed',1)
         ON CONFLICT(connection_id) DO UPDATE SET available=false,last_error=excluded.last_error,
           reconnect_count=state.reconnect_count+1,updated_at=clock_timestamp()",
    )
    .bind(scope.connection_id)
    .execute(&mut **db)
    .await?;
    Ok(())
}
