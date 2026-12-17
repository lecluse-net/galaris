//! File Share owns the durable directory frontier. Dream leases one page.
//! No catalogue transaction or connection lock spans a provider request.
use super::super::{browser, connected};
use super::{Scope, Uuid, Value, events, json, projection::invalid, repair};
use crate::core::params::crypto::Encryption;
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, types::Json};

const PAGE_SIZE: usize = 500;
const MAX_FRONTIER: usize = 4096;

#[derive(sqlx::FromRow)]
pub(crate) struct FileTraversal {
    pub(crate) id: Uuid,
    #[sqlx(flatten)]
    scope: Scope,
    root_uri: String,
    frontier: Json<Vec<Value>>,
    pub(crate) scanned: i32,
    max_entries: i32,
    max_depth: i32,
    queued: bool,
    #[sqlx(skip)]
    page: Option<Page>,
}

struct Page {
    entries: Vec<Value>,
    next: Option<String>,
}

impl FileTraversal {
    pub(crate) async fn next(db: &mut PgConnection) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id,agent_id,coalesce(connection_id,0) AS connection_id,binding_stamp AS stamp,
                runtime,statement_timestamp() AS started_at,split_part(root_uri,'://',1) AS scheme,
                root_uri,CASE WHEN jsonb_typeof(frontier)='array' THEN frontier ELSE '[]' END AS frontier,
                scanned,max_entries,max_depth,status='queued' AS queued
             FROM file_index_runs WHERE runtime='internal' AND status IN ('queued','running','retry')
               AND next_attempt_at<=statement_timestamp()
             ORDER BY updated_at,id LIMIT 1 FOR UPDATE SKIP LOCKED",
        )
        .fetch_optional(db)
        .await
    }

    pub(crate) fn frame(&self) -> &Value {
        self.frontier.first().unwrap_or(&Value::Null)
    }

    fn parent(&self) -> Option<String> {
        let frame = self.frontier.first()?;
        let uri = frame["uri"].as_str()?;
        let depth = frame["depth"].as_i64()?;
        let root = directory(&self.root_uri);
        let parent = directory(uri);
        let relative = parent.strip_prefix(&root)?;
        if self.scanned >= self.max_entries
            || depth < 0
            || depth > i64::from(self.max_depth)
            || relative.matches('/').count() != depth as usize
            || parent.contains("%2F")
            || parent.contains("%2f")
            || self.scope.canonical(&parent).ok()? != parent
        {
            return None;
        }
        Some(parent)
    }

    // Use browser routing for every member, including mixed file/messaging services.
    async fn authorized(
        &self,
        db: &mut PgConnection,
        members: &[String],
    ) -> Result<bool, sqlx::Error> {
        let scope = &self.scope;
        sqlx::query_scalar(concat!(
            include_str!("../live_bindings.sql"),
            "SELECT EXISTS(SELECT FROM live_bindings b JOIN agents a ON a.id=b.agent_id
             WHERE b.connection_id=$2 AND b.binding_stamp=$3 AND b.indexing_mode='recursive'
               AND a.deleted_at IS NULL)
             AND NOT EXISTS(SELECT FROM (SELECT unnest($4::text[]) AS uri,$5::text AS scheme) source
             WHERE NOT EXISTS(SELECT FROM (",
            include_str!("../connected_binding.sql"),
            ") route WHERE route.connection_id=$2 AND route.stamp=$3))"
        ))
        .bind(scope.agent_id)
        .bind(scope.connection_id)
        .bind(&scope.stamp)
        .bind(members)
        .bind(&scope.scheme)
        .fetch_one(db)
        .await
    }

    fn record(&self, batch: &mut events::Batch, kind: &'static str) {
        let scope = &self.scope;
        batch.record_index(
            kind,
            self.id,
            self.id,
            scope.agent_id,
            scope.connection_id,
            &scope.stamp,
        );
    }

    pub(crate) async fn eligible(&self, db: &mut PgConnection) -> Result<bool, sqlx::Error> {
        if let Some(parent) = self.parent()
            && self.authorized(db, &[parent]).await?
        {
            return Ok(true);
        }
        self.exclude(db).await?;
        Ok(false)
    }

    async fn exclude(&self, db: &mut PgConnection) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE file_index_runs SET status='excluded',updated_at=clock_timestamp()
            WHERE id=$1 AND status IN ('queued','running','retry')",
        )
        .bind(self.id)
        .execute(db)
        .await?;
        Ok(())
    }

    pub(crate) async fn start(
        &self,
        db: &mut PgConnection,
        batch: &mut events::Batch,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE file_index_runs SET status='running',updated_at=clock_timestamp() WHERE id=$1",
        )
        .bind(self.id)
        .execute(db)
        .await?;
        if self.queued {
            self.record(batch, events::INDEX_STARTED);
        }
        Ok(())
    }

    pub(crate) async fn prepare(
        &mut self,
        pool: &PgPool,
        key: Option<&Encryption>,
    ) -> Result<(), sqlx::Error> {
        let parent = self.parent().ok_or_else(invalid)?;
        let scope = &self.scope;
        let mut tx = pool.begin().await?;
        // Resolve credentials and the binding proof from one short snapshot.
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await?;
        if !self
            .authorized(&mut tx, std::slice::from_ref(&parent))
            .await?
        {
            return Ok(());
        }
        let client = connected::account(
            &mut tx,
            scope.agent_id,
            scope.connection_id,
            &scope.scheme,
            key,
        )
        .await?
        .ok_or_else(invalid)?;
        tx.commit().await?;
        let path = parent.split_once("://").ok_or_else(invalid)?.1;
        let children = client
            .browse(path, true)
            .await
            .map_err(|_| sqlx::Error::RowNotFound)?;
        let mut hash = Sha256::new();
        for entry in &children {
            hash.update(
                json!([
                    entry.path,
                    entry.directory,
                    entry.etag,
                    entry.modified,
                    entry.size,
                    entry.mime
                ])
                .to_string(),
            );
        }
        let fingerprint = hex::encode(hash.finalize());
        let offset = page_offset(&self.frame()["cursor"], &fingerprint, children.len())?;
        let limit = PAGE_SIZE.min((self.max_entries - self.scanned).max(0) as usize);
        let end = children.len().min(offset + limit);
        let mut entries = Vec::with_capacity(end - offset);
        for child in &children[offset..end] {
            let item = browser::connected_descriptor(&scope.scheme, child);
            let uri = item["uri"].as_str().ok_or_else(invalid)?;
            let name = uri
                .strip_prefix(&parent)
                .ok_or_else(invalid)?
                .trim_end_matches('/');
            if name.is_empty() || name.contains('/') || scope.canonical(uri)? != uri {
                return Err(invalid());
            }
            entries.push(item);
        }
        self.page = Some(Page {
            entries,
            next: (end < children.len()).then(|| format!("{fingerprint}:{end}")),
        });
        Ok(())
    }

    // Cancellation and a replacement connection both supersede an in-flight read.
    async fn current(&self, db: &mut PgConnection, deferring: bool) -> Result<bool, sqlx::Error> {
        let active = sqlx::query(
            "SELECT id FROM file_index_runs WHERE id=$1
            AND (status='running' OR ($4 AND status='retry'))
            AND scanned=$2 AND frontier->0=$3 FOR UPDATE",
        )
        .bind(self.id)
        .bind(self.scanned)
        .bind(self.frame())
        .bind(deferring)
        .fetch_optional(&mut *db)
        .await?;
        if active.is_none() {
            return Ok(false);
        }
        // Stabilize the active account and its parameters through the commit.
        // A new connection parameter must reference the locked connection.
        sqlx::query(
            "SELECT c.id FROM connections c JOIN services s ON s.id=c.service_id
            JOIN agents a ON a.id=c.agent_id WHERE c.id=$1 AND c.agent_id=$2
            FOR UPDATE OF c FOR SHARE OF s,a",
        )
        .bind(self.scope.connection_id)
        .bind(self.scope.agent_id)
        .execute(&mut *db)
        .await?;
        sqlx::query("SELECT param_name FROM connection_params WHERE connection_id=$1 FOR SHARE")
            .bind(self.scope.connection_id)
            .execute(&mut *db)
            .await?;
        if !self.scope.lock(db).await?
            || !self
                .authorized(db, &[self.parent().ok_or_else(invalid)?])
                .await?
        {
            self.exclude(db).await?;
            return Ok(false);
        }
        Ok(true)
    }

    pub(crate) async fn defer(
        &self,
        db: &mut PgConnection,
        batch: &mut events::Batch,
        attempts: i32,
        available: DateTime<Utc>,
        exhausted: bool,
    ) -> Result<(), sqlx::Error> {
        if !self.current(db, true).await? {
            return Ok(());
        }
        sqlx::query("UPDATE file_index_runs SET status=$2,attempts=$3,next_attempt_at=$4,
            updated_at=clock_timestamp(),error_type=CASE WHEN $2='error' THEN 'DreamAttemptsExhausted'
              WHEN error_type IN ('DepthLimit','FrontierLimit') THEN error_type ELSE 'PageUnavailable' END
            WHERE id=$1")
            .bind(self.id).bind(if exhausted {"error"} else {"retry"})
            .bind(attempts).bind(available).execute(db).await?;
        if exhausted {
            self.record(batch, events::INDEX_FAILED);
        }
        Ok(())
    }

    pub(crate) async fn apply(
        &self,
        db: &mut PgConnection,
        batch: &mut events::Batch,
        receipt: Uuid,
    ) -> Result<i32, sqlx::Error> {
        if !self.current(db, false).await? {
            return Ok(0);
        }
        let Some(page) = &self.page else {
            self.exclude(db).await?;
            return Ok(0);
        };
        let members = page
            .entries
            .iter()
            .map(|e| e["uri"].as_str().map(str::to_owned).ok_or_else(invalid))
            .collect::<Result<Vec<_>, _>>()?;
        if !self.authorized(db, &members).await? {
            self.exclude(db).await?;
            return Ok(0);
        }
        let action = repair::Action::Listing {
            parent: self.parent().ok_or_else(invalid)?,
            entries: page.entries.clone(),
            recursive: false,
            complete: page.next.is_none(),
        };
        let facts = repair::apply(db, &self.scope, action).await?;
        facts.record(batch, receipt, &self.scope);
        let (frontier, limit) = self.advance(page)?;
        let count = page.entries.len() as i32;
        let status: String = sqlx::query_scalar(
            "UPDATE file_index_runs SET frontier=$2,scanned=scanned+$3,
                directories=directories+$4,attempts=0,updated_at=clock_timestamp(),
                next_attempt_at=clock_timestamp(),
                error_type=coalesce($5,CASE WHEN error_type IN ('DepthLimit','FrontierLimit') THEN error_type END),
                status=CASE WHEN jsonb_array_length($2)>0 AND scanned+$3<max_entries THEN 'running'
                     WHEN $5 IS NOT NULL OR error_type IN ('DepthLimit','FrontierLimit') THEN 'partial'
                     ELSE 'success' END WHERE id=$1 RETURNING status")
            .bind(self.id).bind(Json(frontier)).bind(count).bind(i32::from(page.next.is_none()))
            .bind(limit).fetch_one(db).await?;
        if status == "success" {
            self.record(batch, events::INDEX_COMPLETED);
        }
        Ok(count)
    }

    fn advance(&self, page: &Page) -> Result<(Vec<Value>, Option<&'static str>), sqlx::Error> {
        let mut frontier = self.frontier.0.clone();
        let depth = self.frame()["depth"].as_i64().ok_or_else(invalid)?;
        let mut limit = None;
        if let Some(cursor) = &page.next {
            frontier[0]["cursor"] = json!(cursor);
            frontier[0]
                .as_object_mut()
                .ok_or_else(invalid)?
                .remove("_dream_identity");
        } else {
            frontier.remove(0);
        }
        for item in &page.entries {
            if item["is_collection"] == true {
                if depth >= i64::from(self.max_depth) {
                    limit = Some("DepthLimit");
                } else if frontier.len() >= MAX_FRONTIER {
                    limit = Some("FrontierLimit");
                } else if !frontier.iter().any(|f| f["uri"] == item["uri"]) {
                    frontier.push(json!({"uri":item["uri"], "cursor":null, "depth":depth+1}));
                }
            }
        }
        if !frontier.is_empty() && self.scanned + page.entries.len() as i32 >= self.max_entries {
            limit = Some("EntryLimit");
        }
        Ok((frontier, limit))
    }
}

fn page_offset(cursor: &Value, fingerprint: &str, size: usize) -> Result<usize, sqlx::Error> {
    if cursor.is_null() {
        return Ok(0);
    }
    let (prior, offset) = cursor
        .as_str()
        .and_then(|s| s.split_once(':'))
        .ok_or_else(invalid)?;
    let offset = offset.parse::<usize>().map_err(|_| invalid())?;
    if prior != fingerprint || offset >= size || offset == 0 || !offset.is_multiple_of(PAGE_SIZE) {
        return Err(invalid());
    }
    Ok(offset)
}

#[test]
fn event_launch_cursor_cannot_skip_children_after_a_directory_change() {
    let cursor = json!("original:500");
    assert_eq!(page_offset(&cursor, "original", 501).unwrap(), 500);
    assert!(page_offset(&cursor, "replaced", 501).is_err());
    assert!(page_offset(&cursor, "original", 500).is_err());
    assert!(page_offset(&json!("original:499"), "original", 501).is_err());
}

fn directory(uri: &str) -> String {
    if uri.ends_with('/') {
        uri.to_owned()
    } else {
        format!("{uri}/")
    }
}
