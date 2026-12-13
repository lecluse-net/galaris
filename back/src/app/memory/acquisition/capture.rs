//! Work captures use the same typed facts and graph projection as explicit
//! acquisitions. Keep their stable Python key and their contact boundary.
use super::*;
use crate::core::editorial::{redact_secrets, safe_text};
use serde_json::Map;

pub(super) struct Context {
    pub key: String,
    pub language: String,
    pub contact: Option<Uuid>,
    pub contradiction: Option<Uuid>,
    pub metadata: Map<String, Value>,
}

const CORRECTIONS: &[&str] = &[
    "correction",
    "contrairement",
    "n'est plus",
    "ne doit plus",
    "actually",
    "contrary",
    "no longer",
    "instead of",
];

pub(super) fn clean(payload: &Value) -> Option<Value> {
    let mut safe = payload.clone();
    safe.as_object_mut()?.remove("atomic_facts");
    for name in ["label", "objective", "answer"] {
        let field = safe[name].as_str()?;
        safe[name] = json!(redact_secrets(field)?);
    }
    if !safe_text(&safe.to_string()) {
        return None;
    }
    Some(safe)
}

fn scope(payload: &Value) -> Result<Option<Uuid>, InferenceError> {
    match &payload["contact_item_id"] {
        Value::Null => Ok(None),
        Value::String(value) => Uuid::parse_str(value).map(Some).map_err(|_| INVALID),
        _ => Err(INVALID),
    }
}

fn draft(agent: i32, contact: Option<Uuid>, mut fact: Value) -> Result<Draft, InferenceError> {
    if !fact.is_object() {
        return Err(INVALID);
    }
    if (fact.get("subject_ref").is_none() || fact["subject_ref"] == "")
        && let Some(id) = contact
    {
        fact["subject_ref"] = json!(format!("memory://{id}"));
    }
    Draft::parse(&json!({"fact":fact}), agent)
}

pub(super) fn checkpoint(
    agent: i32,
    payload: &Value,
    facts: Vec<Value>,
) -> Result<Value, InferenceError> {
    let contact = scope(payload)?;
    if facts.len() > 12 {
        return Err(INVALID);
    }
    let mut validated = Vec::new();
    for raw in facts {
        let value = draft(agent, contact, raw)?;
        validated.push(json!(value.fact));
    }
    Ok(Value::Array(validated))
}

async fn prior(
    tx: &mut Tx<'_>,
    agent: i32,
    contact: Option<Uuid>,
    draft: &Draft,
) -> Result<Option<(Uuid, i32)>, InferenceError> {
    let mut fact = json!(draft.fact);
    fact["version"] = json!(1);
    let matches: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT m.id,m.revision FROM public.memory_items m
         WHERE m.owner_agent_id=$1 AND m.node_kind='memory'
           AND NOT m.source_managed AND m.deleted_at IS NULL
           AND m.metadata->>'evidence_validator' IS NULL
           AND m.metadata->'atomic_fact'->>'subject_ref'=$2
           AND m.metadata->'atomic_fact'->>'predicate'=$3
           AND m.metadata->'atomic_fact'<>$4
           AND NOT EXISTS(SELECT FROM public.memory_contact_items c WHERE c.item_id=m.id
               AND (c.owner_agent_id<>$1 OR c.contact_item_id IS DISTINCT FROM $5))
           AND NOT EXISTS(SELECT FROM public.memory_topic_contact_items c
               JOIN public.memory_topic_contact_scopes s ON c.scope_id=s.id WHERE c.item_id=m.id
               AND (s.owner_agent_id<>$1 OR s.contact_item_id IS DISTINCT FROM $5))
         ORDER BY m.id LIMIT 2 FOR UPDATE",
    )
    .bind(agent)
    .bind(fact["subject_ref"].as_str())
    .bind(&draft.fact.predicate)
    .bind(&fact)
    .bind(contact)
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| InferenceError::Storage)?;
    Ok(match matches.as_slice() {
        [one] => Some(*one),
        _ => None,
    })
}

pub(super) async fn apply(
    tx: &mut Tx<'_>,
    work: Uuid,
    agent: i32,
    requester: i32,
    payload: &Value,
) -> Result<(), InferenceError> {
    let facts = payload["atomic_facts"]
        .as_array()
        .filter(|v| v.len() <= 12)
        .ok_or(INVALID)?;
    let contact = scope(payload)?;
    if let Some(id) = contact
        && !contact::reference::validate(tx, agent, id)
            .await
            .map_err(|_| InferenceError::Storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    let correction = ["objective", "answer"].iter().any(|field| {
        let text = payload[*field].as_str().unwrap_or_default().to_lowercase();
        CORRECTIONS.iter().any(|marker| text.contains(marker))
    });
    let french = payload["language"] == "fr";
    let label = payload["label"].as_str().unwrap_or_default().trim();
    let label = if !label.is_empty() {
        label
    } else if french {
        "Résultat du travail"
    } else {
        "Work outcome"
    };
    for (index, raw) in facts.iter().enumerate() {
        let draft = draft(agent, contact, raw.clone())?;
        let serialized = serde_json::to_string(&draft.fact).map_err(|_| INVALID)?;
        let key = digest(&format!("capture:{work}:{index}:{serialized}"));
        // A forgotten or rejected fact must never be recreated by replay.
        if sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.memory_candidates WHERE idempotency_key=$1)",
        )
        .bind(&key)
        .fetch_one(&mut **tx)
        .await
        .map_err(|_| InferenceError::Storage)?
        {
            continue;
        }
        if contact::acquisition::contains_coordinates(tx, &draft.fields())
            .await
            .map_err(|_| InferenceError::Storage)?
        {
            sqlx::query("INSERT INTO public.memory_candidates(id,agent_id,action,title,content,source_kind,source_ref,
                status,idempotency_key,metadata,reviewed_at) VALUES(gen_random_uuid(),$1,'skip','Contact coordinates omitted',
                'Contact coordinates belong in Contacts','work',$2,'rejected',$3,$4,statement_timestamp())
                ON CONFLICT(idempotency_key) DO NOTHING")
                .bind(agent).bind(format!("work:{work}")).bind(&key)
                .bind(json!({"resolution":"automatic","rejection_reason":"contact_coordinates"}))
                .execute(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
            continue;
        }
        validate_contacts(tx, agent, &draft).await?;
        validate_documents(tx, requester, agent, work, &draft, true).await?;
        let previous = if correction {
            prior(tx, agent, contact, &draft).await?
        } else {
            None
        };
        let mut metadata = Map::new();
        metadata.insert("capture_version".into(), json!(2));
        metadata.insert(
            "capture_label".into(),
            json!(label.chars().take(500).collect::<String>()),
        );
        metadata.insert("target_revision".into(), json!(previous.map(|p| p.1)));
        for field in ["tools_used", "message_platform", "message_group_id"] {
            metadata.insert(field.into(), payload[field].clone());
        }
        if let Some(contact) = contact {
            metadata.insert("scope_mode".into(), json!("contact"));
            metadata.insert("contact_item_id".into(), json!(contact));
        }
        let context = Context {
            key,
            language: payload["language"].as_str().ok_or(INVALID)?.to_owned(),
            contact,
            contradiction: previous.map(|p| p.0),
            metadata,
        };
        store_scoped(tx, agent, work, draft, french, None, Some(&context))
            .await
            .map_err(|_| InferenceError::Storage)?;
    }
    Ok(())
}
