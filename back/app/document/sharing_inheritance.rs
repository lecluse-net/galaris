//! Committed DbAdmin repair of Document sharing, without touching caller-owned edits.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, Write};

use galaris_database::{Connection, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::sql_diagnostic;
use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::effective_sharing::{lock_sharing, project};
use crate::sharing_graph::{self, Grants, Kind, Node, Placements, Principal};

const NODES: &str = "
    WITH nodes AS (
        SELECT id, share_id, owner_user_id, owner_agent_id, read_only, visibility, lock_version, false AS folder
        FROM documents WHERE deleted_at IS NULL AND document_format IN ('text','html','data')
        UNION ALL
        SELECT id, share_id, user_id, NULL, false, NULL, lock_version, true
        FROM document_tags WHERE deleted_at IS NULL
    )
    SELECT n.id::text, n.share_id::text, n.owner_user_id, n.owner_agent_id,
           coalesce(n.owner_user_id, a.user_id) AS owner_user, n.read_only, n.visibility, n.lock_version, n.folder,
           c.global_access, c.group_access, c.revision, i.global_access AS own_public, i.group_access AS own_group,
           i.grants::text AS own_grants
    FROM nodes n LEFT JOIN agents a ON a.id=n.owner_agent_id AND a.deleted_at IS NULL
    LEFT JOIN share_configs c ON c.id=n.share_id AND c.deleted_at IS NULL AND c.resource_kind='document'
    LEFT JOIN document_sharing_intents i ON i.share_id=n.share_id
    ORDER BY n.id, n.folder";

const PLACEMENTS: &str = "
    SELECT child.user_id, parent.id::text AS parent, child.id::text AS child
    FROM document_tags child JOIN document_tags parent ON child.parent_id=parent.id
    WHERE child.deleted_at IS NULL AND parent.deleted_at IS NULL
    UNION ALL
    SELECT tag.user_id, tag.id::text, assignment.document_id::text
    FROM document_tags tag JOIN document_tag_assignments assignment ON assignment.tag_id=tag.id
    WHERE tag.deleted_at IS NULL
    UNION ALL
    SELECT user_id, parent_document_id::text, document_id::text FROM document_nesting";

const GRANT_DELTA: &str = "
    WITH desired AS (
        SELECT * FROM jsonb_to_recordset($2::text::jsonb)
            AS g(agent_id integer, team_id integer, user_id integer, can_write boolean)
    ), actual AS (
        SELECT id, agent_id, team_id, user_id, can_write FROM share_grants WHERE share_id=$1::text::uuid
    ), delta AS (
        SELECT actual.id, desired.agent_id, desired.team_id, desired.user_id, desired.can_write
        FROM desired FULL JOIN actual ON
            coalesce(desired.agent_id, desired.team_id, desired.user_id)
                = coalesce(actual.agent_id, actual.team_id, actual.user_id)
            AND (desired.agent_id IS NULL)=(actual.agent_id IS NULL)
            AND (desired.team_id IS NULL)=(actual.team_id IS NULL)
        WHERE desired.can_write IS DISTINCT FROM actual.can_write
    )
    MERGE INTO share_grants g USING delta d ON g.id=d.id
    WHEN MATCHED AND d.can_write IS NULL THEN DELETE
    WHEN MATCHED THEN UPDATE SET can_write=d.can_write
    WHEN NOT MATCHED BY TARGET THEN INSERT (id,share_id,agent_id,team_id,user_id,can_write)
        VALUES (pg_catalog.gen_random_uuid(),$1::text::uuid,d.agent_id,d.team_id,d.user_id,d.can_write)";

macro_rules! column {
    ($row:expr, $database:expr, $name:literal) => {
        $row.try_get($name).map_err(|error| sql_diagnostic($database, "decode Document sharing snapshot", &error))?
    };
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    database: Settings,
}

#[derive(Deserialize, Serialize)]
struct IntentGrant {
    kind: Kind,
    id: i32,
    #[serde(default)]
    can_write: bool,
}

#[derive(Serialize)]
struct GrantRow {
    agent_id: Option<i32>,
    team_id: Option<i32>,
    user_id: Option<i32>,
    can_write: bool,
}

struct Stored {
    share_id: String,
    folder: bool,
    visibility: Option<String>,
    lock_version: i32,
    revision: i32,
    global: i32,
    group: i32,
    own_group: i32,
    own_public: i32,
    current: Grants,
    intent_change: IntentChange,
}

enum IntentChange {
    Keep,
    Initialize,
    Prune,
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid Document sharing inheritance request")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all().build()
        .map_err(|error| format!("start Document sharing inheritance runtime: {error}"))?;
    let changed = runtime.block_on(reconcile(&request.database))?;
    send(output, json!({"status": "reconciled", "changed": changed})).map_err(str::to_owned)
}

pub async fn reconcile(database: &Settings) -> Result<usize, String> {
    let mut connection = database.connect_for_write("galaris-document-sharing-reconciler").await
        .map_err(|error| format!("connect Document sharing inheritance: {error}"))?;
    let mut tx = connection.begin().await
        .map_err(|error| sql_diagnostic(database, "begin Document sharing inheritance", &error))?;
    match apply(&mut tx, database).await {
        Ok(changed) => {
            tx.commit().await.map_err(|error| sql_diagnostic(database, "commit Document sharing inheritance", &error))?;
            Ok(changed)
        }
        Err(cause) => match tx.rollback().await {
            Ok(()) => Err(cause),
            Err(error) => Err(format!("{cause}\n{}", sql_diagnostic(database, "rollback Document sharing inheritance", &error))),
        },
    }
}

/// Acquire the mutation locks used by the owner of the classification tree.
/// The caller can repair its separately owned graph projections under the
/// same authorization and commit boundary as classification mutations.
pub async fn lock_tree(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, user: i32,
) -> Result<(), String> {
    lock_sharing(tx, database).await?;
    query("SELECT pg_catalog.pg_advisory_xact_lock(1195656263, $1)")
        .bind(user).execute(&mut **tx).await
        .map(|_| ())
        .map_err(|error| sql_diagnostic(database, "lock the Document owner's classification tree", &error))
}

/// Recompute the same canonical sharing policies within the caller's
/// transaction, without publishing any graph projection early.
pub async fn reconcile_in_transaction(
    tx: &mut Transaction<'_, Postgres>, database: &Settings,
) -> Result<usize, String> {
    apply(tx, database).await
}

/// A manager change can invalidate personal placements of a document owned
/// by the agent, as well as placements that propagate through its children.
/// The caller owns the uncommitted manager assignment and shares this lock.
pub async fn project_agent_manager_change(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, agent_id: i32,
) -> Result<(), String> {
    lock_sharing(tx, database).await?;
    let placed: bool = query_scalar(
        "SELECT EXISTS (SELECT FROM public.documents AS document
         WHERE document.owner_agent_id = $1 AND document.deleted_at IS NULL AND (
           EXISTS (SELECT FROM public.document_tag_assignments AS placement
                   WHERE placement.document_id = document.id)
           OR EXISTS (SELECT FROM public.document_nesting AS nesting
                      WHERE nesting.document_id = document.id)
           OR EXISTS (SELECT FROM public.document_nesting AS nesting
                      WHERE nesting.parent_document_id = document.id)
         ))",
    )
    .bind(agent_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| sql_diagnostic(database, "inspect the agent's Document placements", &error))?;
    if placed {
        apply_locked(tx, database).await?;
    }
    Ok(())
}

fn grant_key(agent: Option<i32>, team: Option<i32>, user: Option<i32>) -> Result<Principal, String> {
    match (agent, team, user) {
        (Some(id), None, None) => Ok((Kind::Agent, id)),
        (None, Some(id), None) => Ok((Kind::Team, id)),
        (None, None, Some(id)) => Ok((Kind::User, id)),
        _ => Err("invalid Document sharing beneficiary".into()),
    }
}

fn intent_grants(value: &str) -> Result<Grants, String> {
    let entries: Vec<IntentGrant> = serde_json::from_str(value)
        .map_err(|_| "invalid Document sharing intent grants")?;
    if entries.iter().any(|entry| entry.id <= 0) {
        return Err("invalid Document sharing intent principal".into());
    }
    Ok(entries.into_iter().map(|g| ((g.kind, g.id), g.can_write)).collect())
}

async fn apply(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<usize, String> {
    lock_sharing(tx, database).await?;
    apply_locked(tx, database).await
}

async fn apply_locked(tx: &mut Transaction<'_, Postgres>, database: &Settings) -> Result<usize, String> {
    let rows = query(NODES).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read Document sharing nodes", &error))?;
    if rows.is_empty() {
        return Ok(0);
    }
    let mut shares = BTreeSet::new();
    for row in &rows {
        let share: String = column!(row, database, "share_id");
        // A policy is owned by one resource. An ambiguous legacy placement
        // must not copy grants from one resource onto another.
        if !shares.insert(share) {
            return Err("ambiguous Document sharing policy ownership".into());
        }
    }
    let shares: Vec<_> = shares.into_iter().collect();
    let mut current = BTreeMap::<String, Grants>::new();
    for row in query("
        SELECT share_id::text, agent_id, team_id, user_id, can_write
        FROM share_grants WHERE share_id=ANY($1::text[]::uuid[])
    ").bind(&shares).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read Document sharing grants", &error))?
    {
        let key = grant_key(column!(row, database, "agent_id"), column!(row, database, "team_id"),
                            column!(row, database, "user_id"))?;
        current.entry(column!(row, database, "share_id")).or_default()
            .insert(key, column!(row, database, "can_write"));
    }
    let mut principals = BTreeSet::new();
    for row in query("
        SELECT 0 AS kind, id FROM agents UNION ALL
        SELECT 1, id FROM agent_groups UNION ALL SELECT 2, id FROM users
    ").fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read Document sharing principal identities", &error))?
    {
        // Archived principals remain in intent. Only a physical FK removal
        // prunes intent; effective projection filters archived principals.
        let value: i32 = column!(row, database, "kind");
        let kind = match value {
            0 => Kind::Agent, 1 => Kind::Team, 2 => Kind::User,
            _ => return Err("invalid Document principal kind".into()),
        };
        principals.insert((kind, column!(row, database, "id")));
    }
    let mut teams = BTreeMap::<Principal, Vec<i32>>::new();
    for row in query("
        SELECT true AS human, user_id AS owner, team_id FROM team_users UNION ALL
        SELECT false, agent_id, team_id FROM agent_teams
    ").fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read Document owner teams", &error))?
    {
        let human: bool = column!(row, database, "human");
        teams.entry((if human { Kind::User } else { Kind::Agent }, column!(row, database, "owner")))
            .or_default().push(column!(row, database, "team_id"));
    }

    let mut stored = Vec::with_capacity(rows.len());
    let mut nodes = Vec::with_capacity(rows.len());
    for row in rows {
        let share_id: String = column!(row, database, "share_id");
        let grants = current.remove(&share_id).unwrap_or_default();
        let global: Option<i32> = column!(row, database, "global_access");
        let group: Option<i32> = column!(row, database, "group_access");
        let revision: Option<i32> = column!(row, database, "revision");
        let (Some(global), Some(group), Some(revision)) = (global, group, revision) else {
            return Err("live Document resource has no live sharing policy".into());
        };
        let own_grants: Option<String> = column!(row, database, "own_grants");
        let (own_public, own_group, mut own, mut intent_change) = if let Some(raw) = own_grants {
            (column!(row, database, "own_public"), column!(row, database, "own_group"),
             intent_grants(&raw)?, IntentChange::Keep)
        } else {
            (global, group, grants.clone(), IntentChange::Initialize)
        };
        let before = own.len();
        own.retain(|key, _| principals.contains(key));
        if before != own.len() && matches!(intent_change, IntentChange::Keep) {
            intent_change = IntentChange::Prune;
        }
        let owner_user: Option<i32> = column!(row, database, "owner_user_id");
        let owner_agent: Option<i32> = column!(row, database, "owner_agent_id");
        let owner = owner_user.map(|id| (Kind::User, id)).or_else(|| owner_agent.map(|id| (Kind::Agent, id)));
        let mut effective = own.clone();
        if own_group > 0 && let Some(memberships) = owner.and_then(|key| teams.get(&key)) {
            for &team in memberships {
                *effective.entry((Kind::Team, team)).or_default() |= own_group == 2;
            }
        }
        let read_only: bool = column!(row, database, "read_only");
        let folder: bool = column!(row, database, "folder");
        nodes.push(Node {
            id: column!(row, database, "id"),
            owner_user: column!(row, database, "owner_user"),
            shareable: folder || !read_only,
            own, inherited: Grants::new(), effective, public: own_public,
        });
        stored.push(Stored {
            share_id, folder, visibility: column!(row, database, "visibility"),
            lock_version: column!(row, database, "lock_version"),
            revision, global, group, own_group, own_public, current: grants, intent_change,
        });
    }

    let mut placements = Placements::new();
    for row in query(PLACEMENTS).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read Document sharing placements", &error))?
    {
        placements.entry((column!(row, database, "user_id"), column!(row, database, "parent")))
            .or_default().push(column!(row, database, "child"));
    }
    sharing_graph::propagate(&mut nodes, &placements)?;
    let mut affected = Vec::new();
    for (node, state) in nodes.into_iter().zip(stored) {
        if apply_node(tx, database, &node, &state).await? {
            affected.push(state.share_id);
        }
    }
    project(tx, database, Some(&affected)).await?;
    Ok(affected.len())
}

fn require_effect(count: u64) -> Result<(), String> {
    if count == 1 { Ok(()) } else { Err("Document sharing source changed during reconciliation".into()) }
}

async fn apply_node(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, node: &Node, state: &Stored,
) -> Result<bool, String> {
    if !matches!(state.intent_change, IntentChange::Keep) {
        let payload = serde_json::to_string(&node.own.iter().map(|(&(kind, id), &can_write)| IntentGrant {
            kind, id, can_write,
        }).collect::<Vec<_>>()).map_err(|_| "encode Document sharing intent")?;
        let result = if matches!(state.intent_change, IntentChange::Initialize) {
            query("INSERT INTO document_sharing_intents (share_id,global_access,group_access,grants)
                   VALUES ($1::text::uuid,$2,$3,$4::text::jsonb)")
                .bind(&state.share_id).bind(state.own_public).bind(state.own_group).bind(payload)
                .execute(&mut **tx).await
        } else {
            query("UPDATE document_sharing_intents SET grants=$2::text::jsonb WHERE share_id=$1::text::uuid")
                .bind(&state.share_id).bind(payload).execute(&mut **tx).await
        }.map_err(|error| sql_diagnostic(database, "store Document sharing intent", &error))?;
        require_effect(result.rows_affected())?;
    }
    let grants = node.projected_grants();
    let acl_changed = (state.global, state.group, &state.current) != (node.public, state.own_group, &grants);
    let expected_visibility = if node.public > 0 || state.own_group > 0 || !grants.is_empty() {
        "shared"
    } else {
        "private"
    };
    let visibility_changed = state.visibility.as_deref().is_some_and(|visible| visible != expected_visibility);
    if !(acl_changed || visibility_changed) {
        return Ok(false);
    }
    if acl_changed {
        let updated = query("UPDATE share_configs SET global_access=$2, group_access=$3,
                             revision=revision+1, updated_at=now()
                             WHERE id=$1::text::uuid AND revision=$4 AND deleted_at IS NULL")
            .bind(&state.share_id).bind(node.public).bind(state.own_group).bind(state.revision)
            .execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "update Document sharing policy", &error))?;
        require_effect(updated.rows_affected())?;
        if state.current != grants {
            let payload = serde_json::to_string(&grants.into_iter().map(|((kind, id), can_write)| GrantRow {
                agent_id: (kind == Kind::Agent).then_some(id),
                team_id: (kind == Kind::Team).then_some(id),
                user_id: (kind == Kind::User).then_some(id),
                can_write,
            }).collect::<Vec<_>>()).map_err(|_| "encode Document effective grants")?;
            query(GRANT_DELTA).bind(&state.share_id).bind(payload).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "update Document sharing grants", &error))?;
        }
    }
    let updated = if state.folder {
        query("UPDATE document_tags SET lock_version=lock_version+1, updated_at=now()
               WHERE id=$1::text::uuid AND lock_version=$2 AND deleted_at IS NULL")
            .bind(&node.id).bind(state.lock_version).execute(&mut **tx).await
    } else {
        query("UPDATE documents SET lock_version=lock_version+1, visibility=$3, updated_at=now()
               WHERE id=$1::text::uuid AND lock_version=$2 AND deleted_at IS NULL")
            .bind(&node.id).bind(state.lock_version).bind(expected_visibility).execute(&mut **tx).await
    }.map_err(|error| sql_diagnostic(database, "update Document sharing visibility and version", &error))?;
    require_effect(updated.rows_affected())?;
    Ok(true)
}
