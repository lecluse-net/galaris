//! A checkout is identified by its exact Console, root and generation.
//! Never restore revoked grants by re-registering an existing checkout.
use super::*;
use crate::{
    app::console::{ConsoleFiles, RepositoryTarget, SelectedConsole},
    core::params::crypto::Encryption,
};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

pub(super) struct Registration {
    agent: i32,
    connection: i32,
    owner: i32,
    user: i32,
}

impl Registration {
    /// Keep a single consistent snapshot for the preview and discovery.
    /// No transaction or database lock is kept during SFTP.
    pub(super) async fn prepare(
        pool: &PgPool,
        agent: i32,
        user: i32,
        encryption: &Encryption,
        preview: bool,
    ) -> Result<(Self, BoundConsole, Option<ConsoleFiles>), ApiError> {
        let mut tx = pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await?;
        let selected = SelectedConsole::for_agent(&mut tx, agent, false)
            .await?
            .ok_or_else(|| {
                if preview {
                    rooms::missing()
                } else {
                    unavailable()
                }
            })?;
        let files = if preview {
            Some(
                selected
                    .files(Some(encryption))
                    .ok_or_else(rooms::missing)?
                    .0,
            )
        } else {
            None
        };
        let registration = Self {
            agent,
            user,
            connection: selected.id,
            owner: selected.owner,
        };
        registration.check_access(&mut tx).await?;
        let console = selected.bind(encryption).map_err(|_| offline())?;
        tx.commit().await?;
        Ok((registration, console, files))
    }

    async fn check_access(&self, tx: &mut Transaction<'_, Postgres>) -> Result<(), ApiError> {
        if self.owner != self.user
            && !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM public.code_workspaces w
             JOIN public.code_grants g ON g.workspace_id=w.id
             WHERE w.connection_id=$1 AND w.agent_id=$2 AND g.user_id=$3)",
            )
            .bind(self.connection)
            .bind(self.agent)
            .bind(self.user)
            .fetch_one(&mut **tx)
            .await?
        {
            return Err(unavailable());
        }
        Ok(())
    }

    pub(super) async fn register(
        self,
        tx: &mut Transaction<'_, Postgres>,
        target: &RepositoryTarget,
        encryption: &Encryption,
    ) -> Result<Workspace, ApiError> {
        let selected = SelectedConsole::for_agent(tx, self.agent, true)
            .await?
            .ok_or_else(unavailable)?;
        if selected.id != self.connection || selected.owner != self.owner {
            return Err(unavailable());
        }
        let checkout = &target.checkout;
        if !selected
            .bind(encryption)
            .map_err(|_| offline())?
            .matches(checkout)
        {
            return Err(unavailable());
        }
        let label = label(&checkout.home, &checkout.root).ok_or_else(invalid)?;
        // Keep the existing registration lock namespace, including the root.
        let digest = hex::encode(Sha256::digest(format!(
            "{}:{}",
            self.connection, checkout.root
        )));
        let lock = i64::from_str_radix(&digest[..15], 16).map_err(|_| ApiError::internal())?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(lock)
            .execute(&mut **tx)
            .await?;
        // After discovery require this exact grant, including the original
        // agent. The broader pre-discovery check alone cannot authorize it.
        let existing: Option<(Uuid, Option<String>, bool)> = sqlx::query_as(
            "SELECT w.id,
                (SELECT g.mode FROM public.code_grants g
                 WHERE g.workspace_id=w.id AND w.agent_id=$5 AND g.user_id=$4 FOR SHARE),
                EXISTS(SELECT FROM public.code_grants a
                 WHERE a.workspace_id=w.id AND a.agent_id=$5 FOR SHARE)
             FROM public.code_workspaces w
             WHERE w.connection_id=$1 AND w.root=$2 AND w.generation=$3 FOR SHARE OF w",
        )
        .bind(self.connection)
        .bind(&checkout.root)
        .bind(&checkout.generation)
        .bind(self.user)
        .bind(self.agent)
        .fetch_optional(&mut **tx)
        .await?;
        match existing {
            Some((id, Some(mode), true)) => return Ok(Workspace::new(id, label, mode)),
            Some(_) => return Err(unavailable()),
            None if self.user != self.owner => return Err(unavailable()),
            None => (),
        }
        let id = Uuid::new_v4();
        let name = LocalPath::new(&checkout.root)
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or_else(invalid)?
            .chars()
            .take(200)
            .collect::<String>();
        sqlx::query(
            "WITH created AS (
                INSERT INTO public.code_workspaces
                    (id,connection_id,agent_id,owner_user_id,label,root,home,git_paths,
                     generation,connection_fingerprint,branch,head)
                VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)
                RETURNING id,owner_user_id,agent_id
             )
             INSERT INTO public.code_grants(id,workspace_id,user_id,agent_id,mode)
             SELECT gen_random_uuid(),id,owner_user_id,NULL::integer,'edit' FROM created
             UNION ALL
             SELECT gen_random_uuid(),id,NULL::integer,agent_id,'edit' FROM created",
        )
        .bind(id)
        .bind(self.connection)
        .bind(self.agent)
        .bind(self.owner)
        .bind(name)
        .bind(&checkout.root)
        .bind(&checkout.home)
        .bind(sqlx::types::Json(&checkout.git_paths))
        .bind(&checkout.generation)
        .bind(&checkout.connection_fingerprint)
        .bind(
            target
                .branch
                .as_ref()
                .map(|branch| branch.chars().take(300).collect::<String>()),
        )
        .bind(&target.head)
        .execute(&mut **tx)
        .await?;
        Ok(Workspace::new(id, label, "edit".into()))
    }
}

type WorkspaceRow = (Uuid, String, String, String);

fn project((id, home, root, mode): WorkspaceRow) -> Option<Workspace> {
    label(&home, &root).map(|name| Workspace::new(id, name, mode))
}

pub(super) async fn by_id(
    pool: &PgPool,
    user: i32,
    id: Uuid,
) -> Result<Option<Workspace>, sqlx::Error> {
    let found: Option<WorkspaceRow> = sqlx::query_as(
        "SELECT w.id,w.home,w.root,g.mode FROM public.code_workspaces w
         JOIN public.code_grants g ON g.workspace_id=w.id AND g.user_id=$2 WHERE w.id=$1",
    )
    .bind(id)
    .bind(user)
    .fetch_optional(pool)
    .await?;
    Ok(found.and_then(project))
}

pub(super) async fn recent(
    pool: &PgPool,
    user: i32,
    room: Uuid,
) -> Result<Vec<Workspace>, sqlx::Error> {
    // Bound room history before applying access. Revocation must not bring
    // older links back into the list.
    let found: Vec<WorkspaceRow> = sqlx::query_as(
        "WITH recent AS (
             SELECT workspace_id,requested_at FROM public.code_conversation_links
             WHERE room_id=$1 ORDER BY requested_at DESC,workspace_id LIMIT 50
         )
         SELECT w.id,w.home,w.root,g.mode FROM recent l
         JOIN public.code_workspaces w ON w.id=l.workspace_id
         JOIN public.code_grants g ON g.workspace_id=w.id AND g.user_id=$2
         ORDER BY l.requested_at DESC,w.id",
    )
    .bind(room)
    .bind(user)
    .fetch_all(pool)
    .await?;
    Ok(found.into_iter().filter_map(project).collect())
}
