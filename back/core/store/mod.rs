//! Shared, bounded reference data. Only the pool with an active LISTEN can
//! retain values. Owners determine eligibility, keys, projections and sizes.
//! Callers must still check permissions and read transactional state live.
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::{
    collections::HashMap,
    hash::Hash,
    sync::{Arc, Mutex, Weak},
    time::Instant,
};
use tokio::sync::OnceCell;

use super::{
    health::rollout,
    websocket::{self, Wakeup},
};

trait Reset: Sync {
    fn reset_if_affected(&self, tables: &[&str]) -> bool;
}

struct Runtime {
    source: Weak<PgConnectOptions>,
    // At most one registration per static store. Never hold a pool alive.
    stores: Vec<&'static dyn Reset>,
}

static RUNTIME: Mutex<Runtime> = Mutex::new(Runtime {
    source: Weak::new(),
    stores: Vec::new(),
});

impl Runtime {
    fn owns(&self, pool: &PgPool) -> bool {
        self.source.ptr_eq(&Arc::downgrade(&pool.connect_options()))
    }

    fn invalidate(&mut self, tables: &[&str]) {
        self.stores.retain(|store| !store.reset_if_affected(tables));
    }
}

/// A generation is detached atomically, including all its in-flight loads.
/// Settings share this lifetime while loading groups of keys in one query.
pub(super) struct Scope<T> {
    tables: &'static [&'static str],
    current: Mutex<Option<Arc<T>>>,
}

impl<T: Default + Send + Sync + 'static> Scope<T> {
    pub(super) const fn new(tables: &'static [&'static str]) -> Self {
        Self {
            tables,
            current: Mutex::new(None),
        }
    }

    pub(super) fn get(&'static self, pool: &PgPool) -> Option<Arc<T>> {
        let mut runtime = RUNTIME.lock().unwrap();
        if pool.is_closed() || !rollout::active() || !runtime.owns(pool) {
            return None;
        }
        let mut current = self.current.lock().unwrap();
        Some(
            current
                .get_or_insert_with(|| {
                    runtime.stores.push(self);
                    Arc::default()
                })
                .clone(),
        )
    }

    pub(super) fn is_current(&self, value: &Arc<T>) -> bool {
        self.current
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, value))
    }
}

impl<T: Send + Sync> Reset for Scope<T> {
    fn reset_if_affected(&self, tables: &[&str]) -> bool {
        if tables.is_empty() || self.tables.iter().any(|name| tables.contains(name)) {
            self.current.lock().unwrap().take();
            return true;
        }
        false
    }
}

/// Force the next read for these tables (or all tables for an empty slice).
pub(crate) fn invalidate(pool: &PgPool, tables: &[&str]) {
    let mut runtime = RUNTIME.lock().unwrap();
    if runtime.owns(pool) {
        runtime.invalidate(tables);
    }
}

/// Invalidate local readers only after the database accepts the write.
pub(crate) fn committed(tables: &[&str]) {
    if !tables.is_empty() {
        RUNTIME.lock().unwrap().invalidate(tables);
    }
}

/// Stage one payload containing only
/// the affected table names. PostgreSQL publishes it on successful commit.
pub(crate) async fn stage(db: &mut sqlx::PgConnection, tables: &[&str]) -> Result<(), sqlx::Error> {
    websocket::notify(db, websocket::REFERENCE_INVALIDATE, None, serde_json::json!(tables)).await
}

pub(crate) async fn commit(
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    pool: &PgPool,
    tables: &[&str],
) -> Result<(), sqlx::Error> {
    stage(&mut tx, tables).await?;
    tx.commit().await?;
    invalidate(pool, tables);
    Ok(())
}

/// A transaction can touch multiple catalogues. Notify peers once and
/// invalidate the same tables locally before returning to the caller.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Invalidation {
    tables: &'static [&'static str],
    channel: &'static str,
}

impl Invalidation {
    pub(crate) const fn tables(tables: &'static [&'static str]) -> Self {
        Self { tables, channel: websocket::REFERENCE_INVALIDATE }
    }

    pub(crate) const fn listeners(tables: &'static [&'static str]) -> Self {
        Self { tables, channel: websocket::LISTENERS_WAKE }
    }

    pub(crate) const fn settings() -> Self {
        Self { tables: &["params"], channel: websocket::SETTINGS_WAKE }
    }

    pub(crate) async fn commit(self, tx: sqlx::Transaction<'_, sqlx::Postgres>) -> Result<(), sqlx::Error> {
        Self::commit_all(tx, [self]).await
    }

    pub(crate) async fn commit_if(self, tx: sqlx::Transaction<'_, sqlx::Postgres>, changed: bool) -> Result<(), sqlx::Error> {
        if changed { self.commit(tx).await } else { tx.commit().await }
    }

    pub(crate) async fn commit_all(
        mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
        changes: impl IntoIterator<Item = Self>,
    ) -> Result<(), sqlx::Error> {
        let mut tables = Vec::new();
        let mut channel = websocket::REFERENCE_INVALIDATE;
        for change in changes {
            if channel != websocket::SETTINGS_WAKE && change.channel != websocket::REFERENCE_INVALIDATE {
                channel = change.channel;
            }
            for &table in change.tables {
                if !tables.contains(&table) {
                    tables.push(table);
                }
            }
        }
        if !tables.is_empty() {
            websocket::notify(&mut tx, channel, None, serde_json::json!(tables)).await?;
        }
        tx.commit().await?;
        committed(&tables);
        Ok(())
    }
}

pub(crate) fn wakeup() -> Wakeup {
    Wakeup::Observer(
        |pool, event| match event {
            Some((websocket::SETTINGS_WAKE | websocket::LISTENERS_WAKE | websocket::REFERENCE_INVALIDATE, data)) => {
                if let Some(names) = data.as_array() {
                    let tables: Vec<_> = names.iter().filter_map(|v| v.as_str()).collect();
                    invalidate(pool, &tables);
                } else if matches!(event, Some((websocket::SETTINGS_WAKE, _))) {
                    invalidate(pool, &["params"]);
                } else {
                    // Older writers have no dependency list.
                    invalidate(pool, &[]);
                }
            }
            _ => {}
        },
        |pool, online| {
            let mut runtime = RUNTIME.lock().unwrap();
            if online || runtime.owns(pool) {
                runtime.invalidate(&[]);
                runtime.source = if online {
                    Arc::downgrade(&pool.connect_options())
                } else {
                    Weak::new()
                };
            }
        },
    )
}

struct Slot<V> {
    created: Instant,
    value: OnceCell<Arc<V>>,
}

// Neither a private/oversized projection nor a failed read can be published
// to another caller, including a request already waiting on this slot.
enum Miss<V, E> {
    Bypass(Arc<V>),
    Failed(E),
}

type Entries<K, V> = Mutex<HashMap<K, Arc<Slot<V>>>>;

struct Retention<K, V> {
    capacity: usize,
    max_bytes: usize,
    weight: fn(&K, &V) -> usize,
}

pub(crate) struct Store<K, V> {
    scope: Scope<Entries<K, V>>,
    retention: Option<Retention<K, V>>,
}

impl<K, V> Store<K, V>
where
    K: Clone + Eq + Hash + Send + Sync + 'static,
    V: Send + Sync + 'static,
{
    pub(crate) const fn new(
        tables: &'static [&'static str],
        capacity: usize,
        max_bytes: usize,
        weight: fn(&K, &V) -> usize,
    ) -> Self {
        Self {
            scope: Scope::new(tables),
            retention: Some(Retention { capacity, max_bytes, weight }),
        }
    }

    /// Only for keys drawn from a small reference list. An edit to the
    /// underlying list must invalidate the entire generation.
    pub(crate) const fn reference_keys(tables: &'static [&'static str]) -> Self {
        Self { scope: Scope::new(tables), retention: None }
    }

    fn slot(&self, entries: &Entries<K, V>, key: &K) -> Option<Arc<Slot<V>>> {
        let mut items = entries.lock().unwrap();
        if let Some(slot) = items.get(key) {
            return Some(slot.clone());
        }
        if self.retention.as_ref().is_some_and(|r| items.len() >= r.capacity) {
            // Evict the oldest idle slot. Never queue other keys behind SQL.
            // If all slots are loading, this request reads without retention.
            let oldest = items
                .iter()
                .filter(|(_, slot)| Arc::strong_count(slot) == 1)
                .min_by_key(|(_, slot)| slot.created)?
                .0
                .clone();
            items.remove(&oldest);
        }
        let slot = Arc::new(Slot {
            created: Instant::now(),
            value: OnceCell::new(),
        });
        items.insert(key.clone(), slot.clone());
        Some(slot)
    }

    pub(crate) async fn get_or_try_init<E, F>(
        &'static self,
        pool: &PgPool,
        key: K,
        load: impl Fn() -> F,
    ) -> Result<Arc<V>, E>
    where
        F: Future<Output = Result<V, E>>,
    {
        while let Some(entries) = self.scope.get(pool) {
            let Some(slot) = self.slot(&entries, &key) else {
                break;
            };
            let result = slot
                .value
                .get_or_try_init(|| async {
                    let value = load().await.map_err(Miss::Failed)?;
                    if self.retention.as_ref().is_some_and(|r| (r.weight)(&key, &value) > r.max_bytes) {
                        return Err(Miss::Bypass(Arc::new(value)));
                    }
                    Ok(Arc::new(value))
                })
                .await;
            if !self.scope.is_current(&entries) {
                continue;
            }
            let miss = match result {
                Ok(value) => return Ok(value.clone()),
                Err(miss) => miss,
            };
            // OnceCell may already have handed a retry to another reader.
            // Remove an empty slot only when the map and this call own it.
            let mut items = entries.lock().unwrap();
            if Arc::strong_count(&slot) == 2
                && !slot.value.initialized()
                && items.get(&key).is_some_and(|item| Arc::ptr_eq(item, &slot))
            {
                items.remove(&key);
            }
            return match miss {
                Miss::Bypass(value) => Ok(value),
                Miss::Failed(error) => Err(error),
            };
        }
        Ok(Arc::new(load().await?))
    }

    pub(crate) async fn get_optional<E, F>(
        &'static self,
        pool: &PgPool,
        key: K,
        load: impl Fn() -> F,
    ) -> Result<Option<Arc<V>>, E>
    where
        F: Future<Output = Result<Option<V>, E>>,
    {
        // A missing entity is a failed initialization, never a negative hit.
        match self
            .get_or_try_init(pool, key, || async {
                load().await.map_err(Some)?.ok_or(None)
            })
            .await
        {
            Ok(value) => Ok(Some(value)),
            Err(None) => Ok(None),
            Err(Some(error)) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests;

/// One complete small reference dataset per generation. The owning service
/// selects the safe fields and builds its own index. No per-request entries.
pub(crate) struct Snapshot<T>(Scope<OnceCell<Arc<T>>>);

impl<T: Send + Sync + 'static> Snapshot<T> {
    pub(crate) const fn new(tables: &'static [&'static str]) -> Self {
        Self(Scope::new(tables))
    }

    pub(crate) async fn get<E, F>(
        &'static self,
        pool: &PgPool,
        load: impl Fn() -> F,
    ) -> Result<Arc<T>, E>
    where
        F: Future<Output = Result<T, E>>,
    {
        while let Some(generation) = self.0.get(pool) {
            let result = generation.get_or_try_init(|| async { load().await.map(Arc::new) }).await;
            if self.0.is_current(&generation) {
                return result.cloned();
            }
        }
        load().await.map(Arc::new)
    }
}
