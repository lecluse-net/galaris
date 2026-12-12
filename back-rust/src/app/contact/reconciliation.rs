//! Contact-owned reconciliation contract for Dream. Pairs are private to a
//! directory, with a stale-write fence over both snapshots and their evidence.

use serde::Serialize;
use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

use super::{
    comparison::{all, digest, fingerprint, name_key, similarity, snapshot},
    coordinates,
    directory::{self, Contact},
    discovery::contact_keys,
    edits,
    keys::Key,
};
use crate::core::{http::ApiError, params};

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

async fn counts(db: &mut PgConnection, owner: i32) -> Result<BTreeMap<Uuid, i64>, sqlx::Error> {
    Ok(sqlx::query_as::<_, (Uuid, i64)>(
        "SELECT contact_item_id,count(*) FROM public.contact_discovery_jobs
         WHERE agent_id=$1 AND status='success' AND deleted_at IS NULL
           AND contact_item_id IS NOT NULL GROUP BY contact_item_id",
    )
    .bind(owner)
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

fn ranked_name(contact: &Contact) -> String {
    let name = name_key(&contact.display_name);
    let mut words = name.split_whitespace().collect::<Vec<_>>();
    words.sort_unstable();
    words.join(" ")
}

// Enumerate a pair only in its first common block, without retaining a
// quadratic set of all pairs for a frequent surname.
async fn visit(
    db: &mut PgConnection,
    excluded: &BTreeSet<String>,
    mut accept: impl FnMut(&Contact, &Contact, String, f64) -> bool,
) -> Result<(), sqlx::Error> {
    let minimum = threshold(
        params::stored_value_in(&mut *db, THRESHOLD)
            .await?
            .as_deref(),
    )?;
    let region = coordinates::default_country(db).await?;
    let owners = sqlx::query_scalar::<_, i32>(
        "SELECT DISTINCT owner_agent_id FROM public.memory_items
         WHERE owner_agent_id IS NOT NULL AND source_managed AND deleted_at IS NULL
           AND managed_source_kind='messenger_contact' ORDER BY owner_agent_id",
    )
    .fetch_all(&mut *db)
    .await?;
    for owner in owners {
        let contacts = all(db, owner).await?;
        let evidence = counts(db, owner).await?;
        let names = contacts.iter().map(ranked_name).collect::<Vec<_>>();
        let hashes = contacts.iter().map(fingerprint).collect::<Vec<_>>();
        let keys = contacts
            .iter()
            .map(|c| contact_keys(c, region))
            .collect::<Result<Vec<_>, _>>()?;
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
                        (&hashes[a], contacts[a].memory_item_id),
                        (&hashes[b], contacts[b].memory_item_id),
                        minimum,
                        &evidence,
                    );
                    if excluded.contains(&key) {
                        continue;
                    }
                    let mut pair = [&contacts[a], &contacts[b]];
                    pair.sort_by_key(|c| (c.created_at, c.memory_item_id));
                    if !accept(pair[1], pair[0], key, ratio) {
                        return Ok(());
                    }
                }
            }
        }
    }
    Ok(())
}

pub(crate) async fn candidates(
    db: &mut PgConnection,
    excluded: &BTreeSet<String>,
    limit: usize,
) -> Result<Vec<Candidate>, sqlx::Error> {
    let mut results = Vec::new();
    visit(db, excluded, |source, target, key, similarity| {
        results.push(Candidate {
            agent_id: source.owner_agent_id,
            source_contact_item_id: source.memory_item_id,
            target_contact_item_id: target.memory_item_id,
            fingerprint: key,
            similarity,
            source: snapshot(source),
            target: snapshot(target),
        });
        results.len() < limit.max(1)
    })
    .await?;
    Ok(results)
}

pub(crate) async fn count(
    db: &mut PgConnection,
    excluded: &BTreeSet<String>,
) -> Result<usize, sqlx::Error> {
    let mut count = 0;
    visit(db, excluded, |_, _, _, _| {
        count += 1;
        true
    })
    .await?;
    Ok(count)
}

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

pub(crate) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    item: &Candidate,
) -> Result<bool, ApiError> {
    let owner = item.agent_id;
    edits::lock_directory(tx, owner).await?;
    let from = item.source_contact_item_id;
    let to = item.target_contact_item_id;
    let locked = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM public.memory_items WHERE owner_agent_id=$1 AND id IN ($2,$3)
           AND source_managed AND managed_source_kind='messenger_contact' AND deleted_at IS NULL
           ORDER BY id FOR UPDATE",
    )
    .bind(owner)
    .bind(from)
    .bind(to)
    .fetch_all(&mut **tx)
    .await?;
    if locked.len() != 2 {
        return Ok(false);
    }
    let source = directory::get(tx, owner, from)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    let target = directory::get(tx, owner, to)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    let values = params::lock_stored_values(tx, &[THRESHOLD]).await?;
    let minimum = threshold(values.get(THRESHOLD).and_then(|v| v.as_deref()))?;
    if snapshot(&source) != item.source
        || snapshot(&target) != item.target
        || item.similarity < minimum
        || pair_key(
            (&fingerprint(&source), from),
            (&fingerprint(&target), to),
            minimum,
            &counts(tx, owner).await?,
        ) != item.fingerprint
    {
        return Ok(false);
    }
    edits::merge(tx, None, owner, from, to).await?;
    Ok(true)
}
