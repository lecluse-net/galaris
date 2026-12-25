//! Contact-owned reconciliation contract for Dream. Pairs are private to a
//! directory, with a stale-write fence over both snapshots and their evidence.

use serde::Serialize;
use serde_json::Value;
use sqlx::PgConnection;
#[cfg(test)]
use sqlx::{Postgres, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

use super::{
    comparison::{digest, fingerprint, name_key, similarity, snapshot},
    coordinates,
    directory::{self, Card},
    discovery::contact_keys,
    keys::Key,
};
use crate::core::params;
#[cfg(test)]
use {super::edits, crate::core::http::ApiError};

const THRESHOLD: &str = "MEMORY_DUPLICATE_SIMILARITY_THRESHOLD";

#[derive(Serialize)]
pub(crate) struct Candidate {
    pub(crate) agent_id: i32,
    pub(crate) source_contact_item_id: Uuid,
    pub(crate) target_contact_item_id: Uuid,
    pub(crate) fingerprint: String,
    pub(crate) similarity: f64,
    pub(crate) source: Value,
    pub(crate) target: Value,
}

fn threshold(stored: Option<&str>) -> Result<f64, sqlx::Error> {
    params::normalized_runtime_value(THRESHOLD, stored)
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| sqlx::Error::Protocol("Invalid Memory duplicate threshold".into()))
}

async fn counts(db: &mut PgConnection, owner: i32, contacts: Option<&[Uuid]>) -> Result<BTreeMap<Uuid, i64>, sqlx::Error> {
    Ok(sqlx::query_as::<_, (Uuid, i64)>(
        "SELECT contact_item_id,count(*) FROM public.contact_discovery_jobs
         WHERE agent_id=$1 AND status='success' AND deleted_at IS NULL
           AND contact_item_id IS NOT NULL AND ($2::uuid[] IS NULL OR contact_item_id=ANY($2))
         GROUP BY contact_item_id",
    )
    .bind(owner).bind(contacts)
    .fetch_all(db)
    .await?
    .into_iter()
    .collect())
}

fn pair_key(
    left: (&str, Uuid),
    right: (&str, Uuid),
    threshold: f64,
    counts: &BTreeMap<Uuid, i64>,
) -> String {
    let mut hashes = [left.0, right.0];
    hashes.sort_unstable();
    let mut ids = [left.1, right.1];
    ids.sort_unstable();
    let [a, b] = ids;
    let [first, second] = hashes;
    let [c1, c2] = ids.map(|id| counts.get(&id).copied().unwrap_or_default());
    digest(&format!(
        "contact-reconcile-v2:['{first}', '{second}']:[('{a}', {c1}), ('{b}', {c2})]:{threshold:?}"
    ))
}

#[derive(Eq, PartialEq, Ord, PartialOrd)]
enum Block<'a> {
    Coordinate(&'a Key),
    Word(&'a str),
}

fn ranked_name(contact: &Card) -> String {
    let name = name_key(&contact.display_name);
    let mut words = name.split_whitespace().collect::<Vec<_>>();
    words.sort_unstable();
    words.join(" ")
}

type CountUnhandled = for<'a> fn(
    &'a mut PgConnection,
    &'a [String],
) -> futures_util::future::BoxFuture<'a, Result<i64, sqlx::Error>>;

enum Selection<'a> {
    #[cfg_attr(not(test), expect(dead_code, reason = "The live Dream scan counts pairs without collecting private contact snapshots"))]
    Candidates {
        excluded: &'a BTreeSet<String>,
        limit: usize,
        items: &'a mut Vec<Candidate>,
    },
    Count(CountUnhandled),
}

// Enumerate each pair in its first common block. Counting asks Dream about
// batches of live fingerprints, never a copy of the complete receipt journal.
async fn visit(db: &mut PgConnection, mut selection: Selection<'_>) -> Result<i64, sqlx::Error> {
    let settings = params::stored_values_in(&mut *db, &[THRESHOLD, coordinates::LOCALIZATION]).await?;
    let minimum = threshold(settings.get(THRESHOLD).and_then(Option::as_deref))?;
    let region = coordinates::configured_country(&settings);
    let mut total = 0;
    let mut pending = Vec::new();
    let owners = sqlx::query_scalar::<_, i32>(
        "SELECT owner_agent_id FROM public.memory_items
         WHERE owner_agent_id IS NOT NULL AND source_managed AND deleted_at IS NULL
           AND managed_source_kind='messenger_contact' GROUP BY owner_agent_id HAVING count(*)>1 ORDER BY owner_agent_id",
    )
    .fetch_all(&mut *db)
    .await?;
    for owner in owners {
        let mut scan = directory::scan(owner);
        let mut contacts = Vec::new();
        let mut ids = Vec::new();
        let mut names = Vec::new();
        let mut hashes = Vec::new();
        let mut keys = Vec::new();
        while let Some(page) = scan.next(db).await? {
            for card in page {
                ids.push(card.memory_item_id);
                names.push(ranked_name(&card));
                hashes.push(fingerprint(&card));
                keys.push(contact_keys(&card, region)?);
                if matches!(&selection, Selection::Candidates { .. }) {
                    contacts.push(card);
                }
            }
        }
        let evidence = counts(db, owner, None).await?;
        let mut blocks = Vec::new();
        let mut buckets = BTreeMap::<_, Vec<usize>>::new();
        for (index, name) in names.iter().enumerate() {
            let words = name
                .split_whitespace()
                .filter(|w| w.chars().count() > 1)
                .map(Block::Word);
            let block = words
                .chain(keys[index].iter().map(Block::Coordinate))
                .collect::<BTreeSet<_>>();
            blocks.push(block);
        }
        for (index, block) in blocks.iter().enumerate() {
            for key in block {
                buckets.entry(key).or_default().push(index);
            }
        }
        for (block, bucket) in buckets {
            for (position, &a) in bucket.iter().enumerate() {
                for &b in &bucket[position + 1..] {
                    if blocks[a].intersection(&blocks[b]).next() != Some(block) {
                        continue;
                    }
                    let ratio = if keys[a].is_disjoint(&keys[b]) {
                        similarity(&names[a], &names[b])
                    } else {
                        1.0
                    };
                    if ratio < minimum {
                        continue;
                    }
                    let key = pair_key(
                        (&hashes[a], ids[a]),
                        (&hashes[b], ids[b]),
                        minimum,
                        &evidence,
                    );
                    match &mut selection {
                        Selection::Count(count) => {
                            pending.push(key);
                            if pending.len() == 500 {
                                total += count(db, &pending).await?;
                                pending.clear();
                            }
                        }
                        Selection::Candidates { excluded, limit, items } => {
                            if excluded.contains(&key) {
                                continue;
                            }
                            let mut pair = [&contacts[a], &contacts[b]];
                            pair.sort_by_key(|c| (c.created_at, c.memory_item_id));
                            let [target, source] = pair;
                            items.push(Candidate {
                                agent_id: owner,
                                source_contact_item_id: source.memory_item_id,
                                target_contact_item_id: target.memory_item_id,
                                fingerprint: key,
                                similarity: ratio,
                                source: snapshot(source),
                                target: snapshot(target),
                            });
                            if items.len() >= *limit {
                                return Ok(total);
                            }
                        }
                    }
                }
            }
        }
    }
    if let Selection::Count(count) = selection && !pending.is_empty() {
        total += count(db, &pending).await?;
    }
    Ok(total)
}

#[cfg(test)]
pub(crate) async fn candidates(
    db: &mut PgConnection,
    excluded: &BTreeSet<String>,
    limit: usize,
) -> Result<Vec<Candidate>, sqlx::Error> {
    let mut items = Vec::new();
    visit(db, Selection::Candidates { excluded, limit: limit.max(1), items: &mut items }).await?;
    Ok(items)
}

pub(crate) async fn count(
    db: &mut PgConnection,
    count_unhandled: CountUnhandled,
) -> Result<i64, sqlx::Error> {
    visit(db, Selection::Count(count_unhandled)).await
}

#[cfg(test)]
pub(crate) async fn evidence(
    db: &mut PgConnection,
    item: &Candidate,
) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object('contact',contact_item_id,'coordinate',coordinate,
              'context',context,'source_kind',source_kind,'source_ref',source_ref)
         FROM public.contact_discovery_jobs WHERE agent_id=$1 AND contact_item_id IN ($2,$3)
           AND status='success' AND deleted_at IS NULL ORDER BY created_at DESC LIMIT 10",
    )
    .bind(item.agent_id)
    .bind(item.source_contact_item_id)
    .bind(item.target_contact_item_id)
    .fetch_all(db)
    .await
}

#[cfg(test)]
pub(crate) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    item: &Candidate,
) -> Result<bool, ApiError> {
    let owner = item.agent_id;
    edits::lock_directory(tx, owner).await?;
    let from = item.source_contact_item_id;
    let to = item.target_contact_item_id;
    let Some((locked_source, locked_target)) = edits::lock_pair(tx, owner, from, to).await? else {
        return Ok(false);
    };
    let pair = directory::selected_cards(tx, owner, &[from, to]).await?;
    let card = |id| pair.iter().find(|row| row.memory_item_id == id).ok_or(sqlx::Error::RowNotFound);
    let source = card(from)?;
    let target = card(to)?;
    let values = params::lock_stored_values(tx, &[THRESHOLD]).await?;
    let minimum = threshold(values.get(THRESHOLD).and_then(|v| v.as_deref()))?;
    if snapshot(source) != item.source
        || snapshot(target) != item.target
        || item.similarity < minimum
        || pair_key(
            (&fingerprint(source), from),
            (&fingerprint(target), to),
            minimum,
            &counts(tx, owner, Some(&[from, to])).await?,
        ) != item.fingerprint
    {
        return Ok(false);
    }
    edits::merge_locked(tx, None, owner, locked_source, locked_target).await?;
    Ok(true)
}
