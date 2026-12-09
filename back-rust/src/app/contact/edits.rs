//! Mutations of canonical Contact projections and their strong identities. These
//! operations intentionally never write a body or use a generic Memory editor.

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
    coordinates::{Coordinates, clean_space, default_country},
    directory::{self, Contact, Identity},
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
    managed_source_ref: String,
    metadata: Value,
}

pub(super) fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Contact not found.")
}

fn invalid(detail: &str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, detail)
}

fn conflict(detail: &str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, detail)
}

fn validate_name(display_name: &str) -> Result<String, ApiError> {
    let name = clean_space(display_name);
    if !(1..=500).contains(&name.chars().count()) || name.chars().any(char::is_control) {
        return Err(invalid("A contact name must contain 1 to 500 characters."));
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
    if !coordinates.normalize(default_country(db).await?) {
        return Err(invalid("Invalid contact coordinates."));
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

pub(super) async fn lock_contact(
    db: &mut PgConnection,
    agent: i32,
    id: Uuid,
) -> Result<Projection, ApiError> {
    let projection = sqlx::query_as(
        "SELECT id,managed_source_ref,metadata FROM public.memory_items WHERE id=$1 AND owner_agent_id=$2
         AND provider_code='native' AND deleted_at IS NULL AND source_managed
         AND managed_source_kind='messenger_contact' FOR UPDATE",
    ).bind(id).bind(agent).fetch_optional(db).await?;
    projection.ok_or_else(missing)
}

pub(super) async fn create(db: &mut PgConnection, input: Create) -> Result<Contact, ApiError> {
    let public_email = input
        .email
        .as_deref()
        .map(|address| {
            mail_key::address_book_input(address).ok_or_else(|| invalid("Invalid email address."))
        })
        .transpose()?;
    let name = validate_name(&input.display_name)?;
    let coordinates = validate_coordinates(db, input.coordinates)
        .await?
        .unwrap_or_default();
    if public_email.is_none() && coordinates.is_empty() {
        return Err(invalid(
            "At least one email, phone number or postal address is required.",
        ));
    }
    lock_directory(db, input.agent_id).await?;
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
    let contact = new_projection(
        db,
        input.agent_id,
        "address-book",
        &name,
        &ids,
        &coordinates,
    )
    .await?;
    for identity in ids {
        let inserted = sqlx::query(
            "INSERT INTO public.memory_contact_identities
               (id,owner_agent_id,contact_item_id,identity_kind,namespace,external_id,display_name)
             VALUES ($1,$2,$3,'messenger','mail',$4,'') ON CONFLICT DO NOTHING",
        )
        .bind(identity.id)
        .bind(input.agent_id)
        .bind(contact)
        .bind(identity.external_id)
        .execute(&mut *db)
        .await?;
        if inserted.rows_affected() != 1 {
            return Err(conflict("This email already belongs to a contact."));
        }
    }
    directory::get(db, input.agent_id, contact)
        .await?
        .ok_or_else(missing)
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
    agent: i32,
    id: Uuid,
    input: Update,
) -> Result<Contact, ApiError> {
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
    lock_directory(db, agent).await?;
    let mut projection = lock_contact(db, agent, id).await?;
    let identities = directory::identities(db, agent, id).await?;
    let selected = split_selection(
        &input.split_identity_ids,
        input.expected_identity_ids.as_deref(),
        &identities,
    )?;
    let coordinates = match coordinates {
        Some(value) => value,
        None => directory::coordinates_from(&projection.metadata)?,
    };
    let mut remaining = Vec::new();
    for identity in identities {
        if !selected.contains(&identity.id) {
            remaining.push(identity);
            continue;
        }
        let target = new_projection(
            db,
            agent,
            "split-contact",
            &name,
            std::slice::from_ref(&identity),
            &Coordinates::default(),
        )
        .await?;
        sqlx::query("UPDATE public.memory_contact_identities SET contact_item_id=$1 WHERE id=$2 AND owner_agent_id=$3 AND contact_item_id=$4")
            .bind(target).bind(identity.id).bind(agent).bind(id).execute(&mut *db).await?;
    }
    if !selected.is_empty() {
        let first = &remaining[0];
        projection.metadata["identities_managed"] = json!(true);
        projection.metadata["messaging_id"] = json!(first.namespace);
        projection.metadata["user_id"] = json!(first.external_id);
        projection
            .metadata
            .as_object_mut()
            .map(|fields| fields.remove("galaris_user_id"));
    }
    projection.metadata["display_name_override"] = json!(name);
    projection.metadata["coordinates"] = json!(coordinates);
    refresh(db, agent, projection, &name, &remaining, &coordinates).await?;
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

fn projection_text(
    name: &str,
    identities: &[Identity],
    coordinates: &Coordinates,
) -> (String, Vec<String>) {
    let mut words = vec![
        "contact".to_owned(),
        "messenger".to_owned(),
        name.to_owned(),
    ];
    for identity in identities {
        words.extend([
            identity.namespace.clone(),
            identity.external_id.clone(),
            identity.display_name.clone(),
        ]);
    }
    for phone in &coordinates.phone_numbers {
        words.extend([
            phone.number.clone(),
            phone.country.clone().unwrap_or_default(),
            phone.label.clone(),
        ]);
    }
    for address in &coordinates.postal_addresses {
        words.extend([
            address.street.clone(),
            address.postal_code.clone(),
            address.city.clone(),
            address.region.clone(),
            address.country.clone().unwrap_or_default(),
            address.label.clone(),
        ]);
    }
    let search = words
        .iter()
        .filter(|part| !part.is_empty())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    let mut seen = BTreeSet::new();
    let keywords = words
        .iter()
        .map(|word| word.trim().chars().take(100).collect::<String>())
        .filter(|word| !word.is_empty() && seen.insert(word.to_lowercase()))
        .take(50)
        .collect::<Vec<_>>();
    (search, keywords)
}

async fn new_projection(
    db: &mut PgConnection,
    agent: i32,
    source_prefix: &str,
    name: &str,
    identities: &[Identity],
    coordinates: &Coordinates,
) -> Result<Uuid, ApiError> {
    let id = Uuid::new_v4();
    let source_ref = format!("{source_prefix}:{}", Uuid::new_v4().simple());
    let filename = format!("messenger-contact-{source_ref}.json");
    let (messaging_id, user_id) =
        identities
            .first()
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
    let metadata = json!({
        "projection_version":1,"source_kind":"messenger_contact","messaging_id":messaging_id,
        "user_id":user_id,"display_name":name,"display_name_override":name,"identities_managed":true,
        "memory_filename":filename,"coordinates":coordinates,
    });
    let (search_text, keywords) = projection_text(name, identities, coordinates);
    sync_contact_projection(
        db,
        ContactProjection {
            agent,
            id,
            source_ref: &source_ref,
            title: title(name),
            metadata,
            search_text,
            keywords,
        },
        true,
    )
    .await?;
    Ok(id)
}

async fn refresh(
    db: &mut PgConnection,
    agent: i32,
    projection: Projection,
    name: &str,
    identities: &[Identity],
    coordinates: &Coordinates,
) -> Result<(), ApiError> {
    let (search_text, keywords) = projection_text(name, identities, coordinates);
    sync_contact_projection(
        db,
        ContactProjection {
            agent,
            id: projection.id,
            source_ref: &projection.managed_source_ref,
            title: title(name),
            metadata: projection.metadata,
            search_text,
            keywords,
        },
        false,
    )
    .await?;
    Ok(())
}

pub(super) async fn merge(
    db: &mut PgConnection,
    agent: i32,
    from: Uuid,
    to: Uuid,
) -> Result<super::merge::MergeResult, ApiError> {
    if from == to {
        return Err(conflict("A contact cannot be merged into itself."));
    }
    lock_directory(db, agent).await?;
    if let Some(owner) = directory::owner(db, to).await?
        && owner != agent
    {
        return Err(conflict(
            "Contacts owned by different agents cannot be merged.",
        ));
    }
    // Same lock order for either choice of survivor. The directory lock precedes
    // both row locks and the Agenda/discovery updates.
    let (source, mut target) = if from < to {
        (
            lock_contact(db, agent, from).await?,
            lock_contact(db, agent, to).await?,
        )
    } else {
        let target = lock_contact(db, agent, to).await?;
        (lock_contact(db, agent, from).await?, target)
    };
    let mut coordinates = directory::coordinates_from(&target.metadata)?;
    if !coordinates.merge(directory::coordinates_from(&source.metadata)?) {
        return Err(conflict("The merged contact exceeds the coordinate limit."));
    }
    let rewired = super::merge::rewire(db, agent, from, to).await?;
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
    if let Some(fields) = target.metadata.as_object_mut() {
        fields.remove("galaris_user_id");
    }
    let identities = directory::identities(db, agent, to).await?;
    let name = directory::get(db, agent, to)
        .await?
        .ok_or_else(missing)?
        .display_name;
    refresh(db, agent, target, &name, &identities, &coordinates).await?;
    if !crate::app::memory::contact_projection::retire_merged_contact(db, agent, from).await? {
        return Err(conflict(
            "The source contact requires archival conversion before merging.",
        ));
    }
    let contact = directory::get(db, agent, to).await?.ok_or_else(missing)?;
    Ok(super::merge::MergeResult { contact, rewired })
}
