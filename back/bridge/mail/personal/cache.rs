//! Rebuildable webmail snapshots, never an authorization source. A cache entry
//! belongs to the exact configured account and query, not to the first reader.
//! Do not put ACL projections, MIME source, attachments or credentials here.
use super::{Account, ApiError, AppState, Value, accounts::Owner};
use crate::core::params::crypto::Encryption;
use sqlx::PgConnection;
use uuid::Uuid;
use sha2::{Digest, Sha256};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use tokio::sync::{Mutex as Gate, OwnedMutexGuard};

// Coalesce simultaneous opens before acquiring any SQL locks. A waiter
// re-enters normal authorization and reads PostgreSQL after the first commit.
// No credentials, references or page contents are retained by the gate.
type Pending = std::collections::HashMap<[u8; 32], Weak<Gate<()>>>;
static PENDING: LazyLock<Mutex<Pending>> = LazyLock::new(Default::default);

pub(super) async fn join(connection: i32, viewer: i32, q: &super::Request) -> Option<OwnedMutexGuard<()>> {
    let id: [u8; 32] = Sha256::digest(serde_json::to_vec(&(connection, viewer, q)).ok()?).into();
    let gate = {
        let mut pending = PENDING.lock().ok()?;
        pending.retain(|_, value| value.strong_count() > 0);
        if let Some(gate) = pending.get(&id).and_then(Weak::upgrade) { gate } else {
            if pending.len() >= 128 { return None }
            let gate = Arc::new(Gate::new(()));
            pending.insert(id, Arc::downgrade(&gate));
            gate
        }
    };
    Some(gate.lock_owned().await)
}

pub(super) fn page_identity(value: &Value) -> Option<[u8; 32]> {
    let mut digest = Sha256::new();
    digest.update(value["uid_validity"].as_u64()?.to_be_bytes());
    for row in value["messages"].as_array()? {
        digest.update(serde_json::to_vec(&(&row["ref"], &row["seen"], &row["flagged"], &row["labels"])).ok()?);
    }
    Some(digest.finalize().into())
}

pub(super) struct Snapshot<'a> {
    key: &'a Encryption,
    connection: i32,
    digest: [u8; 32],
    mailbox: Option<[u8; 32]>,
    revision: Uuid,
    pub data: Option<Value>,
    age: i64,
}

impl<'a> Snapshot<'a> {
    pub async fn lookup(
        db: &mut PgConnection, state: &'a AppState, connection: i32, account: &Account,
        owner: Owner, kind: &str, query: &Value, mailbox: Option<&str>,
    ) -> Result<Self, ApiError> {
        let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
        let principal = match owner { Owner::User(id) => ("user", id), Owner::Agent(id) => ("agent", id) };
        let canonical = serde_json::to_vec(&(connection, principal, account.fingerprint, kind, query))
            .map_err(|_| ApiError::internal())?;
        let digest = key.authenticate(b"webmail-cache-v1:", &canonical);
        let mailbox = mailbox.map(|name| key.authenticate(b"webmail-folder-v1:", name.as_bytes()));
        let row = sqlx::query_as::<_, (Uuid, Option<String>, i64)>(
            "SELECT revision, payload, extract(epoch FROM clock_timestamp()-updated_at)::bigint
             FROM mail_cache_entries WHERE connection_id=$1 AND cache_key=$2",
        ).bind(connection).bind(digest.as_slice()).fetch_optional(&mut *db).await?;
        let (revision, data, age) = if let Some((revision, payload, age)) = row {
            let data = payload.and_then(|payload| key.decrypt(&payload).ok())
                .and_then(|plain| serde_json::from_str::<([u8; 32], Value)>(&plain).ok())
                .filter(|(scope, _)| scope == &digest).map(|(_, data)| data);
            (revision, data, age)
        } else {
            // Reserve a revision before provider I/O. Invalidating a connection
            // also deletes its unfinished reservations, fencing late responses.
            let revision = Uuid::new_v4();
            sqlx::query("INSERT INTO mail_cache_entries(id,connection_id,cache_key,kind,revision,mailbox_key)
                VALUES($1,$2,$3,$4,$1,$5) ON CONFLICT (connection_id,cache_key) DO NOTHING")
                .bind(revision).bind(connection).bind(digest.as_slice()).bind(kind)
                .bind(mailbox.as_ref().map(|m| m.as_slice()))
                .execute(&mut *db).await?;
            // Bound even failed, abandoned and adversarially varied searches.
            sqlx::query("DELETE FROM mail_cache_entries WHERE id IN
                (SELECT id FROM mail_cache_entries WHERE connection_id=$1
                 ORDER BY updated_at DESC, id DESC OFFSET 64)")
                .bind(connection).execute(&mut *db).await?;
            (revision, None, 0)
        };
        Ok(Self { key, connection, digest, mailbox, revision, data, age })
    }

    // Two tabs may renew the same snapshot independently. Bind a check to
    // the content, not the database revision used for write fencing.
    pub fn checkpoint(&self, epoch: Uuid, page: &Value) -> Option<String> {
        let mut hash = Sha256::new();
        hash.update(self.digest);
        hash.update(epoch.as_bytes());
        hash.update(page_identity(page)?);
        Some(format!("{:x}", hash.finalize()))
    }

    pub fn fresh(&self, seconds: i64) -> bool {
        self.data.is_some() && (0..seconds).contains(&self.age)
    }

    pub async fn publish(&self, db: &mut PgConnection, value: &Value) -> Result<bool, ApiError> {
        let plain = serde_json::to_string(&(self.digest, value)).map_err(|_| ApiError::internal())?;
        let payload = (plain.len() <= 1024 * 1024).then(|| self.key.encrypt(&plain));
        let result = sqlx::query("UPDATE mail_cache_entries SET payload=$4,updated_at=clock_timestamp(),revision=$5
            WHERE connection_id=$1 AND cache_key=$2 AND revision=$3")
            .bind(self.connection).bind(self.digest.as_slice()).bind(self.revision)
            .bind(payload).bind(Uuid::new_v4()).execute(db).await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn changed(&self, db: &mut PgConnection) -> Result<(), sqlx::Error> {
        // A new generation or changed membership invalidates search results,
        // cached bodies and cursors for this folder, not other folders.
        sqlx::query("DELETE FROM mail_cache_entries WHERE id IN (
            SELECT id FROM mail_cache_entries WHERE connection_id=$1 AND cache_key<>$2
            AND (kind='counts' OR mailbox_key=$3) ORDER BY id FOR UPDATE SKIP LOCKED)")
            .bind(self.connection).bind(self.digest.as_slice()).bind(self.mailbox.as_ref().map(|m| m.as_slice()))
            .execute(&mut *db).await?;
        notify(db, self.connection).await
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Folder {
    pub name: String,
    pub delimiter: Option<String>,
    pub selectable: bool,
    pub role: Option<String>,
}

pub(super) async fn folders(account: &Account) -> Result<Vec<Folder>, ApiError> {
    Ok(account.folders().await?.into_iter().map(|f| Folder {
        name: f.name, delimiter: f.delimiter, selectable: f.selectable, role: f.role.map(str::to_owned),
    }).collect())
}

pub(super) async fn notify(db: &mut PgConnection, id: i32) -> Result<(), sqlx::Error> {
    crate::core::websocket::notify(db, "mail.invalidate", None, Value::from(id)).await
}

pub(in crate::bridge::mail) async fn invalidate(db: &mut PgConnection, id: i32, tree: bool) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM mail_cache_entries WHERE connection_id=$1 AND ($2 OR kind <> 'folders')")
        .bind(id).bind(tree).execute(&mut *db).await?;
    notify(db, id).await
}

pub(super) async fn expire(db: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM mail_cache_entries WHERE id IN
        (SELECT id FROM mail_cache_entries WHERE updated_at < now() - interval '24 hours'
         ORDER BY updated_at LIMIT 500 FOR UPDATE SKIP LOCKED)")
        .execute(db).await?;
    Ok(())
}
