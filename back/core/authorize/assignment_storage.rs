//! Committed mutation boundary for browser role-assignment removal.

use std::io::{BufRead, Write};

use galaris_database::{
    Connection, Error, Postgres, Row, Settings, Transaction, query, query_scalar,
};
use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};

/// Shared with account deactivation/deletion in the hybrid server.
pub const ADMINISTRATOR_CHANGE_LOCK: i64 = 20_042_655_670_612;

pub async fn lock_administrator_change(
    transaction: &mut Transaction<'_, Postgres>,
) -> Result<(), Error> {
    query("SELECT pg_advisory_xact_lock($1)")
        .bind(ADMINISTRATOR_CHANGE_LOCK)
        .execute(&mut **transaction)
        .await?;
    Ok(())
}

/// Apply the same preservation rule as legacy users and assignment writers.
/// The caller holds the shared administrator-change advisory lock.
pub async fn preserves_administrator_after_user_deactivation(
    transaction: &mut Transaction<'_, Postgres>,
    user: i32,
) -> Result<bool, Error> {
    let rows = query(
        "SELECT assignment.id, assignment.user_id
           FROM public.assignments AS assignment
           JOIN public.roles AS role ON role.id=assignment.role_id
           JOIN public.users AS account ON account.id=assignment.user_id
          WHERE role.code='admin' AND assignment.deleted_at IS NULL AND account.is_active",
    )
    .fetch_all(&mut **transaction)
    .await?;
    let assignments = rows
        .iter()
        .map(|row| Ok((i64::from(row.try_get::<i32, _>("id")?), i64::from(row.try_get::<i32, _>("user_id")?))))
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(crate::AdministratorChange {
        assignments,
        user_id: Some(i64::from(user)),
        assignment_id: None,
    }
    .preserves_access())
}

/// Serialize assignment/default changes with account deactivation and take
/// live account locks in a stable order before credential/grant checks.
pub async fn lock_assignment_accounts(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    owner: i32,
) -> Result<bool, Error> {
    lock_administrator_change(tx).await?;
    let locked = query_scalar::<_, i32>(
        "SELECT id FROM public.users WHERE id=$1 OR id=$2 ORDER BY id FOR NO KEY UPDATE",
    )
    .bind(actor)
    .bind(owner)
    .fetch_all(&mut **tx)
    .await?;
    Ok(locked.contains(&actor) && locked.contains(&owner))
}

#[derive(Serialize)]
pub struct AssignmentCreated {
    id: i32,
    user_id: i32,
    role_id: i32,
    is_default: bool,
}

pub enum CreateOutcome {
    Created(AssignmentCreated),
    Duplicate,
    RoleMissing,
}

/// Create the initial assignments for a new user in the caller's transaction.
/// The new user and the actor's MANAGE_ASSIGNMENT authority are already
/// held. The selected roles are resolved and held before persisting grants.
pub async fn create_initial_roles(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    user: i32,
    roles: &[i64],
    default_role: Option<i64>,
) -> Result<bool, Error> {
    use std::collections::BTreeSet;

    let available = query_scalar(
        "SELECT id::bigint FROM public.roles WHERE id = ANY($1::bigint[])
         ORDER BY id FOR KEY SHARE",
    )
    .bind(roles)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .collect::<BTreeSet<i64>>();
    if !roles.iter().all(|role| available.contains(role))
        || default_role.is_some_and(|role| !available.contains(&role))
    {
        return Ok(false);
    }
    query(
        "INSERT INTO public.assignments (user_id, role_id, is_default, created_by, updated_by)
         SELECT $1, requested.role_id::integer, coalesce(requested.role_id = $3, false), $4, $4
         FROM (SELECT role_id, min(ordinal) AS ordinal
               FROM unnest($2::bigint[]) WITH ORDINALITY AS role(role_id, ordinal)
               GROUP BY role_id) requested
         ORDER BY requested.ordinal",
    )
    .bind(user)
    .bind(roles)
    .bind(default_role)
    .bind(actor)
    .execute(&mut **tx)
    .await?;
    Ok(true)
}

/// The transport has already locked both accounts, the actor's current
/// credential and their exact MANAGE_ASSIGNMENT grant in this transaction.
/// A retired assignment is not resurrected by a request for a new grant.
pub async fn create_assignment(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    user: i32,
    role: i32,
    is_default: bool,
) -> Result<CreateOutcome, Error> {
    if query_scalar::<_, i32>("SELECT id FROM public.roles WHERE id=$1 FOR KEY SHARE")
        .bind(role)
        .fetch_optional(&mut **tx)
        .await?
        .is_none()
    {
        return Ok(CreateOutcome::RoleMissing);
    }
    let inserted = query(
        "INSERT INTO public.assignments (user_id,role_id,is_default,created_by)
         VALUES ($1,$2,false,$3) ON CONFLICT ON CONSTRAINT uq_user_role DO NOTHING RETURNING id",
    )
    .bind(user)
    .bind(role)
    .bind(actor)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = inserted else {
        return Ok(CreateOutcome::Duplicate);
    };
    let id = row.try_get("id")?;
    if is_default {
        // Use the preference owner's exact update, including its audit trail.
        let target = crate::assignment_default::find_target(tx, id)
            .await?
            .ok_or_else(|| Error::Protocol("New assignment lost its preference target".into()))?;
        crate::assignment_default::apply(tx, &target, actor).await?;
    }
    Ok(CreateOutcome::Created(AssignmentCreated {
        id,
        user_id: user,
        role_id: role,
        is_default,
    }))
}

/// The transport has already authenticated this actor. Role and account
/// authority are validated again from live rows before the mutation.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssignmentActor {
    pub user_id: i32,
    pub auth_version: i32,
    pub role_id: Option<i32>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DeleteOutcome {
    Deleted { user_id: i32 },
    Forbidden,
    NotFound,
    LastAdministrator,
}

/// Use a READ COMMITTED transaction. The caller publishes effects only after
/// committing a successful removal and must abort the transaction on error.
pub async fn delete_assignment(
    transaction: &mut Transaction<'_, Postgres>,
    assignment_id: i32,
    actor: &AssignmentActor,
) -> Result<DeleteOutcome, Error> {
    lock_administrator_change(transaction).await?;
    // Take the account row before grants. Hold both through commit so a
    // concurrent credential or privilege revocation linearizes on one side
    // of this write, not between admission and the deletion.
    let active_actor = query_scalar::<_, i32>(
        "SELECT id FROM public.users WHERE id = $1 AND is_active AND auth_version = $2 FOR SHARE",
    )
    .bind(actor.user_id)
    .bind(actor.auth_version)
    .fetch_optional(&mut **transaction)
    .await?;
    if active_actor.is_none() {
        return Ok(DeleteOutcome::Forbidden);
    }

    let authority = query_scalar::<_, i32>(
        "SELECT assignment.id
         FROM public.assignments AS assignment
         JOIN public.role_privileges AS role_grant ON role_grant.role_id = assignment.role_id
         JOIN public.privileges AS privilege ON privilege.id = role_grant.privilege_id
         WHERE assignment.user_id = $1 AND assignment.deleted_at IS NULL
           AND ($2::INTEGER IS NULL OR assignment.role_id = $2)
           AND privilege.code = 'MANAGE_ASSIGNMENT'
         LIMIT 1 FOR SHARE OF assignment, role_grant, privilege",
    )
    .bind(actor.user_id)
    .bind(actor.role_id)
    .fetch_optional(&mut **transaction)
    .await?;
    if authority.is_none() {
        return Ok(DeleteOutcome::Forbidden);
    }

    let target_owner = query_scalar::<_, i32>(
        "SELECT user_id FROM public.assignments
         WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(assignment_id)
    .fetch_optional(&mut **transaction)
    .await?;
    let Some(user_id) = target_owner else {
        return Ok(DeleteOutcome::NotFound);
    };

    let last_admin = query_scalar::<_, bool>(
        "SELECT EXISTS (
            SELECT 1 FROM public.assignments AS assignment
            JOIN public.roles AS role ON role.id = assignment.role_id
            JOIN public.users AS account ON account.id = assignment.user_id
            WHERE role.code = 'admin' AND assignment.deleted_at IS NULL AND account.is_active
            HAVING count(*) = 1 AND bool_or(assignment.id = $1)
         )",
    )
    .bind(assignment_id)
    .fetch_one(&mut **transaction)
    .await?;
    if last_admin {
        return Ok(DeleteOutcome::LastAdministrator);
    }

    // Preserve the established physical delete (the same user and role can
    // be assigned again). Already-historized assignments are not targets.
    query("DELETE FROM public.assignments WHERE id = $1")
        .bind(assignment_id)
        .execute(&mut **transaction)
        .await?;
    Ok(DeleteOutcome::Deleted { user_id })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    database: Settings,
    actor: AssignmentActor,
    assignment_id: i32,
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid assignment removal request")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("start assignment removal runtime: {error}"))?;
    let outcome = runtime.block_on(remove(&request))?;
    let frame = serde_json::to_value(outcome).map_err(|_| "encode assignment removal result")?;
    send(output, frame).map_err(str::to_owned)
}

async fn remove(request: &Request) -> Result<DeleteOutcome, String> {
    let database = &request.database;
    let mut connection = database
        .connect_for_write("galaris-authorize-delete-assignment")
        .await?;
    let mut transaction = connection
        .begin()
        .await
        .map_err(|error| format!("begin assignment removal: {}", database.diagnostic(&error)))?;
    let outcome = async {
        query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
            .execute(&mut *transaction)
            .await?;
        delete_assignment(&mut transaction, request.assignment_id, &request.actor).await
    }
    .await;
    match outcome {
        Ok(outcome @ DeleteOutcome::Deleted { .. }) => {
            transaction.commit().await.map_err(|error| {
                format!("commit assignment removal: {}", database.diagnostic(&error))
            })?;
            Ok(outcome)
        }
        Ok(refusal) => {
            transaction.rollback().await.map_err(|error| {
                format!(
                    "roll back refused assignment removal: {}",
                    database.diagnostic(&error)
                )
            })?;
            Ok(refusal)
        }
        Err(error) => {
            let failure = format!("write assignment removal: {}", database.diagnostic(&error));
            match transaction.rollback().await {
                Ok(()) => Err(failure),
                Err(rollback) => Err(format!(
                    "{failure}\nroll back assignment removal: {}",
                    database.diagnostic(&rollback),
                )),
            }
        }
    }
}
