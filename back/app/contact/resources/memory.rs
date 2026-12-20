//! Byte-for-byte projection used by memory:// contact references. The public
//! Contact ETag addresses another encoding of this same live directory record.
use super::super::{coordinates::Coordinates, directory};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Serialize)]
struct Record<'a> {
    memory_item_id: Uuid,
    owner_agent_id: i32,
    display_name: &'a str,
    identities: Vec<Identity<'a>>,
    linked_memory_count: i64,
    created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    updated_at: Option<String>,
    coordinates: Coordinates,
    memory_title: &'a str,
}

#[derive(Serialize)]
struct Identity<'a> {
    id: Uuid,
    kind: &'a str,
    namespace: &'a str,
    external_id: &'a str,
    display_name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    galaris_user_id: Option<i32>,
}

fn timestamp(value: DateTime<Utc>) -> String {
    let precision = if value.timestamp_subsec_micros() == 0 {
        SecondsFormat::Secs
    } else {
        SecondsFormat::Micros
    };
    value.to_rfc3339_opts(precision, true)
}

fn render(record: directory::Contact) -> Result<String, sqlx::Error> {
    let mut contact = record.card;
    // The historical encoder emits the default empty country and puts the
    // renamed title last. Serialize the ordered struct directly, never a map.
    for number in &mut contact.coordinates.phone_numbers {
        number.country.get_or_insert_with(String::new);
    }
    for address in &mut contact.coordinates.postal_addresses {
        address.country.get_or_insert_with(String::new);
    }
    let record = Record {
        memory_item_id: contact.memory_item_id,
        owner_agent_id: contact.owner_agent_id,
        display_name: &contact.display_name,
        identities: contact
            .identities
            .iter()
            .map(|identity| Identity {
                id: identity.id,
                kind: &identity.kind,
                namespace: &identity.namespace,
                external_id: &identity.external_id,
                display_name: &identity.display_name,
                galaris_user_id: identity.galaris_user_id,
            })
            .collect(),
        linked_memory_count: record.linked_memory_count,
        created_at: timestamp(contact.created_at),
        updated_at: contact.updated_at.map(timestamp),
        coordinates: contact.coordinates,
        memory_title: &contact.memory_title,
    };
    serde_json::to_string_pretty(&record).map_err(|err| sqlx::Error::Encode(Box::new(err)))
}

fn checksum(contact: directory::Contact) -> Result<String, sqlx::Error> {
    let bytes = render(contact)?;
    Ok(hex::encode(Sha256::digest(bytes)))
}

/// Render one live memory:// contact for the already authorized acting agent.
/// Use the caller's consistent snapshot for the card, its identities and links.
pub(crate) async fn memory_json(
    db: &mut PgConnection,
    agent: i32,
    id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    directory::get(db, agent, id).await?.map(render).transpose()
}

/// Caller supplies one authorized agent and a repeatable-read transaction.
/// Return only digests, never the serialized private contact body.
pub(crate) async fn memory_checksums(
    db: &mut PgConnection,
    agent: i32,
    ids: &[Uuid],
) -> Result<BTreeMap<Uuid, String>, sqlx::Error> {
    let mut checks = BTreeMap::new();
    for batch in ids.chunks(500) {
        for row in directory::selected(db, agent, batch).await? {
            checks.insert(row.card.memory_item_id, checksum(row)?);
        }
    }
    Ok(checks)
}

#[test]
fn memory_contact_hash_matches_python_directory_rendering() {
    let card = directory::Card {
        memory_item_id: Uuid::from_u128(1),
        owner_agent_id: 3,
        display_name: "Étoile".into(),
        memory_title: "Contact — Étoile".into(),
        identities: vec![directory::Identity {
            id: Uuid::from_u128(2),
            kind: "messenger".into(),
            namespace: "mail".into(),
            external_id: "fixture@example.invalid".into(),
            display_name: "Étoile".into(),
            galaris_user_id: None,
        }],
        created_at: "2024-01-01T00:00:00Z".parse().unwrap(),
        updated_at: Some("2024-01-02T00:00:00.120000Z".parse().unwrap()),
        coordinates: serde_json::from_value(serde_json::json!({"phone_numbers":[{"number":"+12025550123"}]}))
            .unwrap(),
    };
    let contact = directory::Contact { card, linked_memory_count: 4 };
    // Produced with MessengerContactRecord and read_contact_json's encoder.
    assert_eq!(
        checksum(contact).unwrap(),
        "d0c645e6224af9b653419336bac2251024c563cc95bfe8ffb5fcc860b9923367"
    );
}

/// Check a complete fact against the agent's live card without returning private fields.
pub(crate) async fn memory_contains_fact(
    db: &mut PgConnection,
    agent: i32,
    id: Uuid,
    fact: &str,
) -> Result<bool, sqlx::Error> {
    Ok(memories_containing_fact(db, agent, &[id], fact).await?.contains(&id))
}

/// Only matching IDs cross the boundary. Do not retain serialized cards or
/// expose a match from another agent's directory.
pub(crate) async fn memories_containing_fact(
    db: &mut PgConnection,
    agent: i32,
    ids: &[Uuid],
    fact: &str,
) -> Result<BTreeSet<Uuid>, sqlx::Error> {
    use caseless::Caseless;
    let mut matched = BTreeSet::new();
    if fact.is_empty() {
        return Ok(matched);
    }
    for batch in ids.chunks(500) {
        for row in directory::selected(db, agent, batch).await? {
            let id = row.card.memory_item_id;
            let text: String = render(row)?.chars().default_case_fold().collect();
            if text.split_whitespace().collect::<Vec<_>>().join(" ").contains(fact) {
                matched.insert(id);
            }
        }
    }
    Ok(matched)
}
