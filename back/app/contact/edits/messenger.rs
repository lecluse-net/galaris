//! An inbound sender is evidence for an owner-private contact. A human edit
//! can pin the name or take over the entire identity list.
use super::*;
use sha2::{Digest, Sha256};

pub(crate) fn canonical_contact_user_id(namespace: &str, external_id: &str) -> Option<String> {
    if namespace == "mail" {
        mail_key::address_book_input(external_id)
    } else {
        Some(external_id.to_owned())
    }
}

fn projection_ref(owner: i32, namespace: &str, external: &str) -> String {
    let identity = json!([1, owner, namespace, external]);
    hex::encode(Sha256::digest(identity.to_string().as_bytes()))
}

fn bounded(value: &str) -> String {
    clean_space(value).chars().take(500).collect::<String>().trim_end().to_owned()
}

async fn by_source(
    db: &mut PgConnection,
    owner: i32,
    source: &str,
) -> Result<Option<Projection>, ApiError> {
    Ok(sqlx::query_as(
        "SELECT id,title,managed_source_ref,metadata FROM public.memory_items
         WHERE owner_agent_id=$1 AND provider_code='native' AND source_managed
           AND managed_source_kind='messenger_contact' AND managed_source_ref=$2
           AND deleted_at IS NULL FOR UPDATE",
    ).bind(owner).bind(source).fetch_optional(db).await?)
}

async fn attach(
    db: &mut PgConnection,
    owner: i32,
    contact: Uuid,
    namespace: &str,
    external: &str,
    name: &str,
    account: Option<i32>,
) -> Result<(), ApiError> {
    // A conflicting strong identity stays with its current owner. In
    // particular an observation is never authority to merge two contacts.
    sqlx::query(
        "INSERT INTO public.memory_contact_identities AS stored
          (id,owner_agent_id,contact_item_id,identity_kind,namespace,external_id,display_name,galaris_user_id)
         VALUES (gen_random_uuid(),$1,$2,$3,$4,$5,$6,$7)
         ON CONFLICT (owner_agent_id,identity_kind,namespace,external_id)
         DO UPDATE SET display_name=excluded.display_name,updated_at=now()
         WHERE stored.contact_item_id=excluded.contact_item_id AND excluded.display_name<>''
           AND stored.display_name IS DISTINCT FROM excluded.display_name",
    )
    .bind(owner).bind(contact)
    .bind(if account.is_some() { "galaris_user" } else { "messenger" })
    .bind(namespace).bind(external).bind(name).bind(account).execute(db).await?;
    Ok(())
}

/// The caller admits the human sender and owns the transaction, including
/// the journal links. Serialize with directory edits, merges and forgetting.
pub(crate) async fn observe_messenger(
    db: &mut PgConnection,
    owner: i32,
    namespace: &str,
    external_id: &str,
    display_name: &str,
    galaris_user_id: Option<i32>,
) -> Result<Uuid, ApiError> {
    let external = canonical_contact_user_id(namespace, external_id)
        .ok_or_else(|| invalid("Invalid Messenger email address."))?;
    if owner <= 0 || namespace.is_empty() || namespace != namespace.trim()
        || namespace.chars().count() > 512 || clean_space(&external).is_empty()
        || external.chars().count() > 512
    {
        return Err(invalid("Invalid Messenger contact identity."));
    }
    lock_directory(db, owner).await?;
    let account = galaris_user_id.map(|id| id.to_string());
    let (channel_id, account_id): (Option<Uuid>, Option<Uuid>) = sqlx::query_as(
        "SELECT
          (SELECT contact_item_id FROM public.memory_contact_identities
           WHERE owner_agent_id=$1 AND identity_kind='messenger' AND namespace=$2 AND external_id=$3),
          (SELECT contact_item_id FROM public.memory_contact_identities
           WHERE owner_agent_id=$1 AND identity_kind='galaris_user' AND namespace='galaris' AND external_id=$4)",
    ).bind(owner).bind(namespace).bind(&external).bind(&account).fetch_one(&mut *db).await?;

    // Prefer the channel, its original unmanaged projection, then a linked
    // user. A removed address gets a deterministic successor, never reinstatement.
    let mut source = projection_ref(owner, namespace, &external);
    let selected = if let Some(id) = channel_id {
        Some(lock_contact(db, owner, id).await?)
    } else {
        let mut existing = by_source(db, owner, &source).await?;
        if existing.as_ref().is_none_or(|p| p.metadata["identities_managed"] == true)
            && let Some(id) = account_id
        {
            existing = Some(lock_contact(db, owner, id).await?);
        } else {
            while let Some(previous) = existing.as_ref().filter(|p| p.metadata["identities_managed"] == true) {
                source = hex::encode(Sha256::digest(format!("{source}:{}", previous.id)));
                existing = by_source(db, owner, &source).await?;
            }
        }
        existing
    };
    if let Some(contact) = &selected {
        if contact.metadata["identities_managed"] == true {
            return Ok(contact.id);
        }
        source = contact.managed_source_ref.clone();
    }
    let id = selected.as_ref().map_or_else(Uuid::new_v4, |row| row.id);
    let observed = bounded(display_name);
    // An alias added by a merge may update its own evidence but cannot rename
    // the source projection or create a new item for the obsolete address.
    if selected.as_ref().is_none_or(|p|
        p.metadata["messaging_id"] == namespace && p.metadata["user_id"] == external
    ) {
        let create = selected.is_none();
        let mut metadata = selected.map_or_else(|| json!({}), |row| row.metadata);
        let fields = metadata.as_object_mut().ok_or_else(missing)?;
        let name = if observed.is_empty() {
            bounded(fields.get("display_name").and_then(Value::as_str).unwrap_or_default())
        } else {
            observed.clone()
        };
        fields.insert("projection_version".into(), json!(1));
        fields.insert("source_kind".into(), json!("messenger_contact"));
        fields.insert("messaging_id".into(), json!(namespace));
        fields.insert("user_id".into(), json!(external));
        fields.insert("display_name".into(), json!(name));
        fields.insert("memory_filename".into(), json!(format!("messenger-contact-{source}.json")));
        // An event without an account does not erase the previous linkage.
        // Only the account supplied by this event belongs in its search text.
        let previous = if let Some(account) = galaris_user_id {
            fields.insert("galaris_user_id".into(), json!(account));
            None
        } else {
            fields.remove("galaris_user_id")
        };
        let name = metadata["display_name_override"].as_str().filter(|s| !s.is_empty()).unwrap_or(&name);
        let presentation = if name.is_empty() { clean_space(&external) } else { clean_space(name) };
        let coordinates = directory::coordinates_from(&metadata)?;
        let (html, keywords) = projection::render(name, &[], &coordinates, &metadata)?;
        if let Some(value) = previous {
            metadata["galaris_user_id"] = value;
        }
        sync_contact_projection(db, ContactProjection {
            user: None, agent: owner, id, source_ref: &source,
            title: title(&presentation), metadata, html, keywords,
        }, create).await?;
    }
    if namespace != "internal" || account.is_none() {
        attach(db, owner, id, namespace, &external, &observed, None).await?;
    }
    if let Some(user) = account {
        attach(db, owner, id, "galaris", &user, &observed, galaris_user_id).await?;
    }
    Ok(id)
}

#[test]
fn messenger_contacts_keep_transport_ids_and_match_historical_sources() {
    assert_eq!(canonical_contact_user_id("mail", "Alex <ALEx@Example.org>").as_deref(), Some("alex@example.org"));
    assert!(canonical_contact_user_id("mail", "not-mail").is_none());
    assert_eq!(canonical_contact_user_id("matrix", " @Case:Example.org ").as_deref(), Some(" @Case:Example.org "));
    assert_eq!(bounded("  Example\n  Sender  "), "Example Sender");
    assert_eq!(bounded(&"é".repeat(501)).chars().count(), 500);
    assert_eq!(projection_ref(7, "telegram", "Sender:42"),
        "d6a64c6b2ac74707fe0557520bb7190e3c72e55e6a3f2c55cff7f6299e8ea92f");
}
