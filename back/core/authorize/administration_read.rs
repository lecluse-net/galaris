//! Read models for the Authorization administration screens.

use galaris_database::{Error, PgConnection, query_scalar};
use serde_json::Value;

pub const PRIVILEGE_CATALOGUE: &[&str] = &[
    "READ_PRIVILEGE",
    "MANAGE_PRIVILEGE",
    "READ_ROLE",
    "MANAGE_ROLE",
];
pub const ROLES: &[&str] = &["READ_ROLE", "MANAGE_ROLE"];
pub const ASSIGNMENTS: &[&str] = &["READ_ASSIGNMENT", "MANAGE_ASSIGNMENT"];
pub const ASSIGNMENT_USERS: &[&str] = &["MANAGE_ASSIGNMENT"];

pub async fn privileges(db: &mut PgConnection) -> Result<Value, Error> {
    query_scalar(
        "SELECT COALESCE(jsonb_agg(jsonb_build_object('id',p.id,'code',p.code,
        'display_name',p.display_name,'privilege_list_id',p.privilege_list_id) ORDER BY p.id),
        '[]'::jsonb) FROM public.privileges p",
    )
    .fetch_one(db)
    .await
}

pub async fn privilege_lists(db: &mut PgConnection) -> Result<Value, Error> {
    query_scalar("SELECT COALESCE(jsonb_agg(jsonb_build_object('id',list.id,'display_name',list.display_name,
        'translation_key',list.translation_key,'privileges',grouped.privileges)
        ORDER BY list.display_name,list.id), '[]'::jsonb)
        FROM public.privilege_lists list
        CROSS JOIN LATERAL (SELECT COALESCE(jsonb_agg(jsonb_build_object('id',p.id,'code',p.code,
            'display_name',p.display_name,'privilege_list_id',p.privilege_list_id) ORDER BY p.id),
            '[]'::jsonb) AS privileges FROM public.privileges p WHERE p.privilege_list_id=list.id) grouped")
        .fetch_one(db).await
}

pub async fn role_options(db: &mut PgConnection) -> Result<Value, Error> {
    query_scalar("SELECT COALESCE(jsonb_agg(jsonb_build_object('id',id,'code',code,'display_name',display_name)
        ORDER BY code), '[]'::jsonb) FROM public.roles").fetch_one(db).await
}

// Select only the public fields, even if a future role record carries more
// state. Empty grants are represented as [], not as null or inherited rights.
macro_rules! roles {
    ($where:literal, $select:literal) => {
        concat!(
            "SELECT ", $select, " FROM (
                SELECT r.id, jsonb_build_object('id',r.id,'code',r.code,'display_name',r.display_name,
                    'privileges',grants.privileges) AS value FROM public.roles r
                CROSS JOIN LATERAL (SELECT COALESCE(jsonb_agg(jsonb_build_object('id',p.id,'code',p.code,
                    'display_name',p.display_name,'privilege_list_id',p.privilege_list_id) ORDER BY p.id),
                    '[]'::jsonb) AS privileges FROM public.role_privileges rp
                    JOIN public.privileges p ON p.id=rp.privilege_id WHERE rp.role_id=r.id) grants ",
                $where, ") AS projection"
        )
    };
}

pub async fn all_roles(db: &mut PgConnection) -> Result<Value, Error> {
    query_scalar(roles!(
        "",
        "COALESCE(jsonb_agg(value ORDER BY id), '[]'::jsonb)"
    ))
    .fetch_one(db)
    .await
}

pub async fn role(db: &mut PgConnection, id: i32) -> Result<Option<Value>, Error> {
    query_scalar(roles!("WHERE r.id=$1", "value"))
        .bind(id)
        .fetch_optional(db)
        .await
}
