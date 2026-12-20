//! Shared display definitions only. Role links, assignments and access
//! decisions are always read from the caller's database snapshot.
use std::{collections::BTreeMap, sync::Arc};

use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use sqlx::{PgExecutor, PgPool, types::Json as SqlJson};

use super::{Privilege, Role, RoleWithPrivileges};
use crate::core::store::Store;

const MAX_PRIVILEGES: usize = 2048;
const MAX_LISTS: usize = 512;
static DEFINITIONS: Store<(), Definitions> = Store::new(
    &["privileges", "privilege_lists"],
    1,
    1024 * 1024,
    |_, definitions| definitions.bytes(),
);
static ROLES: Store<(), Vec<Role>> = Store::new(&["roles"], 1, 512 * 1024, |_, roles| {
    if roles.len() > 1024 {
        return usize::MAX;
    }
    let bytes =
        size_of::<Vec<Role>>().saturating_add(roles.capacity().saturating_mul(size_of::<Role>()));
    roles.iter().fold(bytes, |sum, role| {
        sum.saturating_add(role.code.capacity())
            .saturating_add(role.display_name.as_ref().map_or(0, String::capacity))
    })
});

#[derive(Deserialize, Serialize)]
struct Label {
    id: i32,
    display_name: String,
    translation_key: Option<String>,
}

pub(super) struct Definitions {
    pub(super) privileges: Arc<[Privilege]>,
    labels: Vec<Label>,
}

#[derive(Serialize)]
pub(super) struct List<'a> {
    #[serde(flatten)]
    label: &'a Label,
    privileges: Vec<&'a Privilege>,
}

impl Definitions {
    fn bytes(&self) -> usize {
        let bytes = size_of::<Self>()
            .saturating_add(size_of_val(&*self.privileges))
            .saturating_add(2 * size_of::<usize>())
            .saturating_add(self.labels.capacity().saturating_mul(size_of::<Label>()));
        let bytes = self.privileges.iter().fold(bytes, |sum, privilege| {
            sum.saturating_add(privilege.code.capacity())
                .saturating_add(privilege.display_name.as_ref().map_or(0, String::capacity))
        });
        self.labels.iter().fold(bytes, |sum, label| {
            sum.saturating_add(label.display_name.capacity())
                .saturating_add(label.translation_key.as_ref().map_or(0, String::capacity))
        })
    }

    /// Only the grouped view orders privileges by ID. Keep the flat
    /// catalogue in the database's original scan order.
    pub(super) fn lists(&self) -> Vec<List<'_>> {
        let mut grouped = BTreeMap::<i32, Vec<&Privilege>>::new();
        for privilege in self.privileges.iter() {
            if let Some(id) = privilege.privilege_list_id {
                grouped.entry(id).or_default().push(privilege);
            }
        }
        for privileges in grouped.values_mut() {
            privileges.sort_unstable_by_key(|privilege| privilege.id);
        }
        self.labels
            .iter()
            .map(|label| List {
                label,
                privileges: grouped.remove(&label.id).unwrap_or_default(),
            })
            .collect()
    }
}

pub(super) async fn definitions(pool: &PgPool) -> Result<Option<Arc<Definitions>>, sqlx::Error> {
    // Both endpoints historically return the full catalogue. Bound the shared
    // projection, falling back to just the requested SQL view on a large site.
    DEFINITIONS
        .get_optional(pool, (), || async {
            let (SqlJson(privileges), SqlJson(labels)) =
                sqlx::query_as::<_, (SqlJson<Vec<Privilege>>, SqlJson<Vec<Label>>)>(
                    "SELECT
                coalesce((SELECT json_agg(p) FROM (
                    SELECT id,code,display_name,privilege_list_id FROM public.privileges LIMIT $1
                ) p),'[]'::json) AS privileges,
                coalesce((SELECT json_agg(l ORDER BY l.display_name) FROM (
                    SELECT id,display_name,translation_key FROM public.privilege_lists LIMIT $2
                ) l),'[]'::json) AS labels",
                )
                .bind(MAX_PRIVILEGES as i64 + 1)
                .bind(MAX_LISTS as i64 + 1)
                .fetch_one(pool)
                .await?;
            Ok(
                (privileges.len() <= MAX_PRIVILEGES && labels.len() <= MAX_LISTS).then(|| {
                    Definitions {
                        privileges: privileges.into(),
                        labels,
                    }
                }),
            )
        })
        .await
}

pub(super) async fn privileges(pool: &PgPool) -> Result<Arc<[Privilege]>, sqlx::Error> {
    if let Some(data) = definitions(pool).await? {
        return Ok(Arc::clone(&data.privileges));
    }
    let rows = sqlx::query_as::<_, Privilege>(
        "SELECT id,code,display_name,privilege_list_id FROM public.privileges",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into())
}

pub(super) async fn roles(pool: &PgPool) -> Result<Arc<Vec<Role>>, sqlx::Error> {
    ROLES
        .get_or_try_init(pool, (), || {
            sqlx::query_as("SELECT id,code,display_name FROM public.roles ORDER BY code")
                .fetch_all(pool)
        })
        .await
}

/// Read labels and links in one live snapshot. Retain the two original scans
/// and their order, including roles with no grants. Only role details sort
/// privileges by ID.
pub(super) async fn roles_with_privileges(
    pool: &PgPool,
) -> Result<Vec<RoleWithPrivileges>, sqlx::Error> {
    type Row = (Option<i32>, i32, String, Option<String>, Option<i32>);
    let mut rows = sqlx::query_as::<_, Row>(
        "SELECT NULL::integer,id,code,display_name,NULL::integer FROM public.roles
         UNION ALL
         SELECT rp.role_id,p.id,p.code,p.display_name,p.privilege_list_id
         FROM public.role_privileges rp JOIN public.privileges p ON p.id=rp.privilege_id",
    )
    .fetch(pool);
    let mut roles = Vec::new();
    let mut links = BTreeMap::<i32, Vec<Privilege>>::new();
    while let Some((role, id, code, display_name, privilege_list_id)) = rows.try_next().await? {
        if let Some(role) = role {
            links.entry(role).or_default().push(Privilege {
                id,
                code,
                display_name,
                privilege_list_id,
            });
        } else {
            roles.push(Role {
                id,
                code,
                display_name,
            });
        }
    }
    Ok(roles
        .into_iter()
        .map(|role| RoleWithPrivileges {
            privileges: links.remove(&role.id).unwrap_or_default(),
            role,
        })
        .collect())
}

pub(super) async fn role_with_privileges(
    db: impl PgExecutor<'_>,
    role: i32,
) -> Result<Option<RoleWithPrivileges>, sqlx::Error> {
    sqlx::query_as(
        "SELECT r.id,r.code,r.display_name,coalesce((
             SELECT json_agg(p ORDER BY p.id) FROM public.role_privileges rp
             JOIN public.privileges p ON p.id=rp.privilege_id WHERE rp.role_id=r.id
         ),'[]'::json) AS privileges
         FROM public.roles r WHERE r.id=$1",
    )
    .bind(role)
    .fetch_optional(db)
    .await
}
