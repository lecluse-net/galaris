//! Document projections for File Share. Only immutable statements are shared.
//! Folder navigation selects a single actor. Data management combines the
//! human and their managed agents, unlike the agent-only Text detail view.
use super::live_acl;
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgConnection;
use std::sync::LazyLock;
use uuid::Uuid;

pub(crate) struct Viewer {
    pub user: i32,
    pub agent: i32,
    pub global: bool,
    pub management: bool,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Page<'a> {
    pub after: Option<Uuid>,
    pub query: &'a str,
    pub offset: i64,
    pub fetch: i64,
}

#[derive(sqlx::FromRow)]
pub(crate) struct Doc {
    requested: Uuid,
    human_read: bool,
    agent_ids: Vec<i32>,
    pub id: Uuid,
    pub title: String,
    pub format: String,
    pub format_version: i32,
    pub media_type: String,
    pub revision: i32,
    pub lock_version: i32,
    pub size_bytes: i64,
    pub content_hash: String,
    pub updated_at: Option<DateTime<Utc>>,
    pub temporal: Option<Value>,
    pub deletion_protected: bool,
    pub content_profile_version: Option<i32>,
    pub folder: Option<String>,
    pub goal: Option<String>,
    pub attachments: Option<Value>,
    pub can_write: bool,
    pub can_manage_owner: bool,
    pub file_id: Option<Uuid>,
    pub content: Option<String>,
    pub provider_code: String,
    pub resource_id: Option<String>,
    pub sources: Vec<String>,
}

#[derive(sqlx::FromRow)]
pub(crate) struct Attachment {
    pub id: Uuid,
    pub uri: String,
    pub name: String,
    pub media_type: String,
    pub size_bytes: Option<i32>,
    pub sha256: Option<String>,
    pub file_id: Option<Uuid>,
}

static NAVIGATION: LazyLock<String> = LazyLock::new(|| {
    let scope = include_str!("folder_collections.sql")
        .split_once("), branch AS (")
        .expect("folder visibility")
        .0;
    format!("{scope}{}", include_str!("file_browser/navigation.sql"))
        .replace("/* catalogue rights */", &live_acl::catalogue_rights())
        .replace("/* browser rights */", ", NOT candidate.read_only AND acl.can_write AS can_write")
        .replace("/* include unfiled */", "true OR")
        .replace(
            "/* attachment actor */",
            &live_acl::agent_graph_references_sql().replace("$1", "$10"),
        )
});

fn resource_query(selection: &str) -> String {
    include_str!("file_browser/resources.sql")
        .replace("/* live access */", &live_acl::candidate_rights_subquery())
        .replace("/* selected ids */", selection)
}

static RESOURCES: LazyLock<String> = LazyLock::new(|| resource_query(""));
static SELECTED: LazyLock<String> = LazyLock::new(||
    resource_query("AND d.id=coalesce(target.alias_id,target.requested)"));

#[cfg(target_os = "linux")]
pub(crate) async fn lock_file(
    db: &mut PgConnection,
    document: Uuid,
    file: Uuid,
    attachment: bool,
) -> Result<Option<(i64, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT f.size_bytes,f.sha256 FROM public.files f WHERE f.id=$1 AND f.backend='disk'
         AND f.deleted_at IS NULL AND f.purged_at IS NULL AND f.storage_key=$2 AND
         (CASE WHEN $3 THEN EXISTS(SELECT FROM public.document_attachments a
              WHERE a.document_id=$4 AND a.id=f.id AND a.active)
          ELSE EXISTS(SELECT FROM public.documents d
              WHERE d.id=$4 AND d.file_id=f.id AND d.deleted_at IS NULL) END)
         FOR SHARE OF f",
    )
    .bind(file)
    .bind(crate::core::storage::file_key(file))
    .bind(attachment)
    .bind(document)
    .fetch_optional(db)
    .await
}

impl Viewer {
    pub(crate) async fn folders(
        &self,
        db: &mut PgConnection,
        id: Option<Uuid>,
        navigation: bool,
        page: Page<'_>,
    ) -> Result<Option<(Value, Value, Value)>, sqlx::Error> {
        sqlx::query_as(NAVIGATION.as_str())
            .bind(id)
            .bind(self.user)
            .bind((!self.management).then_some(self.agent))
            .bind(false)
            .bind(self.global)
            .bind(false)
            .bind(navigation)
            .bind(page.query)
            .bind(page.offset)
            .bind(self.agent)
            .bind(page.fetch)
            .fetch_optional(db)
            .await
    }

    pub(crate) async fn one(
        &self,
        db: &mut PgConnection,
        id: Uuid,
        data: bool,
        body: bool,
    ) -> Result<Option<Doc>, sqlx::Error> {
        // Only exact document:// reads follow a legacy alias. The caller still
        // checks the privilege for the canonical format returned by this query.
        let page = Page { fetch: 1, ..Page::default() };
        Ok(self.resources(db, Some(&[id]), data, body, page, !data).await?.pop())
    }

    /// Do not redistribute a canonical Data URI's rights to a legacy
    /// document:// request. The requested scheme controls the actor scope.
    pub(crate) async fn many(
        &self,
        db: &mut PgConnection,
        ids: &[Uuid],
        data: bool,
    ) -> Result<Vec<(Uuid, Doc)>, sqlx::Error> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let page = Page { fetch: ids.len() as i64, ..Page::default() };
        Ok(self.resources(db, Some(ids), data, false, page, !data).await?
            .into_iter().map(|doc| (doc.requested, doc)).collect())
    }

    pub(crate) async fn documents(
        &self,
        db: &mut PgConnection,
        id: Option<Uuid>,
        data: bool,
        body: bool,
        page: Page<'_>,
    ) -> Result<Vec<Doc>, sqlx::Error> {
        self.resources(db, id.as_ref().map(std::slice::from_ref), data, body, page, false).await
    }

    async fn resources(
        &self,
        db: &mut PgConnection,
        ids: Option<&[Uuid]>,
        data: bool,
        body: bool,
        page: Page<'_>,
        resolve_alias: bool,
    ) -> Result<Vec<Doc>, sqlx::Error> {
        let managed = data && self.management;
        let query = if ids.is_some() { &SELECTED } else { &RESOURCES };
        sqlx::query_as(query.as_str())
            .bind(ids)
            .bind(self.user)
            .bind((!managed).then_some(self.agent))
            .bind(false)
            .bind(self.global)
            .bind(managed)
            .bind(body)
            .bind(page.query)
            .bind(data)
            .bind(page.after)
            .bind(page.offset)
            .bind(page.fetch)
            .bind(resolve_alias)
            .fetch_all(db)
            .await
    }

    pub(crate) async fn data_attachments(
        &self,
        db: &mut PgConnection,
        doc: &Doc,
        id: Option<Uuid>,
        page: Page<'_>,
    ) -> Result<Vec<Attachment>, sqlx::Error> {
        sqlx::query_as(
            "SELECT a.id,a.uri,coalesce(f.name,a.name) AS name,a.media_type,a.size_bytes,a.sha256,a.file_id
             FROM public.dataset_attachments a LEFT JOIN public.files f ON f.id=a.file_id
                AND a.uri='file://'||f.id AND f.deleted_at IS NULL AND f.purged_at IS NULL
             WHERE a.dataset_id=$1 AND a.deleted_at IS NULL AND ($2::uuid IS NULL OR a.id=$2)
               AND (a.file_id IS NULL OR EXISTS (SELECT FROM public.file_context_access r
                   WHERE r.file_id=a.file_id AND r.in_document AND (r.user_id=$6 OR r.agent_id=ANY($7))))
               AND ($3::uuid IS NULL OR a.id>$3) AND strpos(lower(coalesce(f.name,a.name)),lower($4))>0
             ORDER BY a.id LIMIT $5",
        )
        .bind(doc.id)
        .bind(id)
        .bind(page.after)
        .bind(page.query)
        .bind(page.fetch)
        .bind(doc.human_read.then_some(self.user))
        .bind(&doc.agent_ids)
        .fetch_all(db)
        .await
    }
}
