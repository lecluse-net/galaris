use crate::app::process::persistence::capabilities as statements;
use super::{ApiError, DbReply, PgConnection, PgPool, Reply, Request, Tx, Uuid, Value, unavailable};
use crate::{app::process::capabilities::CapabilityError, core::crypto::Encryption};

#[derive(serde::Serialize)]
pub struct EngineReference {
    pub id: i32,
    pub code: String,
    pub label: String,
}

pub enum Catalogue<'a> {
    Cached(&'a PgPool),
    Snapshot(&'a mut PgConnection),
    Assigned(&'a mut PgConnection, Vec<i32>, bool),
}
pub static LIST: Request<
    for<'a> fn((Catalogue<'a>, &'a [&'a str])) -> DbReply<'a, Vec<EngineReference>>,
> = Request::new("process.engine_list_requested");
pub static ID: Request<
    for<'a> fn((&'a mut PgConnection, &'a str)) -> DbReply<'a, Option<i32>>,
> = Request::new("process.engine_id_requested");
pub static CODE: Request<
    for<'a> fn((&'a mut PgConnection, i32)) -> DbReply<'a, Option<String>>,
> = Request::new("process.engine_code_requested");
pub static STAMP: Request<
    for<'a> fn((&'a mut PgConnection, &'a str)) -> DbReply<'a, Option<(i32, String)>>,
> = Request::new("process.engine_version_requested");
pub static AUTOMATIC: Request<
    for<'a> fn((&'a mut PgConnection, i32)) -> DbReply<'a, bool>,
> = Request::new("process.automatic_launch_access_requested");
pub static SCOPE: Request<
    for<'a, 't> fn((&'a mut Tx<'t>, i32)) -> Reply<'a, Result<Option<Vec<i32>>, CapabilityError>>,
> = Request::new("process.resource_scope_requested");
pub static RECONCILE: Request<
    for<'a> fn((&'a mut PgConnection, Option<&'a Encryption>, Uuid, i32, Value, bool))
        -> Reply<'a, Result<(), ApiError>>,
> = Request::new("process.dispatch_reconciliation_requested");

pub async fn lock_by_code(db: &mut PgConnection, code: &str) -> Result<Option<i32>, sqlx::Error> {
    ID.emit((db, code)).await.map_err(unavailable)?
}
pub async fn lock_code(db: &mut PgConnection, id: i32) -> Result<Option<String>, sqlx::Error> {
    CODE.emit((db, id)).await.map_err(unavailable)?
}
pub async fn lock_stamp(db: &mut PgConnection, code: &str) -> Result<Option<(i32, String)>, sqlx::Error> {
    STAMP.emit((db, code)).await.map_err(unavailable)?
}
pub async fn references(pool: &PgPool, codes: &[&str]) -> Result<Vec<EngineReference>, sqlx::Error> {
    LIST.emit((Catalogue::Cached(pool), codes)).await.map_err(unavailable)?
}
pub async fn references_in(db: &mut PgConnection, codes: &[&str]) -> Result<Vec<EngineReference>, sqlx::Error> {
    LIST.emit((Catalogue::Snapshot(db), codes)).await.map_err(unavailable)?
}

pub async fn catalogue(db: &mut PgConnection, lock: bool) -> Result<Value, sqlx::Error> {
    // Existing definitions may name engines outside the creation picker.
    let ids = sqlx::query_scalar(statements::CATALOGUE_SELECT_DEFINITIONS)
        .fetch_all(&mut *db).await?;
    let source = Catalogue::Assigned(db, ids, lock);
    let engines = LIST.emit((source, &[] as &[&str])).await.map_err(unavailable)??;
    Ok(Value::Object(engines.into_iter().map(|engine| {
        (engine.id.to_string(), serde_json::json!({"code":engine.code,"label":engine.label}))
    }).collect()))
}
