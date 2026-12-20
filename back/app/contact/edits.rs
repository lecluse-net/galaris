//! Mutations of canonical Contact projections and their strong identities. These
//! operations intentionally never write a body or use a generic Memory editor.

pub(super) mod messenger;
mod projection;

use std::collections::BTreeSet;

use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use crate::{
    app::memory::contact_projection::{ContactProjection, sync_contact_projection},
    core::http::ApiError,
};

use super::{
    coordinates::{Coordinates, clean_space},
    directory::{self, Card, Contact, Identity},
    mail_key,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Create {
    pub(super) agent_id: i32,
    display_name: String,
    email: Option<String>,
    coordinates: Option<Coordinates>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Update {
    display_name: String,
    #[serde(default)]
    split_identity_ids: Vec<Uuid>,
    expected_identity_ids: Option<Vec<Uuid>>,
    coordinates: Option<Coordinates>,
}

#[derive(FromRow)]
pub(super) struct Projection {
    id: Uuid,
    title: String,
    managed_source_ref: String,
    metadata: Value,
}

pub(super) fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Contact not found.")
}

fn invalid(detail: &'static str) -> ApiError {
    ApiError::invalid_body("value_error", detail)
}

fn conflict(detail: &str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, detail)
}

fn validate_name(display_name: &str) -> Result<String, ApiError> {
    let name = clean_space(display_name);
    if name.is_empty() {
        return Err(ApiError::body_validation(
            "display_name",
            "string_too_short",
            "String should have at least 1 character",
        ));
    }
    if name.chars().count() > 500 {
        return Err(ApiError::body_validation(
            "display_name",
            "string_too_long",
            "String should have at most 500 characters",
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(ApiError::body_validation(
            "display_name",
            "value_error",
            "Invalid contact name.",
        ));
    }
    Ok(name)
}

async fn validate_coordinates(
    db: &mut PgConnection,
    coordinates: Option<Coordinates>,
) -> Result<Option<Coordinates>, ApiError> {
    let Some(mut coordinates) = coordinates else {
        return Ok(None);
    };
    if !coordinates.normalize_input(db).await? {
        return Err(ApiError::body_validation(
            "coordinates",
            "value_error",
            "Invalid contact coordinates.",
        ));
    }
    Ok(Some(coordinates))
}

pub(super) async fn lock_directory(db: &mut PgConnection, agent: i32) -> Result<(), sqlx::Error> {
    // Shared with the Python directory and Rust Agenda's validation of contact references.
    sqlx::query("SELECT pg_advisory_xact_lock(38172,$1)")
        .bind(agent)
        .execute(db)
        .await?;
    Ok(())
}

/// Only durable SMTP acceptance is an observation. Serialize the lookup and
/// creation with edits, isolating a rejected projection from its siblings.
pub(crate) async fn observe_sent_recipients(
    pool: &sqlx::PgPool,
    agent: i32,
    recipients: &[String],
) -> Result<(), ApiError> {
    use sqlx::Acquire;
    let mut first_error = None;
    for batch in recipients.chunks(100) {
        let mut addresses: Vec<_> = batch.iter()
            .filter_map(|raw| mail_key::address_book_input(raw))
            .collect();
        addresses.sort_unstable();
        addresses.dedup();
        if addresses.is_empty() {
            continue;
        }
        let mut tx = pool.begin().await?;
        lock_directory(&mut tx, agent).await?;
        let known = directory::known_addresses(&mut tx, agent, &addresses).await?;
        for address in addresses.into_iter().filter(|address| !known.contains(address)) {
            let mut savepoint = tx.begin().await?;
            let input = Create {
                agent_id: agent,
                display_name: address.clone(),
                email: Some(address),
                coordinates: Some(Coordinates::default()),
            };
            match insert_card(&mut savepoint, None, input).await {
                Ok(_) => savepoint.commit().await?,
                Err(error) => {
                    savepoint.rollback().await?;
                    first_error.get_or_insert(error);
                }
            }
        }
        tx.commit().await?;
    }
    first_error.map_or(Ok(()), Err)
}

const LOCK_PROJECTIONS: &str =
    "SELECT id,title,managed_source_ref,metadata FROM public.memory_items
     WHERE id=ANY($1) AND owner_agent_id=$2 AND provider_code='native'
       AND deleted_at IS NULL AND source_managed AND managed_source_kind='messenger_contact'
     ORDER BY id FOR UPDATE";

/// Keep the same lock order for either choice of survivor. The directory
/// lock always precedes both item locks and downstream reference updates.
pub(super) async fn lock_pair(
    db: &mut PgConnection,
    agent: i32,
    from: Uuid,
    to: Uuid,
) -> Result<Option<(Projection, Projection)>, sqlx::Error> {
    let mut rows: Vec<Projection> = sqlx::query_as(LOCK_PROJECTIONS)
        .bind(&[from, to][..]).bind(agent).fetch_all(db).await?;
    let (Some(last), Some(first)) = (rows.pop(), rows.pop()) else {
        return Ok(None);
    };
    Ok(Some(if first.id == from { (first, last) } else { (last, first) }))
}

pub(super) async fn lock_contact(
    db: &mut PgConnection,
    agent: i32,
    id: Uuid,
) -> Result<Projection, ApiError> {
    sqlx::query_as(LOCK_PROJECTIONS).bind(&[id][..]).bind(agent)
        .fetch_optional(db).await?.ok_or_else(missing)
}

pub(super) async fn create(
    db: &mut PgConnection,
    user: Option<i32>,
    input: Create,
) -> Result<Contact, ApiError> {
    let agent = input.agent_id;
    lock_directory(db, agent).await?;
    create_locked(db, user, input).await
}

/// MCP already holds the directory lock through its permission recheck.
pub(super) async fn create_locked(
    db: &mut PgConnection,
    user: Option<i32>,
    input: Create,
) -> Result<Contact, ApiError> {
    let agent = input.agent_id;
    let id = insert_card(db, user, input).await?;
    directory::get(db, agent, id).await?.ok_or_else(missing)
}

/// Caller holds the directory lock. Inbound observations need only the ID,
/// without reloading identities or counting linked memories.
async fn insert_card(
    db: &mut PgConnection,
    user: Option<i32>,
    input: Create,
) -> Result<Uuid, ApiError> {
    let name = validate_name(&input.display_name)?;
    let public_email = input
        .email
        .as_deref()
        .map(|address| {
            mail_key::address_book_input(address).ok_or_else(|| {
                ApiError::body_validation("email", "value_error", "Invalid email address.")
            })
        })
        .transpose()?;
    let coordinates = validate_coordinates(db, input.coordinates).await?;
    if public_email.is_none() && coordinates.as_ref().is_none_or(Coordinates::is_empty) {
        return Err(invalid(
            "At least one email, phone number or postal address is required.",
        ));
    }
    let ids = public_email
        .into_iter()
        .map(|address| Identity {
            id: Uuid::new_v4(),
            kind: "messenger".to_owned(),
            namespace: "mail".to_owned(),
            external_id: address,
            display_name: String::new(),
            galaris_user_id: None,
        })
        .collect::<Vec<_>>();
    create_projected(db, user, input.agent_id, &name, &ids, coordinates.as_ref()).await
}

async fn insert_identity(
    db: &mut PgConnection,
    agent: i32,
    contact: Uuid,
    identity: &Identity,
) -> Result<(), ApiError> {
    let inserted = sqlx::query(
        "INSERT INTO public.memory_contact_identities
           (id,owner_agent_id,contact_item_id,identity_kind,namespace,external_id,display_name)
         VALUES ($1,$2,$3,'messenger',$4,$5,'') ON CONFLICT DO NOTHING",
    )
    .bind(identity.id)
    .bind(agent)
    .bind(contact)
    .bind(&identity.namespace)
    .bind(&identity.external_id)
    .execute(db)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(conflict("This email already belongs to a contact."));
    }
    Ok(())
}

async fn create_projected(
    db: &mut PgConnection,
    user: Option<i32>,
    agent: i32,
    name: &str,
    ids: &[Identity],
    coordinates: Option<&Coordinates>,
) -> Result<Uuid, ApiError> {
    let contact = new_projection(db, user, agent, "address-book", name, ids, coordinates).await?;
    for identity in ids {
        insert_identity(db, agent, contact, identity).await?;
    }
    Ok(contact)
}

/// Acquisition receives an owner-locked snapshot and a literal observation.
/// No model output supplies a new identity, permission or coordinate.
pub(super) async fn apply_observation(
    db: &mut PgConnection,
    agent: i32,
    existing: Option<Card>,
    name: &str,
    email: Option<String>,
    channel: Option<(String, String)>,
    mut coordinates: Coordinates,
) -> Result<Uuid, ApiError> {
    if !coordinates.normalize("") {
        return Err(invalid("Invalid contact coordinate."));
    }
    let identity = channel.map(|(namespace, external_id)| Identity {
        id: Uuid::new_v4(),
        kind: "messenger".into(),
        namespace,
        external_id,
        display_name: String::new(),
        galaris_user_id: None,
    });
    let Some(mut contact) = existing else {
        if let Some(identity) = identity {
            let name = validate_name(name)?;
            return create_projected(db, None, agent, &name, &[identity], Some(&coordinates)).await;
        }
        let input = Create {
            agent_id: agent,
            display_name: name.to_owned(),
            email,
            coordinates: Some(coordinates),
        };
        return insert_card(db, None, input).await;
    };
    // Match historical acquisition: an enrichment appends a messaging
    // identity, phone or address. Only creation assigns an email.
    let id = contact.memory_item_id;
    let mut projection = lock_contact(db, agent, id).await?;
    if !contact.coordinates.merge(coordinates) {
        return Err(conflict("The merged contact exceeds the coordinate limit."));
    }
    projection.metadata["coordinates"] = json!(contact.coordinates);
    if let Some(identity) = identity {
        insert_identity(db, agent, id, &identity).await?;
        contact.identities.push(identity);
        projection.metadata["identities_managed"] = json!(true);
    }
    refresh(
        db,
        None,
        agent,
        projection,
        &contact.display_name,
        &contact.identities,
        &contact.coordinates,
    )
    .await?;
    Ok(id)
}

fn split_selection(
    ids: &[Uuid],
    expected: Option<&[Uuid]>,
    actual: &[Identity],
) -> Result<BTreeSet<Uuid>, ApiError> {
    let mut selected = BTreeSet::new();
    if ids.is_empty() {
        return Ok(selected);
    }
    let expected = expected
        .ok_or_else(|| invalid("The current identity snapshot is required to split identities."))?;
    let current: BTreeSet<Uuid> = actual.iter().map(|row| row.id).collect();
    if expected.iter().copied().collect::<BTreeSet<_>>() != current {
        return Err(conflict(
            "Contact identities have changed. Reopen the contact before saving.",
        ));
    }
    selected.extend(ids);
    if selected.len() != ids.len()
        || selected.len() >= current.len()
        || !selected.is_subset(&current)
    {
        return Err(conflict(
            "Split existing identities and retain at least one on the original contact.",
        ));
    }
    Ok(selected)
}

pub(super) async fn update(
    db: &mut PgConnection,
    user: Option<i32>,
    agent: i32,
    id: Uuid,
    input: Update,
) -> Result<Contact, ApiError> {
    lock_directory(db, agent).await?;
    let projection = lock_contact(db, agent, id).await?;
    update_locked(db, user, agent, projection, input).await
}

/// Reuse the projection locked for the file ETag or the MCP ownership
/// check, so validation and mutation operate on the same live revision.
pub(super) async fn update_locked(
    db: &mut PgConnection,
    user: Option<i32>,
    agent: i32,
    mut projection: Projection,
    input: Update,
) -> Result<Contact, ApiError> {
    let id = projection.id;
    let name = validate_name(&input.display_name)?;
    if input.split_identity_ids.len() > 500
        || input
            .expected_identity_ids
            .as_ref()
            .is_some_and(|ids| ids.len() > 500)
    {
        return Err(invalid("At most 500 contact identities are allowed."));
    }
    let coordinates = validate_coordinates(db, input.coordinates).await?;
    let identities = directory::identities(db, agent, id).await?;
    let selected = split_selection(
        &input.split_identity_ids,
        input.expected_identity_ids.as_deref(),
        &identities,
    )?;
    let coordinates = match coordinates {
        Some(value) => {
            projection.metadata["coordinates"] = json!(value);
            value
        }
        None => directory::coordinates_from(&projection.metadata)?,
    };
    let mut remaining = Vec::new();
    let mut moved = Vec::new();
    let mut targets = Vec::new();
    for identity in identities {
        if !selected.contains(&identity.id) {
            remaining.push(identity);
            continue;
        }
        let target = new_projection(
            db,
            user,
            agent,
            "split-contact",
            &name,
            std::slice::from_ref(&identity),
            None,
        )
        .await?;
        moved.push(identity.id);
        targets.push(target);
    }
    if !selected.is_empty() {
        let changed = sqlx::query(
            "UPDATE public.memory_contact_identities i SET contact_item_id=m.target
             FROM unnest($1::uuid[],$2::uuid[]) m(identity_key,target)
             WHERE i.id=m.identity_key AND i.owner_agent_id=$3 AND i.contact_item_id=$4",
        ).bind(moved).bind(targets).bind(agent).bind(id).execute(&mut *db).await?;
        if changed.rows_affected() != selected.len() as u64 {
            return Err(conflict("Contact identities have changed. Reopen the contact before saving."));
        }
        let first = &remaining[0];
        projection.metadata["display_name"] = json!(name);
        projection.metadata["identities_managed"] = json!(true);
        projection.metadata["messaging_id"] = json!(first.namespace);
        projection.metadata["user_id"] = json!(first.external_id);
        projection
            .metadata
            .as_object_mut()
            .map(|fields| fields.remove("galaris_user_id"));
    }
    projection.metadata["display_name_override"] = json!(name);
    refresh(db, user, agent, projection, &name, &remaining, &coordinates).await?;
    directory::get(db, agent, id).await?.ok_or_else(missing)
}

fn title(name: &str) -> String {
    const MARKDOWN: &str = "\\`*_{}[]<>()#+-.!|";
    "Contact — "
        .chars()
        .chain(name.chars().flat_map(|c| {
            [MARKDOWN.contains(c).then_some('\\'), Some(c)]
                .into_iter()
                .flatten()
        }))
        .take(500)
        .collect()
}

async fn new_projection(
    db: &mut PgConnection,
    user: Option<i32>,
    agent: i32,
    source_prefix: &str,
    name: &str,
    identities: &[Identity],
    coordinates: Option<&Coordinates>,
) -> Result<Uuid, ApiError> {
    let id = Uuid::new_v4();
    let source_ref = format!("{source_prefix}:{}", Uuid::new_v4().simple());
    let filename = format!("messenger-contact-{source_ref}.json");
    let (messaging_id, user_id) = identities
        .first()
        .filter(|identity| source_prefix != "address-book" || identity.namespace == "mail")
        .map_or(("address_book", source_ref.as_str()), |identity| {
            (
                if identity.kind == "galaris_user" {
                    "internal"
                } else {
                    identity.namespace.as_str()
                },
                identity.external_id.as_str(),
            )
        });
    let mut metadata = json!({
        "projection_version":1,"source_kind":"messenger_contact","messaging_id":messaging_id,
        "user_id":user_id,"display_name":name,"display_name_override":name,"identities_managed":true,
        "memory_filename":filename,
    });
    if let Some(value) = coordinates {
        metadata["coordinates"] = json!(value);
    }
    let empty = Coordinates::default();
    let (html, keywords) =
        projection::render(name, identities, coordinates.unwrap_or(&empty), &metadata)?;
    sync_contact_projection(
        db,
        ContactProjection {
            user,
            agent,
            id,
            source_ref: &source_ref,
            title: title(name),
            metadata,
            html,
            keywords,
        },
        true,
    )
    .await?;
    Ok(id)
}

async fn refresh(
    db: &mut PgConnection,
    user: Option<i32>,
    agent: i32,
    projection: Projection,
    name: &str,
    identities: &[Identity],
    coordinates: &Coordinates,
) -> Result<(), ApiError> {
    let (html, keywords) = projection::render(name, identities, coordinates, &projection.metadata)?;
    sync_contact_projection(
        db,
        ContactProjection {
            user,
            agent,
            id: projection.id,
            source_ref: &projection.managed_source_ref,
            title: title(name),
            metadata: projection.metadata,
            html,
            keywords,
        },
        false,
    )
    .await?;
    Ok(())
}

pub(super) async fn merge(
    db: &mut PgConnection,
    user: Option<i32>,
    agent: i32,
    from: Uuid,
    to: Uuid,
) -> Result<super::merge::MergeResult, ApiError> {
    if from == to {
        return Err(conflict("A contact cannot be merged into itself."));
    }
    lock_directory(db, agent).await?;
    let owner = directory::owner(db, to).await?.ok_or_else(|| {
        ApiError::new(StatusCode::NOT_FOUND, "Source or target contact not found.")
    })?;
    if owner != agent {
        return Err(conflict(
            "Contacts owned by different agents cannot be merged.",
        ));
    }
    let (source, target) = lock_pair(db, agent, from, to).await?.ok_or_else(missing)?;
    merge_locked(db, user, agent, source, target).await
}

/// Dream already locked and checked these exact projections while comparing
/// their fingerprints. No second directory lookup can improve that witness.
pub(super) async fn merge_locked(
    db: &mut PgConnection,
    user: Option<i32>,
    agent: i32,
    source: Projection,
    mut target: Projection,
) -> Result<super::merge::MergeResult, ApiError> {
    let (from, to) = (source.id, target.id);
    let mut coordinates = directory::coordinates_from(&target.metadata)?;
    if !coordinates.merge(directory::coordinates_from(&source.metadata)?) {
        return Err(conflict("The merged contact exceeds the coordinate limit."));
    }
    let mut rewired = super::merge::rewire(db, agent, from, to).await?;
    if let Some(count) = rewired.remove("tasks") {
        rewired.insert("work_items", count);
    }
    let mut merged_ids = target
        .metadata
        .get("merged_contact_item_ids")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let source_id = json!(source.id);
    if !merged_ids.contains(&source_id) {
        merged_ids.push(source_id);
    }
    target.metadata["merged_contact_item_ids"] = json!(merged_ids);
    target.metadata["coordinates"] = json!(coordinates);
    target.metadata["identities_managed"] = json!(true);
    crate::app::memory::contact_projection::stage_merged_metadata(
        db,
        agent,
        to,
        user,
        &target.metadata,
    )
    .await?;
    if let Some(fields) = target.metadata.as_object_mut() {
        fields.remove("galaris_user_id");
    }
    let identities = directory::identities(db, agent, to).await?;
    let name = directory::display_name(&target.metadata, &target.title, &identities);
    refresh(db, user, agent, target, &name, &identities, &coordinates).await?;
    if !crate::app::memory::contact_projection::retire_merged_contact(db, agent, from, to, user)
        .await?
    {
        return Err(conflict(
            "The source contact requires archival conversion before merging.",
        ));
    }
    let contact = directory::get(db, agent, to).await?.ok_or_else(missing)?;
    Ok(super::merge::MergeResult { contact, rewired })
}
