//! Rebuild inherited grants after changes to Agent ownership or placements.
//! Intent is authoritative. The caller owns the transaction and sharing lock.

use super::events;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use futures_util::future::BoxFuture;
use serde::Serialize;
use sqlx::{FromRow, PgConnection, types::Json};
use uuid::Uuid;

use crate::{
    app::share::{Grant, Kind, Level, Principal, SingleGrantUpdate, State, Update, UpdateError},
    core::{user::lock_account_sharing, websocket},
};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Node {
    id: Uuid,
    tag: bool,
}

#[derive(FromRow)]
struct Placement {
    user_id: i32,
    parent: Uuid,
    parent_tag: bool,
    child: Uuid,
    child_tag: bool,
}

impl Placement {
    fn parent(&self) -> Node {
        Node {
            id: self.parent,
            tag: self.parent_tag,
        }
    }

    fn child(&self) -> Node {
        Node {
            id: self.child,
            tag: self.child_tag,
        }
    }
}

type Grants = BTreeMap<Principal, bool>;
type Edges = HashMap<Node, HashSet<Node>>;

fn grant_map(grants: &[Grant]) -> Grants {
    grants
        .iter()
        .map(|g| ((g.kind, g.id), g.can_write))
        .collect()
}

fn serialized(grants: Grants) -> Vec<Grant> {
    grants
        .into_iter()
        .map(|((kind, id), can_write)| Grant {
            kind,
            id,
            can_write,
        })
        .collect()
}

#[derive(Default, Clone)]
struct Access {
    global: i32,
    grants: Grants,
}

impl Access {
    fn merge(&mut self, source: &Self) -> bool {
        let mut changed = self.global < source.global;
        self.global = self.global.max(source.global);
        for (&key, &write) in &source.grants {
            let level = self.grants.entry(key).or_insert_with(|| {
                changed = true;
                write
            });
            changed |= write && !*level;
            *level |= write;
        }
        changed
    }
}

#[derive(FromRow)]
struct Policy {
    id: Uuid,
    tag: bool,
    share_id: Uuid,
    owner_agent_id: Option<i32>,
    owner_user_id: Option<i32>,
    agent_manager: Option<i32>,
    visibility: Option<String>,
    shareable: bool,
    global_access: i32,
    group_access: i32,
    own_global: i32,
    own_group: i32,
    has_intent: bool,
    current_grants: Json<Vec<Grant>>,
    recorded_grants: Json<Vec<Grant>>,
    owner_teams: Vec<i32>,
}

impl Policy {
    fn owner(&self, override_manager: Option<(i32, i32)>) -> Option<i32> {
        self.owner_user_id.or_else(|| {
            if let Some((agent, previous)) = override_manager
                && self.owner_agent_id == Some(agent)
            {
                return Some(previous);
            }
            self.agent_manager
        })
    }
}

#[derive(Serialize)]
struct Intent {
    share_id: Uuid,
    global_access: i32,
    group_access: i32,
    grants: Vec<Grant>,
}

#[derive(Serialize)]
struct Change {
    id: Uuid,
    tag: bool,
    share_id: Uuid,
    global_access: i32,
    group_access: i32,
    visibility: &'static str,
    grants: Vec<Grant>,
    policy_changed: bool,
}

fn component<'a>(
    placements: impl IntoIterator<Item = &'a Placement>,
    roots: impl Iterator<Item = Node>,
) -> HashSet<Node> {
    let mut neighbours: Edges = HashMap::new();
    for edge in placements {
        neighbours
            .entry(edge.parent())
            .or_default()
            .insert(edge.child());
        neighbours
            .entry(edge.child())
            .or_default()
            .insert(edge.parent());
    }
    let mut todo: Vec<_> = roots.filter(|node| neighbours.contains_key(node)).collect();
    let mut seen = HashSet::new();
    while let Some(node) = todo.pop() {
        if seen.insert(node) {
            todo.extend(neighbours[&node].iter().copied());
        }
    }
    seen
}

fn inheritance(
    placements: &[Placement],
    policies: &HashMap<Node, Policy>,
    manager: Option<(i32, i32)>,
) -> Edges {
    let mut placed: HashMap<(i32, Node), Vec<Node>> = HashMap::new();
    for row in placements {
        placed
            .entry((row.user_id, row.parent()))
            .or_default()
            .push(row.child());
    }
    let mut edges = Edges::new();
    for (&(user, parent), children) in &placed {
        let owned = |node: Node| {
            policies
                .get(&node)
                .is_some_and(|p| p.shareable && p.owner(manager) == Some(user))
        };
        if !owned(parent) {
            continue;
        }
        // Received, read-only and deleted nodes can be positions in a user's
        // personal tree, but never forward their own grants or receive them.
        let mut pending = children.clone();
        let mut seen = HashSet::from([parent]);
        while let Some(child) = pending.pop() {
            if !seen.insert(child) {
                continue;
            }
            if owned(child) {
                edges.entry(parent).or_default().insert(child);
            } else if let Some(below) = placed.get(&(user, child)) {
                pending.extend(below);
            }
        }
    }
    edges
}

fn inherited_rights(edges: &Edges, outgoing: HashMap<Node, Access>) -> HashMap<Node, Access> {
    let mut inherited: HashMap<Node, Access> = HashMap::new();
    let mut pending: VecDeque<_> = edges.keys().copied().collect();
    let mut queued: HashSet<_> = pending.iter().copied().collect();
    while let Some(parent) = pending.pop_front() {
        queued.remove(&parent);
        let mut propagated = outgoing[&parent].clone();
        if let Some(access) = inherited.get(&parent) {
            propagated.merge(access);
        }
        for &child in &edges[&parent] {
            if inherited.entry(child).or_default().merge(&propagated)
                && edges.contains_key(&child)
                && queued.insert(child)
            {
                pending.push_back(child);
            }
        }
    }
    inherited
}

/// Caller passes the old and new human manager after updating the Agent row.
/// Any error must roll back both the transfer and Document ACL changes.
pub(crate) fn project_agent_manager_transfer(
    db: &mut PgConnection,
    agent: i32,
    previous: i32,
    next: i32,
) -> BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(async move {
        lock_account_sharing(db).await?;
        rebuild(db, agent, previous, Some(next)).await?;
        // A manager gained/lost live access to the agent's resources even if
        // there was no inherited policy to rebuild. No content leaves this event.
        websocket::notify(db, crate::app::document::events::INVALIDATED, None, serde_json::json!({})).await
    })
}

/// Run after archiving the Agent, under the same resource-sharing transaction.
/// The physical Agent and Document identities remain available for history.
pub(crate) fn project_agent_archive(
    db: &mut PgConnection,
    agent: i32,
) -> BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(async move {
        lock_account_sharing(db).await?;
        let previous = sqlx::query_scalar(
            "SELECT user_id FROM public.agents WHERE id=$1 AND deleted_at IS NOT NULL",
        )
        .bind(agent)
        .fetch_one(&mut *db)
        .await?;
        rebuild(db, agent, previous, None).await?;
        websocket::notify(db, crate::app::document::events::INVALIDATED, None, serde_json::json!({})).await
    })
}

async fn rebuild(
    db: &mut PgConnection,
    agent: i32,
    previous: i32,
    next: Option<i32>,
) -> Result<(), sqlx::Error> {
    let roots = sqlx::query_scalar(
        "SELECT id FROM public.documents WHERE owner_agent_id=$1 AND deleted_at IS NULL
         AND document_format IN ('text','html','data')",
    )
    .bind(agent)
    .fetch_all(&mut *db)
    .await?;
    if roots.is_empty() {
        return Ok(());
    }
    let managers: Vec<_> = std::iter::once(previous).chain(next).collect();
    let mut placements = load_placements(db, &managers).await?;
    let nodes = component(
        &placements,
        roots.into_iter().map(|id| Node { id, tag: false }),
    );
    if nodes.is_empty() {
        return Ok(());
    }
    // Rules can travel through non-owned intermediate placements but can only
    // be passed between endpoints owned by their placement's human. Only the
    // trees of involved managers and affected components can change.
    placements.retain(|p| nodes.contains(&p.parent()) && nodes.contains(&p.child()));
    let policies = load_policies(db, &nodes, &[], |row| {
        row.owner(None).is_some_and(|user| managers.contains(&user))
            || (next.is_none() && row.owner_agent_id == Some(agent))
    })
    .await?;
    let previous_edges = inheritance(&placements, &policies, Some((agent, previous)));
    let edges = inheritance(&placements, &policies, None);
    apply_policies(db, policies, &previous_edges, &edges, &[], None).await?;
    Ok(())
}

async fn load_placements(
    db: &mut PgConnection,
    users: &[i32],
) -> Result<Vec<Placement>, sqlx::Error> {
    sqlx::query_as(include_str!("manager_projection/placements.sql"))
        .bind(users)
        .fetch_all(db)
        .await
}

async fn load_policies(
    db: &mut PgConnection,
    nodes: &HashSet<Node>,
    direct_documents: &[Uuid],
    owned: impl Fn(&Policy) -> bool,
) -> Result<HashMap<Node, Policy>, sqlx::Error> {
    let ids = |tag| {
        nodes
            .iter()
            .filter(|n| n.tag == tag)
            .map(|n| n.id)
            .collect::<Vec<_>>()
    };
    let policies: Vec<Policy> = sqlx::query_as(include_str!("manager_projection/policies.sql"))
        .bind(ids(false))
        .bind(ids(true))
        .bind(direct_documents)
        .fetch_all(db)
        .await?;
    Ok(policies
        .into_iter()
        .filter(owned)
        .map(|row| {
            (
                Node {
                    id: row.id,
                    tag: row.tag,
                },
                row,
            )
        })
        .collect())
}

/// Take before the placement write under the shared policy and personal tree
/// locks. Old edges identify inherited grants which must not become direct.
pub(super) struct PlacementSnapshot(Vec<Placement>);

/// Recompute the affected personal tree before the locked row is retired.
/// A deleted node keeps its placement but stops contributing its own grants.
pub(super) async fn revoke_document(
    db: &mut PgConnection,
    document: Uuid,
    share: Uuid,
) -> Result<(), sqlx::Error> {
    let manager: Option<i32> = sqlx::query_scalar(
        "SELECT n.user_id FROM public.document_nesting n
         JOIN public.documents d ON d.id=n.parent_document_id
         LEFT JOIN public.agents a ON a.id=d.owner_agent_id AND a.deleted_at IS NULL
         WHERE d.id=$1 AND n.user_id=coalesce(d.owner_user_id,a.user_id) LIMIT 1",
    )
    .bind(document)
    .fetch_optional(&mut *db)
    .await?;
    if let Some(user) = manager {
        let root = Node { id: document, tag: false };
        let mut placements = load_placements(db, &[user]).await?;
        let nodes = component(&placements, std::iter::once(root));
        placements.retain(|p| nodes.contains(&p.parent()) && nodes.contains(&p.child()));
        let mut policies = load_policies(db, &nodes, &[], |p| p.owner(None) == Some(user)).await?;
        let before = inheritance(&placements, &policies, None);
        policies.remove(&root);
        let after = inheritance(&placements, &policies, None);
        apply_policies(db, policies, &before, &after, &[], None).await?;
    }
    sqlx::query("DELETE FROM public.share_effective_access WHERE share_id=$1")
        .bind(share)
        .execute(db)
        .await?;
    Ok(())
}

impl PlacementSnapshot {
    pub(super) async fn load(db: &mut PgConnection, user: i32) -> Result<Self, sqlx::Error> {
        Ok(Self(load_placements(db, &[user]).await?))
    }

    pub(super) async fn reconcile(
        self,
        db: &mut PgConnection,
        user: i32,
        document: Uuid,
    ) -> Result<bool, sqlx::Error> {
        self.reconcile_tree(db, user, &[document], &[], &HashSet::new())
            .await
    }

    pub(super) async fn reconcile_tree(
        self,
        db: &mut PgConnection,
        user: i32,
        documents: &[Uuid],
        folders: &[Uuid],
        removed_folders: &HashSet<Uuid>,
    ) -> Result<bool, sqlx::Error> {
        let Self(mut previous) = self;
        let mut current = load_placements(db, &[user]).await?;
        current.retain(|p| {
            !(p.parent_tag && removed_folders.contains(&p.parent)
                || p.child_tag && removed_folders.contains(&p.child))
        });
        let roots = documents
            .iter()
            .map(|&id| Node { id, tag: false })
            .chain(folders.iter().map(|&id| Node { id, tag: true }));
        let nodes = component(previous.iter().chain(&current), roots);
        if nodes.is_empty() {
            return Ok(false);
        }
        let in_component =
            |p: &Placement| nodes.contains(&p.parent()) && nodes.contains(&p.child());
        previous.retain(in_component);
        current.retain(in_component);
        // Foreign documents can appear in the personal tree but their grants
        // may only change when the owner edits their own tree.
        let policies = load_policies(db, &nodes, &[], |row| row.owner(None) == Some(user)).await?;
        let previous_edges = inheritance(&previous, &policies, None);
        let edges = inheritance(&current, &policies, None);
        apply_policies(db, policies, &previous_edges, &edges, &[], None).await
    }
}

pub(super) enum SharingEdit {
    Replace(Update),
    SetGrant(SingleGrantUpdate),
}

impl SharingEdit {
    pub(super) fn expected_version(&self) -> i32 {
        match self {
            Self::Replace(update) => update.expected_lock_version,
            Self::SetGrant(update) => update.expected_lock_version,
        }
    }

    pub(super) fn valid_input(&self) -> bool {
        self.expected_version() >= 1
            && match self {
                Self::Replace(update) => update.grants.iter().all(|grant| grant.id >= 1),
                Self::SetGrant(update) => update.id >= 1,
            }
    }

    fn intent(self, policy: &Policy, current: &State) -> Result<Intent, UpdateError> {
        let (global_access, group_access, grants) = match self {
            Self::Replace(update) => {
                let change = direct_replacement(policy, current, update);
                change.validate(current)?;
                let global = match (change.level, change.can_write) {
                    (Level::Public, true) => 2,
                    (Level::Public, false) => 1,
                    _ => 0,
                };
                (global, 0, change.grants)
            }
            Self::SetGrant(change) => {
                let principal = (change.kind, change.id);
                if change.can_write.is_some() && !current.offers_recipient(principal) {
                    return Err(UpdateError::UnknownRecipient);
                }
                return Ok(grant_intent(policy, principal, change.can_write));
            }
        };
        Ok(Intent {
            share_id: policy.share_id,
            global_access,
            group_access,
            grants,
        })
    }
}

fn grant_intent(policy: &Policy, principal: Principal, can_write: Option<bool>) -> Intent {
    let mut grants = grant_map(&policy.recorded_grants.0);
    if let Some(write) = can_write {
        grants.insert(principal, write);
    } else {
        // Removing a direct grant never removes a grant on an ancestor.
        grants.remove(&principal);
    }
    Intent {
        share_id: policy.share_id,
        global_access: policy.own_global,
        group_access: policy.own_group,
        grants: serialized(grants),
    }
}

pub(super) async fn edit_document_intent(
    db: &mut PgConnection,
    document: Uuid,
    manager: Option<i32>,
    current: &State,
    edit: SharingEdit,
) -> Result<(), UpdateError> {
    edit_placement_intent(
        db,
        Node {
            id: document,
            tag: false,
        },
        manager,
        |policy| edit.intent(policy, current).map(Some),
    )
    .await
    .map(|_| ())
}

pub(super) async fn replace_folder_intent(
    db: &mut PgConnection,
    folder: Uuid,
    user: i32,
    current: &State,
    update: Update,
) -> Result<(), UpdateError> {
    edit_placement_intent(
        db,
        Node {
            id: folder,
            tag: true,
        },
        Some(user),
        |policy| {
            SharingEdit::Replace(update)
                .intent(policy, current)
                .map(Some)
        },
    )
    .await
    .map(|_| ())
}

pub(super) async fn set_document_global_access(
    db: &mut PgConnection,
    document: Uuid,
    manager: Option<i32>,
    global_access: i32,
) -> Result<(), UpdateError> {
    // Explicit global access replaces the legacy group level.
    set_document_access_levels(db, document, manager, Some(global_access), Some(0)).await
}

pub(super) async fn set_document_access_levels(
    db: &mut PgConnection,
    document: Uuid,
    manager: Option<i32>,
    global: Option<i32>,
    group: Option<i32>,
) -> Result<(), UpdateError> {
    edit_placement_intent(
        db,
        Node {
            id: document,
            tag: false,
        },
        manager,
        |policy| {
            let global_access = global.unwrap_or(policy.own_global);
            let group_access = group.unwrap_or(policy.own_group);
            if !matches!((global_access, group_access), (0..=2, 0) | (0, 1..=2)) {
                return Err(UpdateError::Invalid(
                    "Choose global or owner-team access with level 0, 1 or 2",
                ));
            }
            Ok(Some(Intent {
                share_id: policy.share_id,
                global_access,
                group_access,
                grants: policy.recorded_grants.0.clone(),
            }))
        },
    )
    .await
    .map(|_| ())
}

pub(super) struct SharingEffect {
    pub(super) intent_changed: bool,
    pub(super) projection_changed: bool,
}

/// Update direct access for an Agent whose scope the caller has checked.
pub(super) async fn change_document_agent_grant(
    db: &mut PgConnection,
    document: Uuid,
    manager: Option<i32>,
    agent: i32,
    can_write: Option<bool>,
) -> Result<SharingEffect, UpdateError> {
    edit_placement_intent(
        db,
        Node {
            id: document,
            tag: false,
        },
        manager,
        |policy| {
            if can_write.is_none()
                && !policy
                    .recorded_grants
                    .0
                    .iter()
                    .any(|grant| grant.kind == Kind::Agent && grant.id == agent)
            {
                // A missing direct grant is a no-op, even when the Agent is
                // still listed in the effective ACL because of an ancestor.
                return Ok(None);
            }
            Ok(Some(grant_intent(policy, (Kind::Agent, agent), can_write)))
        },
    )
    .await
}

#[derive(Clone, Copy)]
pub(super) enum DocumentOwner {
    User(i32),
    Agent { id: i32, manager: Option<i32> },
}

impl DocumentOwner {
    pub(super) fn principal(self) -> Principal {
        match self {
            Self::User(id) => (Kind::User, id),
            Self::Agent { id, .. } => (Kind::Agent, id),
        }
    }

    fn manager(self) -> Option<i32> {
        match self {
            Self::User(id) => Some(id),
            Self::Agent { manager, .. } => manager,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct OwnerTransfer {
    pub(super) document: Uuid,
    pub(super) previous_manager: Option<i32>,
    pub(super) owner: DocumentOwner,
    pub(super) editor: Option<Principal>,
}

#[derive(Serialize)]
struct Assignment {
    id: Uuid,
    owner_user_id: Option<i32>,
    owner_agent_id: Option<i32>,
}

/// Take one snapshot of both sides of the transfer, then recompute inheritance
/// from the final owners under the caller's sharing lock. Placements never move.
pub(super) async fn transfer_documents(
    db: &mut PgConnection,
    transfers: &[OwnerTransfer],
) -> Result<(), sqlx::Error> {
    if transfers.is_empty() {
        return Ok(());
    }
    let managers: HashSet<_> = transfers
        .iter()
        .flat_map(|transfer| [transfer.previous_manager, transfer.owner.manager()])
        .flatten()
        .collect();
    let documents: Vec<_> = transfers.iter().map(|transfer| transfer.document).collect();
    let roots: HashSet<_> = documents
        .iter()
        .map(|&document| Node {
            id: document,
            tag: false,
        })
        .collect();
    let mut placements = load_placements(db, &managers.iter().copied().collect::<Vec<_>>()).await?;
    let mut nodes = component(&placements, roots.iter().copied());
    nodes.extend(roots.iter().copied());
    placements.retain(|p| nodes.contains(&p.parent()) && nodes.contains(&p.child()));
    let included = |row: &Policy| {
        roots.contains(&Node {
            id: row.id,
            tag: row.tag,
        }) || row.owner(None).is_some_and(|user| managers.contains(&user))
    };
    let before = load_policies(db, &nodes, &documents, &included).await?;
    let previous_edges = inheritance(&placements, &before, None);
    let previous_receivers: HashSet<_> = previous_edges.values().flatten().copied().collect();
    let mut assignments = Vec::with_capacity(transfers.len());
    let mut intents = Vec::with_capacity(transfers.len());
    for transfer in transfers {
        let node = Node {
            id: transfer.document,
            tag: false,
        };
        let policy = before.get(&node).ok_or(sqlx::Error::RowNotFound)?;
        require_unambiguous_intent(policy, previous_receivers.contains(&node))?;
        let target = transfer.owner.principal();
        let mut grants = grant_map(&policy.recorded_grants.0);
        grants.remove(&target);
        if let Some(editor) = transfer.editor {
            if editor != target {
                grants.insert(editor, true);
            }
        } else {
            // Goal reassignment starts with no direct grants from the old agent.
            grants.clear();
        }
        intents.push(Intent {
            share_id: policy.share_id,
            global_access: policy.own_global,
            group_access: policy.own_group,
            grants: serialized(grants),
        });
        assignments.push(Assignment {
            id: transfer.document,
            owner_user_id: (target.0 == Kind::User).then_some(target.1),
            owner_agent_id: (target.0 == Kind::Agent).then_some(target.1),
        });
    }
    let assigned = sqlx::query(
        "UPDATE public.documents d SET owner_user_id=r.owner_user_id,owner_agent_id=r.owner_agent_id
         FROM jsonb_to_recordset($1::jsonb) AS r(id uuid,owner_user_id integer,owner_agent_id integer)
         WHERE d.id=r.id",
    )
    .bind(Json(assignments))
    .execute(&mut *db)
    .await?;
    if assigned.rows_affected() != transfers.len() as u64 {
        return Err(sqlx::Error::RowNotFound);
    }
    save_intents(db, &intents).await?;
    let after = load_policies(db, &nodes, &documents, included).await?;
    let edges = inheritance(&placements, &after, None);
    let shares: Vec<_> = intents.iter().map(|intent| intent.share_id).collect();
    apply_policies(db, after, &previous_edges, &edges, &shares, None).await?;
    events::publish(db, events::OWNER_CHANGED, &documents).await
}

/// Store direct intent and project the affected personal tree in the same
/// transaction. The caller has already locked and authorized the resource.
async fn edit_placement_intent(
    db: &mut PgConnection,
    root: Node,
    manager: Option<i32>,
    make_intent: impl FnOnce(&Policy) -> Result<Option<Intent>, UpdateError>,
) -> Result<SharingEffect, UpdateError> {
    let placements = if let Some(user) = manager {
        load_placements(db, &[user]).await?
    } else {
        Vec::new()
    };
    let mut nodes = component(&placements, std::iter::once(root));
    nodes.insert(root);
    let mut policies = load_policies(
        db,
        &nodes,
        (!root.tag).then_some(root.id).as_slice(),
        |row| {
            (row.tag == root.tag && row.id == root.id)
                || (manager.is_some() && row.owner(None) == manager)
        },
    )
    .await?;
    let edges = inheritance(&placements, &policies, None);
    let policy = policies.get_mut(&root).ok_or(sqlx::Error::RowNotFound)?;
    require_unambiguous_intent(
        policy,
        edges.values().any(|children| children.contains(&root)),
    )?;
    let change = make_intent(policy)?;
    let share = policy.share_id;
    let intent_changed = change.is_some();
    let direct_change = change.as_ref().is_some_and(|next| {
        next.global_access != policy.own_global || next.group_access != policy.own_group
            || grant_map(&next.grants) != grant_map(&policy.recorded_grants.0)
    });
    if let Some(change) = change {
        save_intents(db, std::slice::from_ref(&change)).await?;
        policy.has_intent = true;
        policy.own_global = change.global_access;
        policy.own_group = change.group_access;
        policy.recorded_grants = Json(change.grants);
    }
    let projection_changed = apply_policies(
        db,
        policies,
        &edges,
        &edges,
        (!root.tag).then_some(share).as_slice(),
        direct_change.then_some(root),
    )
    .await?;
    Ok(SharingEffect {
        intent_changed,
        projection_changed,
    })
}

async fn save_intents(db: &mut PgConnection, intents: &[Intent]) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.document_sharing_intents(share_id,global_access,group_access,grants)
         SELECT * FROM jsonb_to_recordset($1::jsonb) AS i(
           share_id uuid,global_access integer,group_access integer,grants jsonb
         ) ON CONFLICT(share_id) DO UPDATE
         SET global_access=excluded.global_access,group_access=excluded.group_access,grants=excluded.grants",
    )
    .bind(Json(intents))
    .execute(db)
    .await?;
    Ok(())
}

fn direct_replacement(policy: &Policy, current: &State, mut update: Update) -> Update {
    let direct = grant_map(&policy.recorded_grants.0);
    let effective: Grants = current
        .grants
        .iter()
        .map(|grant| ((grant.kind, grant.id), grant.can_write))
        .collect();
    // The form sends the effective policy. Preserve the old direct value
    // when an inherited grant was shown unchanged, even if it is stronger.
    update.grants.retain_mut(|grant| {
        let principal = (grant.kind, grant.id);
        if effective.get(&principal) != Some(&grant.can_write) {
            return true;
        }
        if let Some(&can_write) = direct.get(&principal) {
            grant.can_write = can_write;
            return true;
        }
        // A legacy owner-group level becomes explicit, as in the grant editor.
        policy.own_group > 0
            && grant.kind == Kind::Team
            && current
                .owner_groups
                .iter()
                .any(|group| group.id == grant.id)
    });
    let public = if update.level == Level::Public {
        if current.level == Level::Public && current.can_write == update.can_write {
            policy.own_global
        } else if update.can_write {
            2
        } else {
            1
        }
    } else {
        0
    };
    update.level = if public != 0 {
        Level::Public
    } else if update.grants.iter().any(|grant| grant.kind == Kind::Team) {
        Level::Groups
    } else {
        Level::Private
    };
    update.can_write = public == 2;
    update
}

fn require_unambiguous_intent(
    policy: &Policy,
    previously_inherited: bool,
) -> Result<(), sqlx::Error> {
    if !policy.has_intent
        && previously_inherited
        && (policy.global_access > 0 || !policy.current_grants.0.is_empty())
    {
        // A historical effective ACL is ambiguous here. Treating it as
        // direct intent could permanently keep a revoked grant alive.
        return Err(sqlx::Error::Protocol(
            "Document sharing intent is missing for a previously inherited policy".into(),
        ));
    }
    Ok(())
}

async fn apply_policies(
    db: &mut PgConnection,
    policies: HashMap<Node, Policy>,
    previous_edges: &Edges,
    edges: &Edges,
    refresh_documents: &[Uuid],
    direct_change: Option<Node>,
) -> Result<bool, sqlx::Error> {
    let previous_receivers: HashSet<_> = previous_edges.values().flatten().copied().collect();
    let recorded: BTreeSet<_> = policies
        .values()
        .flat_map(|p| p.recorded_grants.0.iter().map(|g| (g.kind, g.id)))
        .collect();
    let valid = valid_principals(db, &recorded).await?;
    let mut own = HashMap::new();
    let mut outgoing = HashMap::new();
    let mut intents = Vec::new();
    for (&node, policy) in &policies {
        require_unambiguous_intent(policy, previous_receivers.contains(&node))?;
        let mut granted = grant_map(&policy.recorded_grants.0);
        let count = granted.len();
        granted.retain(|principal, _| valid.contains(principal));
        if !policy.has_intent || granted.len() != count {
            intents.push(Intent {
                share_id: policy.share_id,
                global_access: policy.own_global,
                group_access: policy.own_group,
                grants: serialized(granted.clone()),
            });
        }
        own.insert(
            node,
            Access {
                global: policy.own_global,
                grants: granted.clone(),
            },
        );
        if policy.own_group != 0 {
            for &team in &policy.owner_teams {
                *granted.entry((Kind::Team, team)).or_default() |= policy.own_group == 2;
            }
        }
        outgoing.insert(
            node,
            Access {
                global: policy.own_global,
                grants: granted,
            },
        );
    }
    let mut inherited = inherited_rights(edges, outgoing);
    let mut changes = Vec::new();
    for (node, policy) in policies {
        let mut access = own.remove(&node).expect("all policies have intent");
        if let Some(inherited) = inherited.remove(&node) {
            access.merge(&inherited);
        }
        let policy_changed = access.global != policy.global_access
            || policy.own_group != policy.group_access
            || access.grants != grant_map(&policy.current_grants.0);
        let visibility = if access.global > 0 || policy.own_group > 0 || !access.grants.is_empty() {
            "shared"
        } else {
            "private"
        };
        if policy_changed
            || policy
                .visibility
                .as_deref()
                .is_some_and(|v| v != visibility)
        {
            changes.push(Change {
                id: node.id,
                tag: node.tag,
                share_id: policy.share_id,
                global_access: access.global,
                group_access: policy.own_group,
                visibility,
                grants: serialized(access.grants),
                policy_changed,
            });
        }
    }
    if !intents.is_empty() {
        sqlx::query(
            "INSERT INTO public.document_sharing_intents(share_id,global_access,group_access,grants)
             SELECT * FROM jsonb_to_recordset($1::jsonb) AS t(share_id uuid,global_access integer,
                 group_access integer,grants jsonb) ON CONFLICT(share_id) DO UPDATE SET grants=excluded.grants",
        ).bind(Json(intents)).execute(&mut *db).await?;
    }
    if !changes.is_empty() {
        sqlx::query(include_str!("manager_projection/store.sql"))
            .bind(Json(&changes))
            .execute(&mut *db)
            .await?;
    }
    // A direct grant may be masked by inheritance. Report it once even if
    // the same edit also changes effective rights on the root and its children.
    for (tag, name) in [(false, events::SHARING_CHANGED), (true, events::FOLDER_SHARING_CHANGED)] {
        let mut ids: Vec<_> = changes.iter().filter(|row| row.tag == tag).map(|row| row.id).collect();
        if let Some(root) = direct_change.filter(|node| node.tag == tag)
            && !ids.contains(&root.id)
        {
            ids.push(root.id);
        }
        events::publish(db, name, &ids).await?;
    }
    // Policy changes are projected by the database. Explicit repairs can also
    // target an unchanged document.
    if !refresh_documents.is_empty() {
        sqlx::query("SELECT public.refresh_share_access($1)")
            .bind(refresh_documents)
            .execute(&mut *db)
            .await?;
    }
    Ok(!changes.is_empty())
}

async fn valid_principals(
    db: &mut PgConnection,
    recorded: &BTreeSet<Principal>,
) -> Result<BTreeSet<Principal>, sqlx::Error> {
    if recorded.is_empty() {
        return Ok(BTreeSet::new());
    }
    let ids = |kind| {
        recorded
            .iter()
            .filter_map(|(k, id)| (kind == *k).then_some(*id))
            .collect::<Vec<_>>()
    };
    // Physical deletion prunes intent, matching cascades on effective grants;
    // archive alone does not erase intent. The common projector filters live recipients.
    let identities: Vec<(i16, i32)> = sqlx::query_as(
        "SELECT 0::smallint,id FROM public.agents WHERE id=ANY($1)
         UNION ALL SELECT 1::smallint,id FROM public.users WHERE id=ANY($2)
         UNION ALL SELECT 2::smallint,id FROM public.agent_groups WHERE id=ANY($3)",
    )
    .bind(ids(Kind::Agent))
    .bind(ids(Kind::User))
    .bind(ids(Kind::Team))
    .fetch_all(db)
    .await?;
    Ok(identities
        .into_iter()
        .map(|(kind, id)| ([Kind::Agent, Kind::User, Kind::Team][kind as usize], id))
        .collect())
}

#[cfg(test)]
#[path = "tests/manager_projection/mod.rs"]
mod tests;

/// Refresh one locked personal folder tree after rebuilding its Memory links.
/// Neither a graph edge nor the agent requesting maintenance can grant access.
pub(crate) async fn reconcile_folder_placements(
    db: &mut PgConnection,
    user: i32,
    folders: &[Uuid],
) -> Result<(), sqlx::Error> {
    let before = PlacementSnapshot::load(db, user).await?;
    if before.reconcile_tree(db, user, &[], folders, &HashSet::new()).await? {
        websocket::notify(db, crate::app::document::events::INVALIDATED, None, serde_json::json!({})).await?;
    }
    Ok(())
}
