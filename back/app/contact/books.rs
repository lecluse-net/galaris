//! Personal contacts do not convey Messenger identity or Mail admission.
use super::{
    coordinates::Coordinates,
    mail_key,
    mcp::Tool,
    router::{Access, authorized},
};
use crate::{
    app::connection::resources::{Reader, require_address_book, unavailable},
    core::{
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/address-books/personal", get(personal))
        .route(
            "/api/address-books/{connection}/contacts",
            get(list).post(create),
        )
        .route(
            "/api/address-books/{connection}/contacts/{contact}",
            get(detail).put(update).delete(remove),
        )
}

#[derive(Deserialize)]
struct PersonalLookup {
    existing: Option<bool>,
}

async fn personal(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(lookup): Query<PersonalLookup>,
) -> Result<Json<Value>, ApiError> {
    if lookup.existing == Some(true) {
        let mut tx = authorized(&state, &actor, &headers, Access::Read).await?;
        let id: Option<i32> = sqlx::query_scalar(
            "SELECT c.id FROM public.connections c JOIN public.services s ON s.id=c.service_id
             WHERE c.user_id=$1 AND c.singleton_key=0 AND c.active
               AND s.code='contact' AND NOT s.can_disable",
        )
        .bind(actor.user.id)
        .fetch_optional(&mut *tx)
        .await?;
        return Ok(Json(json!({"connection_id":id})));
    }
    // A concurrent first open must observe the winner's singleton after waiting.
    let mut tx = authorized(&state, &actor, &headers, Access::Provision).await?;
    let (id, changed) =
        crate::app::connection::ensure_personal(&mut tx, actor.user.id, "contact").await?;
    if changed {
        crate::core::store::commit(tx, &state.pool, &["connections"]).await?;
    } else {
        tx.commit().await?;
    }
    Ok(Json(json!({"connection_id":id,"locator":id.to_string()})))
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Search {
    query: String,
    offset: i64,
    limit: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    display_name: String,
    email: Option<String>,
    coordinates: Option<Coordinates>,
    expected_revision: Option<i32>,
}

fn invalid() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Invalid address book request",
    )
}
fn conflict() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "Contact changed")
}

async fn access(
    db: &mut PgConnection,
    reader: Reader,
    book: i32,
    contact: Option<Uuid>,
    write: bool,
) -> Result<(), ApiError> {
    let mut keys = vec![("address_book", book.to_string())];
    if let Some(id) = contact {
        keys.push(("contact", id.to_string()));
    }
    require_address_book(db, reader, book, &keys, write).await
}

pub(super) async fn authorize_cards(
    db: &mut PgConnection,
    agent: i32,
    book: i32,
    card: Option<Uuid>,
    rows: &[&Value],
) -> Result<(), ApiError> {
    access(db, Reader::Agent(agent), book, card, false).await?;
    let ids = rows.iter().map(|row| {
        if row["connection_id"] != book { return Err(unavailable()) }
        let id: Uuid = serde_json::from_value(row["id"].clone()).map_err(|_| unavailable())?;
        if card.is_some_and(|expected| id != expected) { return Err(unavailable()) }
        Ok(id)
    }).collect::<Result<Vec<_>, _>>()?;
    let visible = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM address_book_contacts WHERE connection_id=$1 AND id=ANY($2) ORDER BY id FOR SHARE",
    ).bind(book).bind(&ids).fetch_all(db).await?;
    if visible.len() != ids.len() { return Err(unavailable()) }
    Ok(())
}

async fn read(
    db: &mut PgConnection,
    reader: Reader,
    book: i32,
    id: Option<Uuid>,
    q: Search,
) -> Result<Value, ApiError> {
    access(db, reader, book, id, false).await?;
    let limit = q.limit.unwrap_or(50);
    if limit < 1 || q.offset < 0 || q.query.contains('\0') {
        return Err(invalid());
    }
    let mut rows: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(c) FROM address_book_contacts c WHERE connection_id=$1
           AND ($2::uuid IS NULL OR id=$2)
           AND (display_name ILIKE $3 OR email ILIKE $3 OR coordinates::text ILIKE $3)
         ORDER BY display_name,id LIMIT $4 OFFSET $5",
    )
    .bind(book)
    .bind(id)
    .bind(format!("%{}%", q.query))
    .bind(limit)
    .bind(q.offset)
    .fetch_all(db)
    .await?;
    if id.is_some() {
        return rows.pop().ok_or_else(unavailable);
    }
    Ok(json!({"items":rows,"offset":q.offset,"limit":limit}))
}

async fn save(
    db: &mut PgConnection,
    reader: Reader,
    book: i32,
    id: Option<Uuid>,
    data: Input,
) -> Result<Value, ApiError> {
    access(db, reader, book, id, true).await?;
    let name = data.display_name.trim();
    if name.is_empty()
        || name.chars().count() > 500
        || name.contains('\0')
        || id.is_some() != data.expected_revision.is_some()
    {
        return Err(invalid());
    }
    let prior = if let Some(id) = id {
        Some(sqlx::query_as::<_,(Option<String>,sqlx::types::Json<Coordinates>,i32)>(
            "SELECT email,coordinates,revision FROM address_book_contacts WHERE id=$1 AND connection_id=$2 FOR UPDATE")
            .bind(id).bind(book).fetch_optional(&mut *db).await?.ok_or_else(unavailable)?)
    } else {
        None
    };
    if prior.as_ref().map(|p| p.2) != data.expected_revision {
        return Err(conflict());
    }
    let email = match data.email {
        Some(v) if v.trim().is_empty() => None,
        Some(v) => Some(mail_key::address_book_input(&v).ok_or_else(invalid)?),
        None => prior.as_ref().and_then(|p| p.0.clone()),
    };
    let mut coords = data
        .coordinates
        .or_else(|| prior.map(|p| p.1.0))
        .unwrap_or_default();
    if email.as_ref().is_some_and(|s| s.chars().count() > 320)
        || !coords.normalize_input(db).await?
        || (email.is_none() && coords.is_empty())
    {
        return Err(invalid());
    }
    // The write grant and connection are held until commit. Return the exact
    // stored revision from the mutation, including database defaults.
    let row = if let Some(id) = id {
        sqlx::query_scalar(
            "UPDATE address_book_contacts AS c SET display_name=$2,email=$3,coordinates=$4,
                    revision=revision+1 WHERE id=$1 RETURNING to_jsonb(c)",
        )
        .bind(id).bind(name).bind(email).bind(sqlx::types::Json(coords)).fetch_one(db).await?
    } else {
        sqlx::query_scalar(
            "INSERT INTO address_book_contacts AS c(id,connection_id,display_name,email,coordinates)
             VALUES($1,$2,$3,$4,$5) RETURNING to_jsonb(c)",
        )
        .bind(Uuid::new_v4()).bind(book).bind(name).bind(email)
        .bind(sqlx::types::Json(coords)).fetch_one(db).await?
    };
    Ok(row)
}

pub(super) async fn delegated(
    db: &mut PgConnection,
    agent: i32,
    tool: Tool,
    mut fields: Map<String, Value>,
) -> Result<Value, ApiError> {
    let reader = Reader::Agent(agent);
    let book = serde_json::from_value(
        fields
            .remove("address_book_connection_id")
            .ok_or_else(invalid)?,
    )
    .map_err(|_| invalid())?;
    let id = if matches!(tool, Tool::Get | Tool::Update) {
        Some(
            serde_json::from_value(fields.remove("contact_id").ok_or_else(invalid)?)
                .map_err(|_| invalid())?,
        )
    } else {
        None
    };
    if matches!(tool, Tool::List | Tool::Get) {
        read(
            db,
            reader,
            book,
            id,
            serde_json::from_value(Value::Object(fields)).map_err(|_| invalid())?,
        )
        .await
    } else {
        save(
            db,
            reader,
            book,
            id,
            serde_json::from_value(Value::Object(fields)).map_err(|_| invalid())?,
        )
        .await
    }
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(book): Path<i32>,
    Query(q): Query<Search>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = authorized(&state, &actor, &headers, Access::Read).await?;
    let page = read(&mut tx, Reader::User(actor.user.id), book, None, q).await?;
    tx.commit().await?;
    Ok(Json(page))
}

async fn detail(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((book, id)): Path<(i32, Uuid)>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = authorized(&state, &actor, &headers, Access::Read).await?;
    let row = read(
        &mut tx,
        Reader::User(actor.user.id),
        book,
        Some(id),
        Search::default(),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(row))
}

async fn create(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(book): Path<i32>,
    Json(data): Json<Input>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = authorized(&state, &actor, &headers, Access::Edit).await?;
    let row = save(&mut tx, Reader::User(actor.user.id), book, None, data).await?;
    tx.commit().await?;
    Ok(Json(row))
}

async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((book, id)): Path<(i32, Uuid)>,
    Json(data): Json<Input>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = authorized(&state, &actor, &headers, Access::Edit).await?;
    let row = save(&mut tx, Reader::User(actor.user.id), book, Some(id), data).await?;
    tx.commit().await?;
    Ok(Json(row))
}

/// A stale revision must preserve both the entry and its shares.
async fn remove_entry(
    db: &mut PgConnection,
    reader: Reader,
    book: i32,
    id: Uuid,
    revision: i32,
) -> Result<(), ApiError> {
    access(db, reader, book, Some(id), true).await?;
    let deleted = sqlx::query(
        "DELETE FROM address_book_contacts WHERE id=$1 AND connection_id=$2 AND revision=$3",
    ).bind(id).bind(book).bind(revision).execute(&mut *db).await?;
    if deleted.rows_affected() != 1 {
        return Err(conflict());
    }
    crate::app::connection::resources::forget(db, book, "contact", &id.to_string()).await?;
    Ok(())
}

#[derive(Deserialize)]
struct Revision {
    expected_revision: i32,
}
async fn remove(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((book, id)): Path<(i32, Uuid)>,
    Query(q): Query<Revision>,
) -> Result<StatusCode, ApiError> {
    let mut tx = authorized(&state, &actor, &headers, Access::Edit).await?;
    remove_entry(&mut tx, Reader::User(actor.user.id), book, id, q.expected_revision).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
