//! Read-through external books: the provider owns vCards and their ETags.
use crate::{
    app::connection::{
        resources::{Reader, require_carddav, unavailable},
        runtime::carddav_values,
    },
    bridge::calendar::{
        caldav::{self, Error, Provider, carddav},
        transport::{self, Authorization},
    },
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
use serde_json::{Value, json};
use sqlx::PgConnection;
use super::router::{Access, authorized};
use url::Url;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/address-books/{connection}/carddav", get(list))
        .route(
            "/api/address-books/{connection}/carddav/{card}",
            get(read).put(put).delete(delete),
        )
}

#[derive(PartialEq)]
struct Book {
    root: Url,
    login: String,
    password: String,
}
impl Book {
    fn provider(&self) -> Provider<'_> {
        Provider {
            auth: Authorization::Basic {
                username: &self.login,
                password: Some(&self.password),
            },
            icloud: false,
        }
    }
    fn card(&self, locator: &str) -> Result<Url, ApiError> {
        if locator.is_empty() || locator.contains(['/', '\\', '?', '#']) {
            return Err(invalid());
        }
        // REPORT returns the encoded final path segment. Keep it opaque.
        let mut url = self.root.clone();
        let path = format!("{}{locator}", self.root.path());
        url.set_path(&path);
        caldav::resource_href(&self.root, url.as_str(), false).map_err(|_| invalid())
    }
}
fn invalid() -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid CardDAV request")
}
fn failure(e: Error) -> ApiError {
    match e {
        Error::Conflict => ApiError::new(StatusCode::CONFLICT, "Contact changed"),
        Error::Transport(transport::Error::Http(StatusCode::NOT_FOUND)) => unavailable(),
        _ => ApiError::new(StatusCode::BAD_GATEWAY, "CardDAV request failed"),
    }
}

async fn account(
    db: &mut PgConnection,
    state: &AppState,
    actor: &Actor,
    id: i32,
    card: Option<&str>,
    write: bool,
) -> Result<Book, ApiError> {
    let mut keys = vec![("address_book", id.to_string())];
    if let Some(card) = card {
        keys.push(("contact", card.to_owned()));
    }
    require_carddav(db, Reader::User(actor.user.id), id, &keys, write, None).await?;
    resolve(db, state.encryption.as_deref(), id).await
}

async fn resolve(
    db: &mut PgConnection,
    encryption: Option<&crate::core::params::crypto::Encryption>,
    id: i32,
) -> Result<Book, ApiError> {
    let row = carddav_values(db, id).await?.ok_or_else(unavailable)?;
    let value = |role: &str, secret: bool| {
        let name = row.config["param_map"][role].as_str().ok_or_else(invalid)?;
        if row.values.is_secret(name) != secret {
            return Err(invalid());
        }
        row.values
            .effective_value(name, encryption)
            .map_err(|_| invalid())?
            .filter(|s| !s.is_empty())
            .ok_or_else(invalid)
    };
    let root = transport::parse_https(
        row.config["settings"]["base_url"]
            .as_str()
            .ok_or_else(invalid)?,
    )
    .map_err(|_| invalid())?;
    let mut root = if row.config["param_map"].get("address_book").is_some() {
        let collection =
            transport::parse_https(&value("address_book", true)?).map_err(|_| invalid())?;
        if collection.origin() != root.origin() {
            return Err(invalid());
        }
        collection
    } else {
        root
    };
    if !root.path().ends_with('/') {
        root.path_segments_mut().map_err(|_| invalid())?.push("");
    }
    Ok(Book {
        root,
        login: value("login", false)?,
        password: value("password", true)?,
    })
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}
async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(q): Query<Page>,
) -> Result<Json<Value>, ApiError> {
    let limit = q.limit.unwrap_or(50);
    if limit == 0 {
        return Err(invalid());
    }
    let mut tx = authorized(&state, &actor, &headers, Access::Read).await?;
    let book = account(&mut tx, &state, &actor, id, None, false).await?;
    tx.commit().await?;
    let rows = carddav::list(&book.provider(), &book.root)
        .await
        .map_err(failure)?;
    let mut tx = authorized(&state, &actor, &headers, Access::Read).await?;
    if book != account(&mut tx, &state, &actor, id, None, false).await? {
        return Err(unavailable());
    }
    tx.commit().await?;
    let total = rows.len();
    Ok(Json(
        json!({"items":rows.into_iter().skip(q.offset).take(limit).collect::<Vec<_>>(),"total":total}),
    ))
}
async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, key)): Path<(i32, String)>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = authorized(&state, &actor, &headers, Access::Read).await?;
    let book = account(&mut tx, &state, &actor, id, Some(&key), false).await?;
    tx.commit().await?;
    let result = carddav::read(&book.provider(), &book.card(&key)?)
        .await
        .map_err(failure)?;
    let mut tx = authorized(&state, &actor, &headers, Access::Read).await?;
    if book != account(&mut tx, &state, &actor, id, Some(&key), false).await? {
        return Err(unavailable());
    }
    tx.commit().await?;
    Ok(Json(result))
}

#[derive(Deserialize)]
struct Write {
    vcard: String,
    etag: Option<String>,
}
async fn put(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, key)): Path<(i32, String)>,
    Json(data): Json<Write>,
) -> Result<Json<Value>, ApiError> {
    validate(&data.vcard)?;
    let mut tx = authorized(&state, &actor, &headers, Access::Edit).await?;
    let book = account(
        &mut tx,
        &state,
        &actor,
        id,
        data.etag.as_ref().map(|_| key.as_str()),
        true,
    )
    .await?;
    let result = carddav::put(
        &book.provider(),
        &book.card(&key)?,
        &data.vcard,
        data.etag.as_deref(),
    )
    .await
    .map_err(failure)?;
    tx.commit().await?;
    Ok(Json(result))
}

fn validate(vcard: &str) -> Result<(), ApiError> {
    // RFC 6352 §5.1 stores one vCard per address object. Count logical
    // delimiters, never substrings embedded in a note or folded value.
    let mut lines = vcard.trim_matches(['\r', '\n']).lines().peekable();
    let mut opened = false;
    while let Some(line) = lines.next() {
        let mut logical = std::borrow::Cow::Borrowed(line);
        while let Some(&next) = lines.peek()
            && let Some(part) = next.strip_prefix([' ', '\t'])
        {
            logical.to_mut().push_str(part);
            lines.next();
        }
        if logical.eq_ignore_ascii_case("BEGIN:VCARD") {
            if opened {
                return Err(invalid());
            }
            opened = true;
        } else if logical.eq_ignore_ascii_case("END:VCARD") {
            return if opened && lines.peek().is_none() {
                Ok(())
            } else {
                Err(invalid())
            };
        } else if !opened {
            return Err(invalid());
        }
    }
    Err(invalid())
}

#[test]
fn card_size_is_negotiated_by_the_server_and_boundaries_are_logical_lines() {
    let payload = "x".repeat(1_048_577);
    let card = format!("begin:vcard\r\nFN:Test\r\nNOTE:BEGIN:VCARD\r\n {payload}\r\nend:vcard\r\n");
    assert!(validate(&card).is_ok());
    assert!(validate(&format!("{card}{card}")).is_err());
    assert!(validate("BEGIN:VCARD\nBEGIN:VC\n ARD\nEND:VCARD").is_err());
    assert!(validate("BEGIN:VCARD\nFN:Name").is_err());
}
#[derive(Deserialize)]
struct Delete {
    etag: String,
}
async fn delete(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((id, key)): Path<(i32, String)>,
    Query(data): Query<Delete>,
) -> Result<StatusCode, ApiError> {
    let mut tx = authorized(&state, &actor, &headers, Access::Edit).await?;
    let book = account(&mut tx, &state, &actor, id, Some(&key), true).await?;
    book.provider()
        .remove(&book.card(&key)?, &data.etag)
        .await
        .map_err(failure)?;
    crate::app::connection::resources::forget(&mut tx, id, "contact", &key).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn probe(state: &AppState, actor: &Actor, id: i32) -> Option<bool> {
    let mut tx = state.pool.begin().await.ok()?;
    let book = account(&mut tx, state, actor, id, None, false).await.ok()?;
    tx.commit().await.ok()?;
    Some(carddav::list(&book.provider(), &book.root).await.is_ok())
}

pub(super) async fn authorize_cards(
    db: &mut PgConnection,
    agent: i32,
    id: i32,
    service_code: &str,
    target: Option<&str>,
    rows: &[&Value],
    encryption: Option<&crate::core::params::crypto::Encryption>,
) -> Result<(), ApiError> {
    let mut keys = vec![("address_book", id.to_string())];
    if let Some(locator) = target {
        keys.push(("contact", locator.to_owned()));
    }
    require_carddav(db, Reader::Agent(agent), id, &keys, false, Some(service_code)).await?;
    let book = resolve(db, encryption, id).await?;
    for row in rows {
        let locator = row["locator"].as_str().ok_or_else(unavailable)?;
        if target.is_some_and(|expected| expected != locator) { return Err(unavailable()) }
        book.card(locator)?;
    }
    Ok(())
}

pub(super) async fn delegated(
    db: &mut PgConnection,
    agent: i32,
    tool: super::mcp::Tool,
    fields: Value,
    encryption: Option<&crate::core::params::crypto::Encryption>,
) -> Result<Value, ApiError> {
    use super::mcp::Tool;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Selection {
        address_book_connection_id: i32,
        service_code: String,
        contact_id: Option<String>,
        query: Option<String>,
        offset: Option<usize>,
        limit: Option<usize>,
        vcard: Option<String>,
        etag: Option<String>,
    }
    let allowed: &[&str] = match tool {
        Tool::List => &["query", "limit", "offset"],
        Tool::Get => &["contact_id"],
        Tool::Create => &["contact_id", "vcard"],
        Tool::Update => &["contact_id", "vcard", "etag"],
    };
    if fields.as_object().ok_or_else(invalid)?.keys().any(|key| {
        !matches!(key.as_str(), "service_code" | "address_book_connection_id") && !allowed.contains(&key.as_str())
    }) {
        return Err(invalid());
    }
    let input: Selection = serde_json::from_value(fields).map_err(|_| invalid())?;
    if input.service_code.trim().is_empty() || input.service_code.contains('\0')
        || input.query.as_deref().is_some_and(|s| s.contains('\0'))
    {
        return Err(invalid());
    }
    let id = input.address_book_connection_id;
    let write = matches!(tool, Tool::Create | Tool::Update);
    let mut keys = vec![("address_book", id.to_string())];
    if matches!(tool, Tool::Get | Tool::Update) {
        keys.push(("contact", input.contact_id.clone().ok_or_else(invalid)?));
    }
    require_carddav(db, Reader::Agent(agent), id, &keys, write, Some(&input.service_code)).await?;
    let book = resolve(db, encryption, id).await?;
    if matches!(tool, Tool::List) {
        let limit = input.limit.unwrap_or(50);
        if limit == 0 {
            return Err(invalid());
        }
        let filter = input.query.unwrap_or_default().to_lowercase();
        let items: Vec<_> = carddav::list(&book.provider(), &book.root)
            .await
            .map_err(failure)?
            .into_iter()
            .filter(|v| {
                v["vcard"]
                    .as_str()
                    .is_some_and(|s| s.to_lowercase().contains(&filter))
            })
            .skip(input.offset.unwrap_or_default())
            .take(limit)
            .collect();
        return Ok(json!({"items":items}));
    }
    let locator = input.contact_id.ok_or_else(invalid)?;
    let url = book.card(&locator)?;
    if write {
        let card = input.vcard.ok_or_else(invalid)?;
        validate(&card)?;
        if input.etag.is_some() != matches!(tool, Tool::Update) {
            return Err(invalid());
        }
        let mut receipt = carddav::put(&book.provider(), &url, &card, input.etag.as_deref())
            .await
            .map_err(failure)?;
        // The PUT acknowledged the write. A subsequent GET can fail or
        // return another author's revision. Return the submitted vCard and
        // only the ETag actually supplied by the provider.
        receipt["locator"] = json!(locator);
        receipt["vcard"] = Value::String(card);
        return Ok(receipt);
    }
    let mut item = carddav::read(&book.provider(), &url)
        .await
        .map_err(failure)?;
    item["locator"] = json!(locator);
    Ok(item)
}
