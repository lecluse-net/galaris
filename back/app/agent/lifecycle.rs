//! Local signals inside the caller's transaction. Subscribers can contribute
//! SQL work without borrowing the connection across synchronous dispatch.
use std::{cell::RefCell, sync::LazyLock};

use axum::http::HeaderMap;
use futures_util::future::BoxFuture;
use sqlx::{PgConnection, Postgres, Transaction};

use crate::core::{events::Events, http::{ApiError, AppState}, store::Invalidation};

pub const BEFORE_WRITE: &str = "agent.before_write";
pub const CREATED: &str = "agent.created";
pub const UPDATED: &str = "agent.updated";
pub const ARCHIVED: &str = "agent.archived";

pub static PREPARATIONS: LazyLock<Events<Event<()>>> = LazyLock::new(Events::default);
pub static CREATIONS: LazyLock<Events<Event<Created, CreationEffect>>> =
    LazyLock::new(Events::default);
pub static CHANGES: LazyLock<Events<Event<i32>>> = LazyLock::new(Events::default);

type Effect<T> = fn(&mut PgConnection, T) -> BoxFuture<'_, Result<(), sqlx::Error>>;

#[derive(Clone, Copy)]
pub struct Created {
    pub id: i32,
    pub operator: i32,
}

type CreationEffect = for<'a, 'pool> fn(
    &'a mut Transaction<'pool, Postgres>,
    Created,
    &'a HeaderMap,
) -> BoxFuture<'a, Result<(), ApiError>>;

pub struct Event<T, F = Effect<T>> {
    pub data: T,
    effects: RefCell<Vec<F>>,
}

impl<T, F> Event<T, F> {
    pub fn apply(&self, effect: F) {
        self.effects.borrow_mut().push(effect);
    }

    fn collect(events: &Events<Self>, name: &'static str, data: T) -> (T, Vec<F>) {
        let event = Self { data, effects: RefCell::default() };
        events.emit(name, &event);
        (event.data, event.effects.into_inner())
    }
}

impl<T: Clone> Event<T> {
    async fn emit(
        events: &Events<Self>,
        name: &'static str,
        data: T,
        db: &mut PgConnection,
    ) -> Result<(), sqlx::Error> {
        let (data, effects) = Self::collect(events, name, data);
        for effect in effects {
            effect(db, data.clone()).await?;
        }
        Ok(())
    }
}

/// Allow subscribers to acquire catalogue locks before locking an agent row.
pub async fn before_write(db: &mut PgConnection) -> Result<(), sqlx::Error> {
    Event::emit(&PREPARATIONS, BEFORE_WRITE, (), db).await
}

/// All creation effects share the original transaction and request context.
pub(super) async fn created(
    tx: &mut Transaction<'_, Postgres>,
    operator: i32,
    id: i32,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let data = Created { id, operator };
    let (data, effects) = Event::collect(&CREATIONS, CREATED, data);
    for effect in effects {
        effect(tx, data, headers).await?;
    }
    Ok(())
}

pub(super) async fn changed(
    db: &mut PgConnection,
    name: &'static str,
    id: i32,
) -> Result<(), sqlx::Error> {
    Event::emit(&CHANGES, name, id, db).await
}

pub const PROFILES_CHANGED: &str = "agent.profiles_changed";
pub const MEMBERSHIP_CHANGED: &str = "agent.membership_changed";
pub const MANAGER_CHANGED: &str = "agent.manager_changed";
pub const TEAM_RETIRING: &str = "agent.team_retiring";
pub const TEAM_RETIRED: &str = "agent.team_retired";

#[derive(Clone, Copy)]
pub struct Transfer {
    pub agent: i32,
    pub previous: i32,
    pub next: i32,
}

type Profiles = std::sync::Arc<[i32]>;
pub static PROFILES: LazyLock<Events<Event<Profiles>>> = LazyLock::new(Events::default);
pub static MEMBERSHIPS: LazyLock<Events<Event<()>>> = LazyLock::new(Events::default);
pub static TRANSFERS: LazyLock<Events<Event<Transfer>>> = LazyLock::new(Events::default);
pub static TEAMS: LazyLock<Events<Event<i32>>> = LazyLock::new(Events::default);

pub(super) async fn profiles_changed(
    db: &mut PgConnection,
    ids: Vec<i32>,
) -> Result<(), sqlx::Error> {
    Event::emit(&PROFILES, PROFILES_CHANGED, ids.into(), db).await
}

pub fn membership_changed(db: &mut PgConnection) -> BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(Event::emit(&MEMBERSHIPS, MEMBERSHIP_CHANGED, (), db))
}

pub(super) fn manager_changed(
    db: &mut PgConnection, agent: i32, previous: i32, next: i32,
) -> BoxFuture<'_, Result<(), sqlx::Error>> {
    Box::pin(Event::emit(&TRANSFERS, MANAGER_CHANGED, Transfer { agent, previous, next }, db))
}

pub(super) async fn team_changed(
    db: &mut PgConnection, name: &'static str, team: i32,
) -> Result<(), sqlx::Error> {
    Event::emit(&TEAMS, name, team, db).await
}

pub const HTTP_CREATED: &str = "agent.http_created";
pub const INVALIDATING: &str = "agent.invalidating";
pub type AfterCommit = BoxFuture<'static, ()>;
type PrepareCommit = for<'a> fn(
    &'a mut PgConnection, i32, &'a AppState,
) -> BoxFuture<'a, Result<Option<AfterCommit>, sqlx::Error>>;

pub static HTTP_CREATIONS: LazyLock<Events<Event<i32, PrepareCommit>>> =
    LazyLock::new(Events::default);
pub static INVALIDATIONS: LazyLock<Events<RefCell<Vec<Invalidation>>>> =
    LazyLock::new(Events::default);

/// Only the HTTP owner of the outer transaction can run these continuations.
/// Dropping the transaction on error drops all unpolled continuations with it.
pub(super) async fn prepare_http_commit(
    db: &mut PgConnection, id: i32, state: &AppState,
) -> Result<Vec<AfterCommit>, sqlx::Error> {
    let mut pending = Vec::new();
    let (id, preparations) = Event::collect(&HTTP_CREATIONS, HTTP_CREATED, id);
    for prepare in preparations {
        if let Some(task) = prepare(db, id, state).await? {
            pending.push(task);
        }
    }
    Ok(pending)
}

pub(super) fn invalidations() -> Vec<Invalidation> {
    let changes = RefCell::new(vec![Invalidation::listeners(&["agents", "agent_teams"])]);
    INVALIDATIONS.emit(INVALIDATING, &changes);
    changes.into_inner()
}

pub fn subscribe_to_users() {
    use crate::core::user::lifecycle::{ACCOUNT_INVALIDATING, INVALIDATIONS, MEMBERSHIP_INVALIDATING};
    static SUBSCRIBED: std::sync::Once = std::sync::Once::new();
    SUBSCRIBED.call_once(|| {
        let _ = INVALIDATIONS.on(ACCOUNT_INVALIDATING, |changes| {
            changes.borrow_mut().push(Invalidation::listeners(&["agents", "agent_teams"]));
        });
        let _ = INVALIDATIONS.on(MEMBERSHIP_INVALIDATING, |changes| {
            changes.borrow_mut().push(Invalidation::tables(&["agent_teams"]));
        });
    });
}
