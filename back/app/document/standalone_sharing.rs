//! Document ownership, own sharing intent, and committed effective sharing.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
};

use galaris_database::{
    Error, PgConnection, Postgres, Row, Settings, Transaction, query, query_scalar,
};
use galaris_share::runtime::{Collaborator, Grant, Kind, Level, Policy, Principal, State, Update};
use serde_json::Value;

use crate::{effective_sharing, live_events, sharing_inheritance, standalone_read_acl};

pub struct Caller<'a> {
    pub user: i32,
    pub agents: Option<&'a [i32]>,
    pub document_admin: bool,
}

pub enum Rejection {
    Missing,
    Forbidden,
    Conflict,
    PrincipalMissing,
    Invalid(&'static str),
}

pub(super) struct Target {
    pub(super) share: String,
    pub(super) owner: Option<Principal>,
    pub(super) lock_version: i32,
    pub(super) read_only: bool,
}

pub struct View {
    target: Target,
    policy: Policy,
    manage: bool,
}

impl View {
    pub fn state(&self, directory: &[Collaborator]) -> State {
        self.policy.state(
            self.target.owner,
            self.target.lock_version,
            self.manage,
            directory,
        )
    }
}

pub struct Changed {
    pub state: Option<State>,
    pub lock_version: i32,
}

pub type Directory =
    for<'a> fn(
        &'a mut PgConnection,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<Collaborator>, Error>> + Send + 'a>>;

pub async fn read(
    db: &mut PgConnection,
    id: &str,
    caller: &Caller<'_>,
) -> Result<Option<View>, Error> {
    let Some(target) = target(db, id, false).await? else {
        return Ok(None);
    };
    let Some(resource) = standalone_read_acl::resource(db, id, caller.user, caller.agents).await?
    else {
        return Ok(None);
    };
    if !resource.rights.iter().any(|right| right.read) {
        return Ok(None);
    }
    let manage = !target.read_only
        && (caller.document_admin || resource.rights.iter().any(|right| right.owner));
    Ok(Policy::read(db, &target.share, "document")
        .await?
        .map(|policy| View {
            target,
            policy,
            manage,
        }))
}

/// Same exclusive lock used by both classification and sharing writers. It
/// must precede the account, role, and resource row locks of this command.
pub async fn lock_mutation(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
) -> Result<(), Error> {
    effective_sharing::lock_sharing(tx, database)
        .await
        .map_err(Error::Protocol)
}

pub async fn replace(
    tx: &mut Transaction<'_, Postgres>,
    database: &Settings,
    id: &str,
    caller: &Caller<'_>,
    request: Update,
    directory: Directory,
) -> Result<Result<Changed, Rejection>, Error> {
    let Some(target) = target(tx, id, true).await? else {
        return Ok(Err(Rejection::Missing));
    };
    let Some(access) = standalone_read_acl::resource(tx, id, caller.user, caller.agents).await?
    else {
        return Ok(Err(Rejection::Forbidden));
    };
    if target.read_only || !(caller.document_admin || access.rights.iter().any(|right| right.owner))
    {
        return Ok(Err(Rejection::Forbidden));
    }
    if !access.rights.iter().any(|right| right.write) {
        return Ok(Err(Rejection::Missing));
    }
    if request.expected_lock_version < 1 {
        return Ok(Err(Rejection::Invalid(
            "A positive sharing lock version is required",
        )));
    }
    if target.lock_version != request.expected_lock_version {
        return Ok(Err(Rejection::Conflict));
    }
    let Some(policy) = Policy::read(tx, &target.share, "document").await? else {
        return Ok(Err(Rejection::Missing));
    };
    let catalogue = directory(tx).await?;
    let current = policy.state(target.owner, target.lock_version, true, &catalogue);
    let own = own_intent(tx, &target.share, &policy).await?;
    let replacement = match replacement(&current, own, request) {
        Ok(desired) => desired,
        Err(fault) => return Ok(Err(fault)),
    };

    // Restore only the resulting own policy, then recompute effective grants
    // and versioned descendants with the canonical inheritance owner below.
    policy
        .replace(tx, "document", replacement.global, &replacement.grants)
        .await?;
    let grant_json = serde_json::to_value(&replacement.grants)
        .map_err(|error| Error::Protocol(error.to_string()))?;
    query(
        "INSERT INTO public.document_sharing_intents(share_id,global_access,group_access,grants)
         VALUES($1::text::uuid,$2,0,$3) ON CONFLICT(share_id) DO UPDATE
         SET global_access=excluded.global_access,group_access=0,grants=excluded.grants",
    )
    .bind(&target.share)
    .bind(replacement.global)
    .bind(grant_json)
    .execute(&mut **tx)
    .await?;
    let visibility = if replacement.global != 0 || !replacement.grants.is_empty() {
        "shared"
    } else {
        "private"
    };
    query(
        "UPDATE public.documents SET visibility=$2,lock_version=lock_version+1,updated_by=$3,
         updated_at=clock_timestamp() WHERE id=$1::text::uuid",
    )
    .bind(id)
    .bind(visibility)
    .bind(caller.user)
    .execute(&mut **tx)
    .await?;
    sharing_inheritance::reconcile_in_transaction(tx, database)
        .await
        .map_err(Error::Protocol)?;
    // Reconciliation projects descendants whose ACL changed. This resource's
    // direct policy may already equal the result and still needs re-projection.
    effective_sharing::project(tx, database, Some(&[target.share]))
        .await
        .map_err(Error::Protocol)?;
    live_events::queue_update(tx, id).await?;
    // Never name a revoked resource (or its descendants) to former readers.
    query("SELECT pg_notify('galaris_document_update','')")
        .execute(&mut **tx)
        .await?;
    let lock_version =
        query_scalar("SELECT lock_version FROM public.documents WHERE id=$1::text::uuid")
            .bind(id)
            .fetch_one(&mut **tx)
            .await?;
    let state = read(tx, id, caller)
        .await?
        .map(|view| view.state(&catalogue));
    Ok(Ok(Changed {
        state,
        lock_version,
    }))
}

pub(super) async fn target(db: &mut PgConnection, id: &str, lock: bool) -> Result<Option<Target>, Error> {
    let statement = if lock {
        format!("{TARGET} FOR NO KEY UPDATE OF d")
    } else {
        TARGET.to_owned()
    };
    let row = query(&statement).bind(id).fetch_optional(db).await?;
    row.map(|row| {
        let agent: Option<i32> = row.try_get("owner_agent_id")?;
        let user: Option<i32> = row.try_get("owner_user_id")?;
        Ok(Target {
            share: row.try_get("share_id")?,
            owner: agent
                .map(|id| (Kind::Agent, id))
                .or_else(|| user.map(|id| (Kind::User, id))),
            lock_version: row.try_get("lock_version")?,
            read_only: row.try_get("read_only")?,
        })
    })
    .transpose()
}

const TARGET: &str = "SELECT d.share_id::text,d.owner_agent_id,d.owner_user_id,d.lock_version,d.read_only
    FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id AND s.resource_kind='document' AND s.deleted_at IS NULL
    WHERE d.id=$1::text::uuid AND d.deleted_at IS NULL AND d.document_format NOT IN ('data','dataset','process')
      AND NOT EXISTS (SELECT FROM public.dataset_aliases a WHERE a.legacy_document_id=d.id)";

struct Intent {
    global: i32,
    group: i32,
    grants: Vec<Grant>,
}

async fn own_intent(db: &mut PgConnection, share: &str, policy: &Policy) -> Result<Intent, Error> {
    let row = query(
        "SELECT global_access,group_access,grants FROM public.document_sharing_intents WHERE share_id=$1::text::uuid",
    ).bind(share).fetch_optional(db).await?;
    match row {
        Some(row) => {
            let raw: Value = row.try_get("grants")?;
            let grants = serde_json::from_value(raw)
                .map_err(|_| Error::Protocol("Invalid Document sharing intent".into()))?;
            Ok(Intent {
                global: row.try_get("global_access")?,
                group: row.try_get("group_access")?,
                grants,
            })
        }
        // Historical documents can predate the materialized own intent; the
        // same first observation of effective values initializes it in Python.
        None => Ok(Intent {
            global: policy.global,
            group: policy.group,
            grants: policy.grants.clone(),
        }),
    }
}

fn replacement(current: &State, own: Intent, request: Update) -> Result<Intent, Rejection> {
    let direct: BTreeMap<_, _> = own
        .grants
        .into_iter()
        .map(|g| (g.principal(), g.can_write))
        .collect();
    let effective: BTreeMap<_, _> = current
        .grants
        .iter()
        .map(|g| (g.principal(), g.can_write))
        .collect();
    let available: BTreeSet<_> = current
        .options
        .iter()
        .chain(&current.grants)
        .map(Collaborator::principal)
        .collect();
    let mut seen = BTreeSet::new();
    let mut grants = Vec::new();
    for mut grant in request.grants {
        let key = grant.principal();
        if grant.id <= 0 {
            return Err(Rejection::Invalid(
                "An active collaborator identifier is required",
            ));
        }
        if !seen.insert(key) {
            return Err(Rejection::Invalid("Duplicate collaborators"));
        }
        if !available.contains(&key) {
            return Err(Rejection::PrincipalMissing);
        }
        if effective.get(&key) == Some(&grant.can_write) {
            if let Some(write) = direct.get(&key) {
                grant.can_write = *write;
            } else if !(own.group > 0
                && current
                    .owner_groups
                    .iter()
                    .any(|group| group.principal() == key))
            {
                // Re-submitting an inherited recipient is not a new own grant.
                continue;
            }
        }
        grants.push(grant);
    }
    grants.sort_by_key(|grant| grant.principal());
    let global = if request.level == Level::Public {
        if current.level == Level::Public && request.can_write == current.can_write {
            own.global
        } else if request.can_write {
            2
        } else {
            1
        }
    } else {
        0
    };
    Ok(Intent {
        global,
        group: 0,
        grants,
    })
}
