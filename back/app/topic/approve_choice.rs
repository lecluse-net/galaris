//! Apply an approved message Topic in the same transaction as the Chat receipt.

use galaris_database::{Error, PgRow, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dream::topic_choice::MessageProposal;
use galaris_editorial::latin_mark_folded_words;
use galaris_i18n::{default_language, resolve_language, t};
use galaris_memory::topic_source_projection::{self as memory, Source};
use galaris_storage::legacy_read::native_resource_id;
use serde::Deserialize;
use serde_json::{Value, json};

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProposedTopic {
    action: String,
    topic_id: String,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    keywords: Vec<String>,
    confidence: Option<f64>,
    #[serde(default, rename = "reason")]
    _reason: String,
}

/// The caller already proved the live Chat dialogue and the proposal and
/// locked Room, Choice and source. No provider or other external work occurs
/// here. An intervening assignment wins over this delayed approval.
pub(super) async fn apply(
    tx: &mut Tx<'_>,
    settings: &Settings,
    proposal: &MessageProposal,
) -> Result<(), Error> {
    if proposal.topic.is_some() || proposal.pinned_topic.is_some() || proposal.overridden {
        return Ok(());
    }
    let decision: ProposedTopic = serde_json::from_value(proposal.prepared["decision"].clone())
        .map_err(|_| Error::Protocol("invalid sealed Topic proposal".into()))?;
    let topic = native_resource_id(&decision.topic_id)
        .map_err(|_| Error::Protocol("invalid sealed Topic identity".into()))?;
    if decision.action != "create"
        || topic != decision.topic_id
        || decision.title.trim().is_empty()
        || decision.title.chars().count() > 500
        || decision.description.chars().count() > 4_000
        || decision.keywords.len() > 20
        || decision
            .keywords
            .iter()
            .any(|keyword| keyword.chars().count() > 80)
        || decision
            .confidence
            .is_some_and(|confidence| !(0.0..=1.0).contains(&confidence))
    {
        return Err(Error::Protocol("invalid sealed Topic fields".into()));
    }
    let configured = galaris_params::instance_default_language(tx).await?;
    let default = default_language(configured.as_deref());
    let language = resolve_language(None, proposal.prepared["language"].as_str(), default);

    let key = latin_mark_folded_words(&decision.title);
    // Same advisory key as Python's create_from_classification. Use the
    // original ranking, not an approximate text-search or embedding match.
    let existing = if key.is_empty() {
        None
    } else {
        query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(&key)
            .execute(&mut **tx)
            .await?;
        by_title(tx, &key).await?
    };
    let existing = match existing {
        Some(row) => Some(row),
        None => lock_topic(tx, &topic).await?,
    };
    let row = if let Some(row) = existing {
        row
    } else {
        query(
            "INSERT INTO public.topics(id,title,description,keywords,metadata,created_by,updated_by)
             VALUES($1::text::uuid,$2,$3,$4,$5,$6,$6)
             RETURNING id::text,title,description,keywords,metadata->>'language' AS language,memory_item_id::text",
        ).bind(&topic).bind(decision.title.trim()).bind(decision.description.trim()).bind(json!(decision.keywords))
            .bind(json!({"created_by":"dream","classification_confidence":decision.confidence,"language":language.code()}))
            .bind(proposal.requester)
            .fetch_one(&mut **tx).await?
    };
    let final_topic: &str = row.try_get("id")?;
    let saved_language: Option<&str> = row.try_get("language")?;
    let saved_language = resolve_language(None, saved_language, default);
    let keywords = serde_json::from_value::<Vec<String>>(row.try_get::<Value, _>("keywords")?)
        .map_err(|_| Error::Protocol("invalid canonical Topic keywords".into()))?;
    let old: Option<&str> = row.try_get("memory_item_id")?;
    let projection = memory::publish(
        tx,
        settings,
        Source {
            topic: final_topic,
            title: row.try_get("title")?,
            description: row.try_get("description")?,
            keywords: &keywords,
            language: saved_language.code(),
            keywords_label: t("topic.memory.keywords", saved_language, default),
            pointed: old,
            actor: proposal.requester,
        },
    )
    .await?;
    if old != Some(projection.as_str()) {
        query(
            "UPDATE public.topics SET memory_item_id=$2::text::uuid,revision=revision+1,
                      updated_at=clock_timestamp(),updated_by=$3 WHERE id=$1::text::uuid",
        )
        .bind(final_topic)
        .bind(&projection)
        .bind(proposal.requester)
        .execute(&mut **tx)
        .await?;
    }
    propagate(tx, proposal, final_topic).await
}

async fn lock_topic(tx: &mut Tx<'_>, id: &str) -> Result<Option<PgRow>, Error> {
    query(
        "SELECT id::text,title,description,keywords,metadata->>'language' AS language,memory_item_id::text
         FROM public.topics WHERE id=$1::text::uuid AND deleted_at IS NULL FOR NO KEY UPDATE",
    ).bind(id).fetch_optional(&mut **tx).await
}

async fn by_title(tx: &mut Tx<'_>, wanted: &str) -> Result<Option<PgRow>, Error> {
    let titles = query(
        "SELECT id::text,title FROM public.topics WHERE deleted_at IS NULL ORDER BY created_at,id",
    )
    .fetch_all(&mut **tx)
    .await?;
    for candidate in titles {
        if latin_mark_folded_words(candidate.try_get("title")?) != wanted {
            continue;
        }
        if let Some(row) = lock_topic(tx, candidate.try_get("id")?).await?
            && latin_mark_folded_words(row.try_get("title")?) == wanted
        {
            return Ok(Some(row));
        }
    }
    Ok(None)
}

async fn propagate(tx: &mut Tx<'_>, proposal: &MessageProposal, topic: &str) -> Result<(), Error> {
    let changed = query(
        "UPDATE public.messenger_messages SET topic_id=$2::text::uuid
         WHERE id=$1::text::uuid AND topic_id IS NULL AND NOT topic_overridden AND deleted_at IS NULL",
    ).bind(&proposal.source).bind(topic).execute(&mut **tx).await?.rows_affected();
    if changed != 1 {
        return Err(Error::Protocol(
            "Topic approval lost the source assignment fence".into(),
        ));
    }
    let rounds = query_scalar::<_, String>(
        "UPDATE public.conversation_rounds r
            SET topic_id=$2::text::uuid,contact_memory_item_id=coalesce(r.contact_memory_item_id,$4::text::uuid)
          FROM public.conversation_round_messages source
          WHERE source.message_id=$1::text::uuid AND source.role='input' AND r.id=source.round_id
            AND r.room_id=$3::text::uuid AND r.topic_id IS NULL
            AND NOT EXISTS (SELECT FROM public.conversation_round_messages newer
             WHERE newer.round_id=r.id AND newer.role='input' AND newer.sequence>source.sequence)
          RETURNING r.id::text",
    ).bind(&proposal.source).bind(topic).bind(&proposal.room).bind(&proposal.contact)
        .fetch_all(&mut **tx).await?;
    if !rounds.is_empty() {
        query(
            "UPDATE public.messenger_messages m
                SET topic_id=$1::text::uuid,contact_memory_item_id=coalesce(m.contact_memory_item_id,$6::text::uuid)
              FROM public.conversation_round_messages output
              WHERE output.round_id=ANY($2::text[]::uuid[]) AND output.role='output' AND output.message_id=m.id
                AND m.messenger_room_id=$3::text::uuid AND m.connection_id=$4 AND m.service_id=$5
                AND m.direction='outbound' AND m.topic_id IS NULL AND NOT m.topic_overridden AND m.deleted_at IS NULL",
        ).bind(topic).bind(&rounds).bind(&proposal.room).bind(proposal.connection).bind(proposal.service)
            .bind(&proposal.contact).execute(&mut **tx).await?;
    }
    query(
        "UPDATE public.tasks AS task
            SET topic_id=$1::text::uuid,contact_memory_item_id=coalesce(task.contact_memory_item_id,$4::text::uuid)
          WHERE task.topic_id IS NULL AND task.deleted_at IS NULL AND (
            task.messenger_message_id=$2::text::uuid OR EXISTS(
               SELECT FROM public.conversation_task_links link
                 WHERE link.task_id=task.id AND link.round_id=ANY($3::text[]::uuid[])
            ))",
    ).bind(topic).bind(&proposal.source).bind(&rounds).bind(&proposal.contact).execute(&mut **tx).await?;
    Ok(())
}
