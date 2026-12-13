use super::*;
use pulldown_cmark::{Event, Options, Parser, html};

fn content(row: &Record) -> Result<(String, String), sqlx::Error> {
    let source = match row.metadata["media_type"]
        .as_str()
        .unwrap_or("text/markdown")
    {
        "text/html" => row.content.clone(),
        "text/plain" => format!("<p>{}</p>", escape_text(&row.content).replace('\n', "<br>")),
        "text/markdown" => {
            let mut out = String::new();
            let events =
                Parser::new_ext(&row.content, Options::ENABLE_TABLES).map(|event| match event {
                    Event::Html(s) | Event::InlineHtml(s) => Event::Text(s),
                    event => event,
                });
            html::push_html(&mut out, events);
            out
        }
        _ => return Err(pending()),
    };
    let html = normalize_fragment(source.trim(), Profile::RichText, true).map_err(|_| pending())?;
    let visible = parse_fragment(&html, Profile::RichText, true)
        .and_then(|v| v.visible_text())
        .map_err(|_| pending())?;
    if visible.is_empty() || !safe_text(&visible) {
        return Err(pending());
    }
    Ok((html, visible))
}

pub(super) async fn create(
    db: &mut PgConnection,
    row: &mut Record,
    words: Vec<String>,
    merge: bool,
) -> Result<(Uuid, bool), sqlx::Error> {
    if (row.action == "create" && row.target_item_id.is_some() && !merge)
        || !row.metadata["valid_from"].is_null()
        || !row.metadata["valid_until"].is_null()
        || !row.metadata["filename"].is_null()
        || [
            ("provider_code", "native"),
            ("content_type", "text"),
            ("visibility", "private"),
        ]
        .iter()
        .any(|&(key, expected)| !row.metadata[key].is_null() && row.metadata[key] != expected)
    {
        return Err(pending());
    }
    let (html, visible) = content(row)?;
    row.content = html;
    row.metadata["media_type"] = json!("text/html");
    let hash = digest(&row.content);
    let meta = &row.metadata;
    let mut extra = meta["item_metadata"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    if extra.contains_key("evidence_validator") || extra.contains_key("memory_role") {
        return Err(pending());
    }
    if let Some(language) = meta["language"]
        .as_str()
        .map(|s| s.trim().to_ascii_lowercase())
        && matches!(language.as_str(), "en" | "fr")
    {
        extra.insert("language".into(), json!(language));
    }
    let temporal = (!meta["temporal"].is_null()).then_some(&meta["temporal"]);
    if temporal
        .is_some_and(|t| crate::app::memory::browse::calendar_match::canonical_anchor(t).is_none())
    {
        return Err(pending());
    }
    let atom = if !meta["atomic_fact"].is_null() {
        let draft = Draft::parse(
            &json!({"fact":meta["atomic_fact"],"temporal":meta["temporal"]}),
            row.agent_id,
        )
        .map_err(|_| pending())?;
        if !draft.contacts.is_empty() || !draft.documents.is_empty() {
            return Err(pending());
        }
        let mut atom = json!(draft.fact);
        atom["version"] = json!(1);
        if extra.get("atomic_fact") != Some(&atom) {
            return Err(pending());
        }
        Some(atom)
    } else {
        if extra.contains_key("atomic_fact") {
            return Err(pending());
        }
        None
    };
    let previous = if row.action == "contradict" {
        None
    } else if merge {
        row.target_item_id
    } else {
        sqlx::query_scalar(
            "SELECT m.id FROM public.memory_items m
            WHERE m.owner_agent_id=$1 AND m.node_kind='memory' AND m.deleted_at IS NULL
              AND NOT m.source_managed AND m.temporal IS NOT DISTINCT FROM $2::jsonb
              AND m.valid_from IS NULL AND m.valid_until IS NULL
              AND (($3::jsonb IS NULL AND m.content_hash=$4 AND NOT (m.metadata ? 'atomic_fact'))
                 OR m.metadata->'atomic_fact'=$3)
              AND NOT EXISTS(SELECT FROM public.memory_contact_items c WHERE c.item_id=m.id)
              AND NOT EXISTS(SELECT FROM public.memory_topic_contact_items c WHERE c.item_id=m.id)
            ORDER BY m.created_at,m.id LIMIT 1 FOR UPDATE",
        )
        .bind(row.agent_id)
        .bind(temporal)
        .bind(&atom)
        .bind(&hash)
        .fetch_optional(&mut *db)
        .await?
    };
    let id = if let Some(id) = previous {
        items::head(db, id, Some(row.agent_id), false)
            .await?
            .ok_or_else(pending)?;
        if atom.is_some() && !merge {
            row.metadata["deduplication_decision"] = json!("merge");
            row.metadata["deduplication_kind"] = json!("exact_atomic_fact");
        }
        id
    } else {
        let id = Uuid::new_v4();
        let title: String = visible.chars().take(120).collect();
        let words = keywords(&words);
        let semantic = fingerprint(&hash, &title, &words, "text", "text/html", "");
        sqlx::query(
            "INSERT INTO public.memory_items
            (id,owner_agent_id,resource_id,content,title,content_type,media_type,
            content_profile_version,content_hash,semantic_fingerprint,search_text,
            size_bytes,keywords,temporal,metadata,read_only)
            VALUES($1,$2,$3,$4,$5,'text','text/html',1,$6,$7,$8,$9,$10,$11,$12,$13)",
        )
        .bind(id)
        .bind(row.agent_id)
        .bind(Uuid::new_v4().to_string())
        .bind(&row.content)
        .bind(title)
        .bind(&hash)
        .bind(&semantic)
        .bind(visible)
        .bind(row.content.len() as i64)
        .bind(json!(words))
        .bind(temporal)
        .bind(Value::Object(extra))
        .bind(meta["read_only"] == true)
        .execute(&mut *db)
        .await?;
        snapshot_revision(db, id, Some(row.agent_id)).await?;
        stage_index(db, id, &semantic).await?;
        id
    };
    if row.action == "create" {
        row.target_item_id = Some(id);
    }
    source(db, row, id, &hash).await?;
    Ok((id, previous.is_some()))
}

async fn source(
    db: &mut PgConnection,
    row: &Record,
    item: Uuid,
    hash: &str,
) -> Result<(), sqlx::Error> {
    let parse = |prefix: &str| {
        row.source_ref
            .strip_prefix(prefix)?
            .split(':')
            .next()?
            .parse::<Uuid>()
            .ok()
    };
    let (work, round) = match row.source_kind.as_str() {
        "work" | "work_outcome" => (parse("work:"), None),
        "conversation_round" => (None, parse("conversation_round:")),
        _ => (None, None),
    };
    sqlx::query("INSERT INTO public.memory_sources(id,item_id,source_kind,source_ref,excerpt,content_hash,
            metadata,work_id,conversation_round_id)
        VALUES(gen_random_uuid(),$1,$2,$3,left($4,1000),$5,$6,
            (SELECT id FROM public.work WHERE id=$7 AND agent_id=$9),
            (SELECT id FROM public.conversation_rounds WHERE id=$8))
        ON CONFLICT(item_id,source_kind,source_ref) DO UPDATE
        SET work_id=coalesce(memory_sources.work_id,excluded.work_id),
            conversation_round_id=coalesce(memory_sources.conversation_round_id,excluded.conversation_round_id)")
        .bind(item).bind(&row.source_kind).bind(&row.source_ref).bind(&row.content)
        .bind(hash).bind(&row.metadata).bind(work).bind(round).bind(row.agent_id).execute(&mut *db).await?;
    sqlx::query("UPDATE public.memory_items SET old_at=NULL,old_reason=NULL WHERE id=$1 AND old_at IS NOT NULL")
        .bind(item).execute(db).await?;
    Ok(())
}

pub(super) async fn update(
    db: &mut PgConnection,
    row: &mut Record,
    mut words: Vec<String>,
) -> Result<Uuid, sqlx::Error> {
    let id = row.target_item_id.ok_or_else(pending)?;
    let head = items::head(db, id, Some(row.agent_id), true)
        .await?
        .ok_or_else(pending)?;
    let enrich = row.metadata["memory_extraction_action"] == "ENRICH";
    if head.read_only
        || !row.metadata["atomic_fact"].is_null()
        || ((enrich || !row.metadata["target_revision"].is_null())
            && row.metadata["target_revision"] != head.revision)
    {
        return Err(pending());
    }
    let (old_meta, old_temporal): (Value, Option<Value>) =
        sqlx::query_as("SELECT metadata,temporal FROM public.memory_items WHERE id=$1")
            .bind(id)
            .fetch_one(&mut *db)
            .await?;
    if !old_meta["atomic_fact"].is_null()
        || (enrich && row.metadata["temporal"] != old_temporal.clone().unwrap_or_default())
    {
        return Err(pending());
    }
    let (html, mut visible) = content(row)?;
    row.content = html;
    row.metadata["media_type"] = json!("text/html");
    let mut body = row.content.clone();
    if enrich {
        let combined = format!("{}\n{}", head.content.ok_or_else(pending)?, body);
        body = normalize_fragment(&combined, Profile::RichText, true).map_err(|_| pending())?;
        visible = parse_fragment(&body, Profile::RichText, true)
            .and_then(|v| v.visible_text())
            .map_err(|_| pending())?;
        if !safe_text(&visible)
            || contact::acquisition::contains_coordinates(db, &[&body, &visible]).await?
        {
            return Err(pending());
        }
        let mut old: Vec<String> =
            serde_json::from_value(head.keywords.clone()).map_err(|_| pending())?;
        old.append(&mut words);
        words = old;
    }
    let words = keywords(&words);
    let mut meta = old_meta.clone();
    if let Some(language) = row.metadata["language"]
        .as_str()
        .map(|s| s.trim().to_ascii_lowercase())
        && matches!(language.as_str(), "en" | "fr")
    {
        meta["language"] = json!(language);
    }
    let temporal = match row.metadata.get("temporal") {
        None => old_temporal.clone(),
        Some(Value::Null) => None,
        Some(t) if crate::app::memory::browse::calendar_match::canonical_anchor(t).is_some() => {
            Some(t.clone())
        }
        _ => return Err(pending()),
    };
    let hash = digest(&body);
    if head.content_hash != hash
        || head.keywords != json!(words)
        || meta != old_meta
        || temporal != old_temporal
    {
        let title: String = visible.chars().take(120).collect();
        let semantic = fingerprint(&hash, &title, &words, "text", "text/html", "");
        sqlx::query("UPDATE public.memory_items SET revision=revision+1,lock_version=lock_version+1,
            resource_id=CASE WHEN content_hash<>$2 THEN $3 ELSE resource_id END,content_hash=$2,
            content=$4,title=$5,search_text=$6,semantic_fingerprint=$7,size_bytes=$8,keywords=$9,
            metadata=$10,temporal=$11,old_at=NULL,old_reason=NULL,updated_at=clock_timestamp() WHERE id=$1")
            .bind(id).bind(&hash).bind(Uuid::new_v4().to_string()).bind(&body).bind(title)
            .bind(visible).bind(&semantic).bind(body.len() as i64).bind(json!(words)).bind(meta).bind(temporal)
            .execute(&mut *db).await?;
        snapshot_revision(db, id, Some(row.agent_id)).await?;
        stage_index(db, id, &semantic).await?;
    }
    sqlx::query(
        "UPDATE public.memory_findings SET status='obsolete',resolved_at=clock_timestamp()
        WHERE primary_item_id=$1 AND kind='aging' AND status='pending'",
    )
    .bind(id)
    .execute(&mut *db)
    .await?;
    source(db, row, id, &hash).await?;
    Ok(id)
}

fn keywords(words: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    words
        .iter()
        .map(|w| w.trim().chars().take(100).collect::<String>())
        .filter(|s| !s.is_empty() && seen.insert(s.chars().default_case_fold().collect::<String>()))
        .take(50)
        .collect()
}
