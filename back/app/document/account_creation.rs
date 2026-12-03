//! Publish document sharing for a newly-created human in the signup transaction.

use std::sync::LazyLock;

use galaris_database::{Error, PgConnection, query};

static ACTIVATED_USER_DOCUMENTS: LazyLock<String> = LazyLock::new(|| {
    let policies = include_str!("effective_sharing_user_policies.sql").replace(":member_id", "$1");
    include_str!("effective_sharing.sql")
        .replace("{policies}", &policies)
        .replace("{source_scope}", "c.user_id = $1")
        .replace("{target_scope}", "e.user_id = $1")
});

/// Maintain precisely the Document projection while the same transaction
/// changes the member's eligibility and holds the shared resource lock.
pub async fn project_user_activation(
    connection: &mut PgConnection,
    user_id: i32,
    active: bool,
) -> Result<(), Error> {
    if active {
        return project_activated_user(connection, user_id).await;
    }
    query(
        "DELETE FROM public.share_effective_access e USING public.share_configs c
         WHERE e.user_id=$1 AND e.share_id=c.id AND c.resource_kind='document'",
    )
    .bind(user_id)
    .execute(connection)
    .await?;
    Ok(())
}

/// Activate the full documented scope of an existing pending user. Its direct,
/// team, owner and global grants may already have been assigned. The caller
/// holds the sharing lock and owns the same uncommitted activation transaction.
pub async fn project_activated_user(connection: &mut PgConnection, user_id: i32) -> Result<(), Error> {
    query("SET LOCAL search_path TO pg_catalog, public")
        .execute(&mut *connection)
        .await?;
    query(&ACTIVATED_USER_DOCUMENTS)
        .bind(user_id)
        .execute(connection)
        .await?;
    Ok(())
}

/// A fresh user has no prior ownership, direct grants, or team membership. Only
/// active global document grants need to be projected. The caller owns the
/// account's uncommitted insert and holds the resource-sharing advisory lock.
pub async fn project_new_active_user(connection: &mut PgConnection, user_id: i32) -> Result<(), Error> {
    query(
        "INSERT INTO public.share_effective_access (share_id, user_id, can_write)
         SELECT document.share_id, account.id, policy.global_access = 2
           FROM public.documents AS document
           JOIN public.share_configs AS policy ON policy.id = document.share_id
           JOIN public.users AS account ON account.id = $1 AND account.is_active
         WHERE document.deleted_at IS NULL AND policy.deleted_at IS NULL
           AND policy.resource_kind = 'document' AND policy.global_access > 0",
    ).bind(user_id).execute(connection).await?;
    Ok(())
}

/// Project the owning agent's global document grants within its creation transaction.
pub async fn project_new_agent(connection: &mut PgConnection, agent_id: i32) -> Result<(), Error> {
    query(
        "INSERT INTO public.share_effective_access AS effective (share_id, agent_id, can_write)
         SELECT document.share_id, $1, policy.global_access = 2
           FROM public.documents AS document JOIN public.share_configs AS policy ON policy.id = document.share_id
         WHERE document.deleted_at IS NULL AND policy.deleted_at IS NULL AND policy.global_access > 0
         ON CONFLICT (agent_id, share_id) DO UPDATE SET can_write = true
           WHERE excluded.can_write AND NOT effective.can_write",
    ).bind(agent_id).execute(connection).await?;
    Ok(())
}
