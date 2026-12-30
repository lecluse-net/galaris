//! The private canonical address-book view. Contact bodies are serialized from
//! current metadata and identities instead of reading any stored Memory body.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

use super::coordinates::{Coordinates, clean_space};

const CONTACTS: &str = "FROM public.memory_items contact
    WHERE contact.owner_agent_id IS NOT NULL AND ($1::int[] IS NULL OR contact.owner_agent_id=ANY($1))
      AND contact.deleted_at IS NULL AND contact.source_managed
      AND contact.managed_source_kind='messenger_contact' AND ($2::uuid[] IS NULL OR contact.id=ANY($2))
      AND ($3::text IS NULL OR contact.title ILIKE $3 OR contact.search_text ILIKE $3 OR EXISTS (
        SELECT FROM public.memory_contact_identities identity
        WHERE identity.contact_item_id=contact.id AND identity.owner_agent_id=contact.owner_agent_id
          AND (identity.display_name ILIKE $3 OR identity.namespace ILIKE $3 OR identity.external_id ILIKE $3)
      ))";

#[derive(FromRow)]
struct ContactRow {
    id: Uuid,
    owner_agent_id: i32,
    title: String,
    metadata: Value,
    created_at: DateTime<Utc>,
    updated_at: Option<DateTime<Utc>>,
}

#[derive(Clone, FromRow, Serialize)]
pub(super) struct Identity {
    pub(super) id: Uuid,
    pub(super) kind: String,
    pub(super) namespace: String,
    pub(super) external_id: String,
    pub(super) display_name: String,
    pub(super) galaris_user_id: Option<i32>,
}

/// Comparison, acquisition and routing need only the live card, never an
/// aggregation of all memories that happen to reference it.
#[derive(Serialize)]
pub(super) struct Card {
    pub(super) memory_item_id: Uuid,
    pub(super) owner_agent_id: i32,
    pub(super) display_name: String,
    pub(super) memory_title: String,
    pub(super) identities: Vec<Identity>,
    pub(super) created_at: DateTime<Utc>,
    pub(super) updated_at: Option<DateTime<Utc>>,
    pub(super) coordinates: Coordinates,
}

#[derive(Serialize)]
pub(super) struct Contact {
    #[serde(flatten)]
    pub(super) card: Card,
    pub(super) linked_memory_count: i64,
}

#[derive(Serialize)]
pub(super) struct ContactPage {
    pub(super) items: Vec<Contact>,
    pub(super) total: i64,
    pub(super) limit: i64,
    pub(super) offset: i64,
    pub(super) has_more: bool,
}

#[derive(FromRow, Serialize)]
pub(super) struct Discovery {
    id: Uuid,
    agent_id: i32,
    status: String,
    coordinate: Value,
    contact_item_id: Option<Uuid>,
    attempts: i32,
    last_error: Option<String>,
}

pub(super) fn coordinates_from(metadata: &Value) -> Result<Coordinates, sqlx::Error> {
    let mut coordinates: Coordinates = serde_json::from_value(
        metadata
            .get("coordinates")
            .cloned()
            .unwrap_or_else(|| json!({})),
    )
    .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
    if coordinates.normalize("") {
        return Ok(coordinates);
    }
    Err(sqlx::Error::Protocol(
        "Invalid canonical contact coordinates".to_owned(),
    ))
}

pub(super) fn display_name(metadata: &Value, title: &str, identities: &[Identity]) -> String {
    let name = |key| {
        metadata
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    name("display_name_override")
        .or_else(|| {
            identities
                .iter()
                .map(|identity| identity.display_name.as_str())
                .find(|value| !value.is_empty())
        })
        .or_else(|| name("display_name"))
        .unwrap_or_else(
            || match title.strip_prefix("Contact — ").unwrap_or(title).trim() {
                "" => title,
                value => value,
            },
        )
        .to_owned()
}

pub(super) async fn owner(db: &mut PgConnection, id: Uuid) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT owner_agent_id FROM public.memory_items WHERE id=$1 AND owner_agent_id IS NOT NULL
         AND deleted_at IS NULL AND source_managed AND managed_source_kind='messenger_contact'",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// A display name, another directory or an expired projection cannot authorize mail.
pub(crate) async fn is_known_mail_contact(
    db: &mut PgConnection,
    agent: i32,
    address: &str,
) -> Result<bool, sqlx::Error> {
    let Some(address) = super::mail_key::address_book_input(address) else {
        return Ok(false);
    };
    Ok(!known_addresses(db, agent, &[address]).await?.is_empty())
}

pub(super) async fn known_addresses(
    db: &mut PgConnection,
    agent: i32,
    addresses: &[String],
) -> Result<BTreeSet<String>, sqlx::Error> {
    Ok(sqlx::query_scalar(
        "SELECT lower(i.external_id) FROM public.memory_contact_identities i
          JOIN public.memory_items m ON m.id=i.contact_item_id AND m.owner_agent_id=i.owner_agent_id
          WHERE i.owner_agent_id=$1 AND m.deleted_at IS NULL AND i.identity_kind='messenger'
            AND i.namespace='mail' AND lower(i.external_id)=ANY($2)",
    )
    .bind(agent)
    .bind(addresses)
    .fetch_all(db)
    .await?
    .into_iter()
    .collect())
}

pub(super) async fn discovery(
    db: &mut PgConnection,
    agent: i32,
    limit: i64,
    offset: i64,
) -> Result<Vec<Discovery>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,agent_id,status,coordinate,contact_item_id,attempts,last_error FROM public.contact_discovery_jobs
         WHERE agent_id=$1 AND deleted_at IS NULL ORDER BY created_at DESC,id LIMIT $2 OFFSET $3",
    ).bind(agent).bind(limit).bind(offset).fetch_all(db).await
}

pub(super) async fn get(
    db: &mut PgConnection,
    agent: i32,
    id: Uuid,
) -> Result<Option<Contact>, sqlx::Error> {
    get_for_owners(db, Some(&[agent]), id).await
}

pub(super) async fn get_for_owners(
    db: &mut PgConnection,
    owners: Option<&[i32]>,
    id: Uuid,
) -> Result<Option<Contact>, sqlx::Error> {
    let cards = cards(db, owners, Some(&[id]), None, 1, 0).await?;
    Ok(with_links(db, cards).await?.pop())
}

/// Check the exact card-owner pairs on a receipt, independently of live
/// search order, display names or the number of linked memories.
pub(super) async fn visible_cards(
    db: &mut PgConnection,
    owners: Option<&[i32]>,
    observed: &BTreeMap<Uuid, i32>,
) -> Result<bool, sqlx::Error> {
    if observed.is_empty() {
        return Ok(true);
    }
    let ids = observed.keys().copied().collect::<Vec<_>>();
    let rows = sqlx::query_as::<_, (Uuid, i32)>(sqlx::AssertSqlSafe(format!(
        "SELECT contact.id,contact.owner_agent_id {CONTACTS} ORDER BY contact.id FOR SHARE"
    )))
    .bind(owners)
    .bind(&ids)
    .bind(None::<String>)
    .fetch_all(db)
    .await?;
    Ok(rows.len() == observed.len()
        && rows.iter().all(|(id, owner)| observed.get(id) == Some(owner)))
}

pub(super) async fn list(
    db: &mut PgConnection,
    agent: i32,
    query: &str,
    limit: i64,
    offset: i64,
) -> Result<ContactPage, sqlx::Error> {
    list_for_owners(db, Some(&[agent]), query, limit, offset).await
}

/// A None owner set must come from an explicit global delegation.
pub(super) async fn list_for_owners(
    db: &mut PgConnection,
    owners: Option<&[i32]>,
    query: &str,
    limit: i64,
    offset: i64,
) -> Result<ContactPage, sqlx::Error> {
    let needle = clean_space(query);
    let pattern = (!needle.is_empty()).then(|| format!("%{needle}%"));
    let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) {CONTACTS}")))
        .bind(owners)
        .bind(None::<&[Uuid]>)
        .bind(pattern.as_deref())
        .fetch_one(&mut *db)
        .await?;
    let items = if offset >= total {
        Vec::new()
    } else {
        let rows = cards(db, owners, None, pattern.as_deref(), limit, offset).await?;
        with_links(db, rows).await?
    };
    Ok(ContactPage {
        has_more: offset.saturating_add(items.len() as i64) < total,
        items,
        total,
        limit,
        offset,
    })
}

/// File listings need a single page and one optional look-ahead item, no count.
pub(super) async fn file_page(
    db: &mut PgConnection,
    agent: i32,
    query: &str,
    limit: i64,
    offset: i64,
) -> Result<Vec<Contact>, sqlx::Error> {
    let needle = clean_space(query);
    let pattern = (!needle.is_empty()).then(|| format!("%{needle}%"));
    let rows = cards(db, Some(&[agent]), None, pattern.as_deref(), limit, offset).await?;
    with_links(db, rows).await
}

pub(super) async fn identities(
    db: &mut PgConnection,
    agent: i32,
    id: Uuid,
) -> Result<Vec<Identity>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,identity_kind AS kind,namespace,external_id,display_name,galaris_user_id
         FROM public.memory_contact_identities WHERE contact_item_id=$1 AND owner_agent_id=$2
         ORDER BY identity_kind, namespace, external_id",
    )
    .bind(id)
    .bind(agent)
    .fetch_all(db)
    .await
}

pub(super) async fn selected(
    db: &mut PgConnection,
    agent: i32,
    contacts: &[Uuid],
) -> Result<Vec<Contact>, sqlx::Error> {
    let rows = selected_cards(db, agent, contacts).await?;
    with_links(db, rows).await
}

pub(super) async fn selected_cards(
    db: &mut PgConnection,
    agent: i32,
    contacts: &[Uuid],
) -> Result<Vec<Card>, sqlx::Error> {
    if contacts.is_empty() {
        return Ok(Vec::new());
    }
    cards(db, Some(&[agent]), Some(contacts), None, contacts.len() as i64, 0).await
}

const SCAN_PAGE: usize = 500;
const CARD_FIELDS: &str = "contact.id,contact.owner_agent_id,contact.title,contact.metadata,
                          contact.created_at,contact.updated_at";

/// Follow the directory's exact PostgreSQL ordering without walking previous
/// pages again. A scan lives only inside one owner operation.
pub(super) struct Scan {
    owner: i32,
    after: Option<(String, Uuid)>,
    done: bool,
}

pub(super) fn scan(owner: i32) -> Scan {
    Scan { owner, after: None, done: false }
}

impl Scan {
    pub(super) async fn next(
        &mut self,
        db: &mut PgConnection,
    ) -> Result<Option<Vec<Card>>, sqlx::Error> {
        if self.done {
            return Ok(None);
        }
        let rows = sqlx::query_as::<_, ContactRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {CARD_FIELDS} {CONTACTS}
             AND ($4::uuid IS NULL OR (lower(contact.title),contact.id)>(lower($5::text),$4))
             ORDER BY lower(contact.title),contact.id LIMIT $6"
        )))
        .bind(&[self.owner][..])
        .bind(None::<&[Uuid]>)
        .bind(None::<&str>)
        .bind(self.after.as_ref().map(|(_, id)| *id))
        .bind(self.after.as_ref().map(|(title, _)| title.as_str()))
        .bind(SCAN_PAGE as i64)
        .fetch_all(&mut *db)
        .await?;
        self.done = rows.len() < SCAN_PAGE;
        let Some(last) = rows.last() else { return Ok(None); };
        self.after = Some((last.title.clone(), last.id));
        Ok(Some(assemble(db, rows).await?))
    }
}

async fn cards(
    db: &mut PgConnection,
    owners: Option<&[i32]>,
    contact: Option<&[Uuid]>,
    pattern: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<Vec<Card>, sqlx::Error> {
    let rows = sqlx::query_as::<_, ContactRow>(sqlx::AssertSqlSafe(format!(
        "SELECT {CARD_FIELDS} {CONTACTS}
         ORDER BY lower(contact.title),contact.id LIMIT $4 OFFSET $5",
    ))).bind(owners).bind(contact).bind(pattern).bind(limit).bind(offset).fetch_all(&mut *db).await?;
    assemble(db, rows).await
}

async fn assemble(db: &mut PgConnection, rows: Vec<ContactRow>) -> Result<Vec<Card>, sqlx::Error> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let (page_ids, page_owners): (Vec<_>, Vec<_>) =
        rows.iter().map(|row| (row.id, row.owner_agent_id)).unzip();
    let mut identities: BTreeMap<Uuid, Vec<Identity>> = BTreeMap::new();
    for (contact_item_id,id,kind,namespace,external_id,display_name,galaris_user_id)
        in sqlx::query_as::<_, (Uuid,Uuid,String,String,String,String,Option<i32>)>(
            "SELECT contact_item_id,id,identity_kind,namespace,external_id,display_name,galaris_user_id
             FROM public.memory_contact_identities
             JOIN unnest($1::uuid[], $2::int[]) AS page(item,owner)
               ON page.item=contact_item_id AND page.owner=owner_agent_id
             ORDER BY identity_kind,namespace,external_id",
        ).bind(&page_ids).bind(&page_owners).fetch_all(&mut *db).await? {
        identities.entry(contact_item_id).or_default().push(Identity {id,kind,namespace,external_id,display_name,galaris_user_id});
    }
    rows.into_iter()
        .map(|row| {
            let identities = identities.remove(&row.id).unwrap_or_default();
            Ok(Card {
                memory_item_id: row.id,
                owner_agent_id: row.owner_agent_id,
                display_name: display_name(&row.metadata, &row.title, &identities),
                memory_title: row.title,
                identities,
                created_at: row.created_at,
                updated_at: row.updated_at,
                coordinates: coordinates_from(&row.metadata)?,
            })
        })
        .collect()
}

async fn with_links(db: &mut PgConnection, cards: Vec<Card>) -> Result<Vec<Contact>, sqlx::Error> {
    if cards.is_empty() {
        return Ok(Vec::new());
    }
    let (page_ids, page_owners): (Vec<_>, Vec<_>) =
        cards.iter().map(|row| (row.memory_item_id, row.owner_agent_id)).unzip();
    let counts: BTreeMap<Uuid, i64> = sqlx::query_as::<_, (Uuid,i64)>(
        "WITH page AS (SELECT * FROM unnest($1::uuid[], $2::int[]) AS contact(item,owner))
         SELECT contact_item_id,count(DISTINCT item_id) FROM (
            SELECT link.contact_item_id,link.item_id FROM public.memory_contact_items link
            JOIN page ON page.item=link.contact_item_id AND page.owner=link.owner_agent_id
            UNION ALL
            SELECT scope.contact_item_id,membership.item_id FROM public.memory_topic_contact_scopes scope
            JOIN public.memory_topic_contact_items membership ON membership.scope_id=scope.id
            JOIN page ON page.item=scope.contact_item_id AND page.owner=scope.owner_agent_id
         ) links GROUP BY contact_item_id",
    ).bind(page_ids).bind(page_owners).fetch_all(db).await?.into_iter().collect();
    Ok(cards.into_iter().map(|card| Contact {
        linked_memory_count: counts.get(&card.memory_item_id).copied().unwrap_or_default(),
        card,
    }).collect())
}
