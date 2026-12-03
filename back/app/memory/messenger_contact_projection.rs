//! Reconstitute an agent-private contact within the caller's transaction.
//!
//! The caller owns proof of the canonical inbound sender. This module owns the
//! projection, strong identities and search intent. It does not expose a live
//! observation route, a transport, or an arbitrary DbAdmin write command.

use std::{collections::{BTreeMap, BTreeSet}, fmt, sync::LazyLock};

use galaris_database::{Error, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::sql_diagnostic;
use galaris_editorial::{Format, Profile, convert_to_html, visible_text};
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::agent_source_projection::redact;
use crate::contact_casefold::casefold;

const SOURCE: &str = "messenger_contact";
const VERSION: i32 = 1;

pub struct Observation<'a> {
    pub owner_agent_id: i32,
    pub messaging_id: &'a str,
    /// Already canonicalized by the transport, especially for Mail.
    pub canonical_user_id: &'a str,
    pub display_name: &'a str,
    pub galaris_user_id: Option<i32>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Change { Created, Revised, Retained }

#[derive(Debug)]
pub struct ContactReceipt {
    pub item_id: String,
    pub change: Change,
}

#[derive(Debug)]
pub enum ContactProblem {
    /// Existing forms which must stay on the original owner until parity.
    Unsupported(&'static str),
    Invalid(&'static str),
    /// One fresh transaction may reread the winners after a unique-key race.
    Contended,
    Storage(String),
}

impl fmt::Display for ContactProblem {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(message) | Self::Invalid(message) => out.write_str(message),
            Self::Contended => out.write_str("Messenger contact projection raced another observation"),
            Self::Storage(message) => out.write_str(message),
        }
    }
}

impl std::error::Error for ContactProblem {}

fn database_problem(database: &Settings, stage: &str, error: &Error) -> ContactProblem {
    if matches!(error.as_database_error().and_then(|error| error.code()).as_deref(), Some("23505" | "40001" | "40P01")) {
        ContactProblem::Contended
    } else {
        ContactProblem::Storage(sql_diagnostic(database, stage, error))
    }
}

fn space(ch: char) -> bool { ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch) }
fn strip(value: &str) -> &str { value.trim_matches(space) }
fn bounded(value: &str, limit: usize) -> String {
    value.split(space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ").chars().take(limit).collect()
}
fn markdown(value: &str) -> String {
    markdown_limit(value, 512)
}
fn markdown_limit(value: &str, limit: usize) -> String {
    let mut result = String::new();
    for ch in bounded(value, limit).chars() {
        if "\\`*_{}[]<>()#+-.!|".contains(ch) { result.push('\\'); }
        result.push(ch);
    }
    result
}

fn hash(text: &str) -> String { format!("{:x}", Sha256::digest(text.as_bytes())) }

fn reference(observation: &Observation<'_>) -> String {
    hash(&json!([VERSION, observation.owner_agent_id, observation.messaging_id, observation.canonical_user_id]).to_string())
}

fn validate(observation: &Observation<'_>) -> Result<(), ContactProblem> {
    if observation.owner_agent_id <= 0 || observation.galaris_user_id.is_some_and(|id| id <= 0) {
        return Err(ContactProblem::Invalid("Messenger contact requires a canonical owner and user"));
    }
    let namespace = observation.messaging_id;
    let external = observation.canonical_user_id;
    if namespace.is_empty() || strip(namespace) != namespace || namespace.chars().count() > 512
        || strip(external).is_empty() || external.chars().count() > 512
    {
        return Err(ContactProblem::Invalid("Messenger contact requires a bounded canonical sender identity"));
    }
    protected(namespace)?;
    protected(external)?;
    Ok(())
}

fn protected(value: &str) -> Result<(), ContactProblem> {
    if value.contains('\0') || redact(value).as_deref() != Some(value) {
        return Err(ContactProblem::Invalid("Messenger contact contains credential-like or invalid content"));
    }
    Ok(())
}

fn safe_value(value: &Value) -> Result<(), ContactProblem> {
    static SECRET_FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"(?i)^(?:ap[i\u{130}\u{131}][_ -]?key|password|passwd|token|secret)$",
    ).expect("constant metadata field pattern"));
    match value {
        Value::String(value) => protected(value)?,
        Value::Array(values) => for value in values { safe_value(value)?; },
        Value::Object(object) => for (key, value) in object {
            if SECRET_FIELD.is_match(strip(key)) {
                let accepted = match value {
                    Value::Null | Value::Bool(false) => true,
                    Value::Number(number) => number.as_f64() == Some(0.0),
                    Value::Array(array) => array.is_empty(),
                    Value::Object(object) => object.is_empty(),
                    Value::String(text) => matches!(strip(text).to_ascii_lowercase().as_str(), "" | "[redacted]" | "<redacted>" | "***" | "xxxxx" | "example"),
                    Value::Bool(true) => false,
                };
                if !accepted {
                    return Err(ContactProblem::Invalid("Messenger contact metadata contains credential-like content"));
                }
            }
            safe_value(value)?;
        },
        _ => {},
    }
    Ok(())
}

#[derive(Default)]
struct PreviousDisplay<'a> {
    name: Option<&'a str>,
    override_name: Option<&'a str>,
}

fn display_text(raw: Option<&str>) -> Result<Option<String>, ContactProblem> {
    crate::contact_display::from_db(raw).map_err(|error| ContactProblem::Storage(error.into()))
}

fn managed(metadata: &Value) -> bool {
    match metadata.get("identities_managed") {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::String(value)) => !value.is_empty(),
        Some(Value::Array(value)) => !value.is_empty(),
        Some(Value::Object(value)) => !value.is_empty(),
        Some(Value::Number(value)) => value.as_f64() != Some(0.0),
        Some(Value::Bool(true)) => true,
    }
}

struct Rendered {
    title: String,
    metadata: Value,
    metadata_patch: Value,
    provenance_patch: Value,
    keywords: Value,
    digest: String,
    bytes: i64,
    search: String,
    semantic: String,
}

fn coordinate_fields<'a, const N: usize>(
    value: &'a Value, rules: [(&str, usize, usize); N],
) -> Option<[&'a str; N]> {
    let fields = value.as_object()?;
    if fields.keys().any(|key| !rules.iter().any(|(name, _, _)| key == name)) {
        return None;
    }
    let mut result = [""; N];
    for (index, (name, min, max)) in rules.into_iter().enumerate() {
        let value = match fields.get(name) {
            Some(value) => strip(value.as_str()?),
            None => "",
        };
        if !(min..=max).contains(&value.chars().count()) { return None; }
        result[index] = value;
    }
    Some(result)
}

fn append_coordinates(value: &Value, body: &mut String, keywords: &mut Vec<String>) -> Option<()> {
    let coordinates = value.as_object()?;
    if coordinates.keys().any(|field| !matches!(field.as_str(), "phone_numbers" | "postal_addresses")) {
        return None;
    }
    let list = |name| -> Option<&[Value]> {
        match coordinates.get(name) {
            None => Some(&[]),
            Some(value) => value.as_array().filter(|items| items.len() <= 50).map(Vec::as_slice),
        }
    };
    for phone in list("phone_numbers")? {
        let [number, country, label] = coordinate_fields(phone, [
            ("number", 3, 80), ("country", 0, 100), ("label", 0, 80),
        ])?;
        body.push_str(&format!("\n- Téléphone : {}", markdown(number)));
        if !country.is_empty() { body.push_str(&format!(" ({})", markdown(country))); }
        if !label.is_empty() { body.push_str(&format!(" — {}", markdown(label))); }
        keywords.extend([number, country, label].map(str::to_owned));
    }
    for address in list("postal_addresses")? {
        let [street, zip, city, region, country, label] = coordinate_fields(address, [
            ("street", 0, 1000), ("postal_code", 0, 50), ("city", 0, 200), ("region", 0, 200),
            ("country", 0, 100), ("label", 0, 80),
        ])?;
        if [street, zip, city, region].iter().all(|value| value.is_empty()) { return None; }
        let parts = [street, zip, city, region, country];
        let address = parts.iter().filter(|part| !part.is_empty())
            .map(|part| markdown_limit(part, 1000)).collect::<Vec<_>>().join(", ");
        body.push_str(&format!("\n- Adresse : {address}"));
        if !label.is_empty() { body.push_str(&format!(" — {}", markdown(label))); }
        keywords.extend([street, zip, city, region, country, label].map(str::to_owned));
    }
    Some(())
}

fn render(
    observation: &Observation<'_>, source_ref: &str, mut metadata: Value, previous: PreviousDisplay<'_>,
) -> Result<Rendered, ContactProblem> {
    let Some(prior) = metadata.as_object() else {
        return Err(ContactProblem::Unsupported("Messenger contact source has non-object metadata"));
    };
    // Validate the historical fields before a display override can change a
    // structured value into a string and hide its private field names.
    safe_value(&metadata)?;
    let chosen = strip(&bounded(observation.display_name, 500)).to_owned();
    let observed_name = if chosen.is_empty() {
        strip(&bounded(display_text(previous.name)?.as_deref().unwrap_or(""), 500)).to_owned()
    } else { chosen };
    let override_name = display_text(previous.override_name)?;
    let name = override_name.as_deref().unwrap_or(&observed_name);
    let display = if name.is_empty() { observation.canonical_user_id } else { name };
    let display_markdown = markdown(display);
    let title: String = strip(&format!("Contact — {display_markdown}")).chars().take(500).collect();
    let mut body = format!("# Contact Messenger\n\n- Nom affiché : {display_markdown}\n");
    let internal = observation.messaging_id == "internal" && observation.galaris_user_id.is_some();
    let mut keywords = vec!["contact".to_owned(), "messenger".to_owned()];
    if !internal {
        body.push_str(&format!("- Messagerie : {}\n- Identifiant utilisateur : {}\n",
            bounded(observation.messaging_id, 512), bounded(observation.canonical_user_id, 512)));
        keywords.push(format!("messaging:{}", observation.messaging_id));
        keywords.push(format!("user:{}", observation.canonical_user_id));
        if !name.is_empty() { keywords.push(name.to_owned()); }
    }
    if let Some(user) = observation.galaris_user_id {
        body.push_str(&format!("- Compte Galaris : {user}\n"));
        keywords.push(format!("galaris_user:{user}"));
    }
    if internal && !name.is_empty() { keywords.push(name.to_owned()); }
    if let Some(coordinates) = prior.get("coordinates") {
        append_coordinates(coordinates, &mut body, &mut keywords).ok_or_else(||
            ContactProblem::Storage("Invalid historical Messenger contact coordinates; sources preserved".into()))?;
    }
    let mut fields = json!({
        "projection_version": VERSION, "source_kind": SOURCE,
        "messaging_id": observation.messaging_id, "user_id": observation.canonical_user_id,
        "display_name": observed_name,
    });
    if let Some(override_name) = override_name {
        fields["display_name_override"] = json!(override_name);
    }
    if let Some(user) = observation.galaris_user_id { fields["galaris_user_id"] = json!(user); }
    let mut provenance_patch = fields.clone();
    provenance_patch["managed_projection"] = json!(true);
    fields["memory_filename"] = json!(format!("messenger-contact-{source_ref}.json"));
    metadata.as_object_mut().expect("checked contact metadata")
        .extend(fields.as_object().expect("contact projection fields").clone());

    // Like Memory upsert, validate original values before filtering or
    // truncating individual index keywords. No address appears in diagnostics.
    protected(&body)?;
    safe_value(&metadata)?;
    let mut unique = BTreeSet::new();
    let mut normalized = Vec::new();
    for keyword in keywords {
        protected(&keyword)?;
        let trimmed: String = strip(&keyword).chars().take(100).collect();
        if !trimmed.is_empty() && unique.insert(casefold(&trimmed)) { normalized.push(trimmed); }
    }
    let keywords = json!(normalized);
    let html = convert_to_html(&body, Format::Markdown, Profile::RichText, true)
        .map_err(|_| ContactProblem::Unsupported("Messenger contact editorial representation is outside the native profile"))?;
    let digest = hash(&html);
    let bytes = html.len() as i64;
    let search = visible_text(&html, false).map_err(|_| ContactProblem::Invalid("Invalid Messenger contact search representation"))?;
    let semantic = hash(&serde_json::to_string(&BTreeMap::from([
        ("content_hash", json!(digest)), ("content_type", json!("text")), ("keywords", keywords.clone()),
        ("media_type", json!("application/json")), ("summary_hash", json!("")), ("title", json!(strip(&title))),
        ("version", json!(6)),
    ])).expect("fixed semantic contact object is serializable"));
    Ok(Rendered { title, metadata, metadata_patch: fields, provenance_patch, keywords, digest, bytes, search, semantic })
}

const CONTACT_FIELDS: &str = "id::text, owner_agent_id, owner_user_id, node_kind, provider_code,
    managed_source_kind, managed_source_ref, source_managed, deleted_at IS NOT NULL archived,
    topic_id IS NOT NULL has_topic, metadata, metadata::text private_metadata, (metadata->'display_name')::text previous_display_name,
    (metadata->'display_name_override')::text previous_display_override, title, keywords, content_hash, content IS NOT NULL has_body,
    semantic_fingerprint, content_type, media_type, content_profile_version IS NOT NULL has_profile, read_only";

async fn by_reference(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, reference: &str,
) -> Result<Option<galaris_database::PgRow>, ContactProblem> {
    query(&format!("SELECT {CONTACT_FIELDS} FROM public.memory_items
                   WHERE managed_source_kind = 'messenger_contact' AND managed_source_ref = $1 FOR UPDATE"))
        .bind(reference).fetch_optional(&mut **tx).await
        .map_err(|error| database_problem(database, "lock the Messenger contact source", &error))
}

async fn by_id(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, id: &str,
) -> Result<galaris_database::PgRow, ContactProblem> {
    query(&format!("SELECT {CONTACT_FIELDS} FROM public.memory_items WHERE id = $1::text::uuid FOR UPDATE"))
        .bind(id).fetch_optional(&mut **tx).await
        .map_err(|error| database_problem(database, "lock the Messenger contact identity target", &error))?
        .ok_or(ContactProblem::Invalid("Messenger contact identity has no active projection"))
}

fn validate_row(row: &galaris_database::PgRow, owner: i32) -> Result<(), ContactProblem> {
    if row.get::<Option<i32>, _>("owner_agent_id") != Some(owner)
        || row.get::<Option<i32>, _>("owner_user_id").is_some()
        || row.get::<bool, _>("archived") || row.get::<bool, _>("has_topic")
        || row.get::<&str, _>("node_kind") != "memory" || !row.get::<bool, _>("source_managed")
        || row.get::<Option<&str>, _>("managed_source_kind") != Some(SOURCE)
        || row.get::<Option<&str>, _>("managed_source_ref").is_none()
    {
        return Err(ContactProblem::Invalid("Messenger contact is retired, incorrectly owned or not source-managed"));
    }
    let provider = row.get::<&str, _>("provider_code");
    // Live contacts with a bodyless JSON projection never use their storage
    // provider. Keep the opaque address and all historical revisions intact.
    // Materialized content, on the other hand, still belongs to that provider.
    if provider != "native" && (strip(provider).is_empty() || row.get::<bool, _>("has_body")
        || row.get::<bool, _>("has_profile") || row.get::<&str, _>("media_type") != "application/json")
    {
        return Err(ContactProblem::Unsupported("Messenger contact has materialized non-native storage"));
    }
    Ok(())
}

async fn identity_target(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, owner: i32,
    kind: &str, namespace: &str, external: &str,
) -> Result<Option<String>, ContactProblem> {
    query_scalar("SELECT contact_item_id::text FROM public.memory_contact_identities
        WHERE owner_agent_id=$1 AND identity_kind=$2 AND namespace=$3 AND external_id=$4 FOR SHARE")
        .bind(owner).bind(kind).bind(namespace).bind(external).fetch_optional(&mut **tx).await
        .map_err(|error| database_problem(database, "read the strong Messenger contact identity", &error))
}

async fn update_identity(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, ids: (&str, i32),
    kind: &str, namespace: &str, external: &str, name: &str, galaris: Option<i32>,
) -> Result<(), ContactProblem> {
    let (contact, owner) = ids;
    query(
        "INSERT INTO public.memory_contact_identities AS previous
             (id, owner_agent_id, contact_item_id, identity_kind, namespace, external_id, display_name, galaris_user_id)
         VALUES (gen_random_uuid(), $1, $2::text::uuid, $3, $4, $5, $6, $7)
         ON CONFLICT (owner_agent_id, identity_kind, namespace, external_id)
         DO UPDATE SET display_name=excluded.display_name, updated_at=pg_catalog.now()
         WHERE previous.contact_item_id=excluded.contact_item_id AND excluded.display_name<>''
           AND previous.display_name IS DISTINCT FROM excluded.display_name",
    ).bind(owner).bind(contact).bind(kind).bind(namespace).bind(external).bind(name).bind(galaris)
        .execute(&mut **tx).await
        .map_err(|error| database_problem(database, "publish the strong Messenger contact identity", &error))?;
    Ok(())
}

pub async fn begin_contact_alias_replay(
    tx: &mut Transaction<'_, Postgres>, database: &Settings,
) -> Result<(), ContactProblem> {
    query("CREATE TEMP TABLE pending_galaris_contact_names (
             owner_agent_id integer NOT NULL, external_id text NOT NULL,
             contact_item_id uuid NOT NULL, display_name text NOT NULL,
             PRIMARY KEY (owner_agent_id, external_id)
           ) ON COMMIT DROP").execute(&mut **tx).await
        .map_err(|error| database_problem(database, "stage Messenger account alias names", &error))?;
    Ok(())
}

// Make a new alias available immediately for the next observed address. On
// conflict, only the last eligible name is published at the end of replay.
// The CTE and its sibling read the same snapshot. A newly inserted alias
// already has its initial name, so it need not appear in the pending table.
// A scope's savepoint also covers its prospective name.
async fn stage_account_alias(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, ids: (&str, i32),
    name: &str, user: i32,
) -> Result<(), ContactProblem> {
    let (contact, owner) = ids;
    query(
        "WITH existing AS (
           SELECT owner_agent_id,external_id,contact_item_id
           FROM public.memory_contact_identities
           WHERE owner_agent_id=$1 AND identity_kind='galaris_user' AND namespace='galaris'
             AND external_id=$3::integer::text
         ), ensured AS (
           INSERT INTO public.memory_contact_identities
               (id,owner_agent_id,contact_item_id,identity_kind,namespace,external_id,display_name,galaris_user_id)
           SELECT gen_random_uuid(),$1,$2::text::uuid,'galaris_user','galaris',$3::integer::text,$4,$3
           WHERE NOT EXISTS (SELECT 1 FROM existing)
           ON CONFLICT (owner_agent_id,identity_kind,namespace,external_id) DO NOTHING
         )
         INSERT INTO pg_temp.pending_galaris_contact_names AS pending
           (owner_agent_id,external_id,contact_item_id,display_name)
         SELECT roster.owner_agent_id,roster.external_id,roster.contact_item_id,$4
         FROM existing roster
         WHERE roster.contact_item_id=$2::text::uuid AND $4<>''
         ON CONFLICT (owner_agent_id,external_id) DO UPDATE SET display_name=excluded.display_name
         WHERE pending.contact_item_id=excluded.contact_item_id",
    ).bind(owner).bind(contact).bind(user).bind(name).execute(&mut **tx).await
        .map_err(|error| database_problem(database, "stage the admitted Galaris alias name", &error))?;
    Ok(())
}

pub async fn finish_contact_alias_replay(
    tx: &mut Transaction<'_, Postgres>, database: &Settings,
) -> Result<(), ContactProblem> {
    query(
        "UPDATE public.memory_contact_identities AS roster
         SET display_name=pending.display_name,updated_at=pg_catalog.now()
         FROM pg_temp.pending_galaris_contact_names pending
         WHERE roster.owner_agent_id=pending.owner_agent_id AND roster.identity_kind='galaris_user'
           AND roster.namespace='galaris' AND roster.external_id=pending.external_id
           AND roster.contact_item_id=pending.contact_item_id
           AND roster.display_name IS DISTINCT FROM pending.display_name",
    ).execute(&mut **tx).await
        .map_err(|error| database_problem(database, "publish the final Messenger account alias names", &error))?;
    Ok(())
}

async fn publish(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, owner: i32, source_ref: &str,
    rendered: Rendered, prior: Option<galaris_database::PgRow>,
) -> Result<ContactReceipt, ContactProblem> {
    // PostgreSQL keeps unrelated metadata verbatim as JSONB. A trip through
    // serde_json::Value can round historical database numerics which are
    // outside this projection's ownership. Only publish owned fields.
    let mut prior_metadata = None;
    let (id, change, stage_semantic) = if let Some(prior) = prior {
        prior_metadata = Some(prior.get::<String, _>("private_metadata"));
        let body = prior.get::<&str, _>("content_hash") != rendered.digest;
        let keywords = prior.get::<Value, _>("keywords") != rendered.keywords;
        let changed = body || keywords || prior.get::<&str, _>("title") != rendered.title
            || prior.get::<Value, _>("metadata") != rendered.metadata
            || prior.get::<&str, _>("content_type") != "text"
            || prior.get::<&str, _>("media_type") != "application/json" || !prior.get::<bool, _>("read_only");
        let stage_semantic = prior.get::<&str, _>("semantic_fingerprint") != rendered.semantic;
        let item: String = prior.get("id");
        if changed || stage_semantic || prior.get::<bool, _>("has_profile") || prior.get::<bool, _>("has_body") {
            query(
                "UPDATE public.memory_items SET title=$2, metadata=metadata || $3::jsonb, keywords=$4, content=NULL,
                     content_type='text', media_type='application/json', read_only=true, content_profile_version=NULL,
                     content_hash=CASE WHEN $10 THEN $5 ELSE content_hash END,
                     size_bytes=CASE WHEN $10 THEN $6 ELSE size_bytes END,
                     search_text=CASE WHEN $10 THEN $7 ELSE search_text END,
                     semantic_fingerprint=$8, updated_at=CASE WHEN $11 THEN pg_catalog.now() ELSE updated_at END,
                     revision=revision + ($9::boolean::integer), lock_version=lock_version+1
                 WHERE id=$1::text::uuid",
            ).bind(&item).bind(&rendered.title).bind(&rendered.metadata_patch).bind(&rendered.keywords)
                .bind(&rendered.digest).bind(rendered.bytes).bind(&rendered.search).bind(&rendered.semantic)
                .bind(changed).bind(body).bind(body || keywords).execute(&mut **tx).await
                .map_err(|error| database_problem(database, "refresh the private Messenger contact", &error))?;
        }
        (item, if changed { Change::Revised } else { Change::Retained }, stage_semantic)
    } else {
        let item: String = query_scalar(
            "INSERT INTO public.memory_items (id, owner_agent_id, resource_id, title, title_is_projection, content_type,
                 media_type, keywords, metadata, read_only, source_managed, managed_source_kind,
                 managed_source_ref, content_hash, size_bytes, search_text, semantic_fingerprint)
             VALUES(gen_random_uuid(), $1, gen_random_uuid()::text, $2, true, 'text', 'application/json',
                 $3, $4, true, true, 'messenger_contact', $5, $6, $7, $8, $9) RETURNING id::text",
        ).bind(owner).bind(&rendered.title).bind(&rendered.keywords).bind(&rendered.metadata)
            .bind(source_ref).bind(&rendered.digest).bind(rendered.bytes).bind(&rendered.search).bind(&rendered.semantic)
            .fetch_one(&mut **tx).await
            .map_err(|error| database_problem(database, "create the private Messenger contact", &error))?;
        (item, Change::Created, true)
    };
    if change != Change::Retained {
        query(
            "INSERT INTO public.memory_revisions (id, item_id, revision, provider_code, resource_id,
                    content_hash, content_type, media_type, filename, title, keywords, metadata, temporal)
             SELECT gen_random_uuid(), id, revision, provider_code, resource_id, content_hash, content_type,
                    media_type, metadata->>'memory_filename', title, keywords, metadata, temporal
             FROM public.memory_items WHERE id=$1::text::uuid",
        ).bind(&id).execute(&mut **tx).await
            .map_err(|error| database_problem(database, "publish the bodyless Messenger contact revision", &error))?;
    }
    // memory_filename is generated for the snapshot itself. Feeding it back
    // from that snapshot would rewrite the provenance on the first no-op
    // replay. Preserve a value already present in an older source record.
    query(
        "INSERT INTO public.memory_sources AS previous (id, item_id, source_kind, source_ref, excerpt, content_hash, metadata)
         SELECT gen_random_uuid(), id, 'messenger_contact', $2, left(search_text, 8000), content_hash,
                (coalesce($4::text::jsonb, '{}'::jsonb) || $3::jsonb) - 'memory_filename'
           FROM public.memory_items WHERE id=$1::text::uuid
         ON CONFLICT(item_id,source_kind,source_ref) DO UPDATE SET excerpt=excluded.excerpt,
              content_hash=excluded.content_hash, metadata=excluded.metadata ||
                  CASE WHEN previous.metadata ? 'memory_filename'
                       THEN jsonb_build_object('memory_filename', previous.metadata->'memory_filename')
                       ELSE '{}'::jsonb END
         WHERE (previous.excerpt,previous.content_hash,previous.metadata - 'memory_filename') IS DISTINCT FROM
               (excluded.excerpt,excluded.content_hash,excluded.metadata)",
    ).bind(&id).bind(source_ref).bind(&rendered.provenance_patch).bind(prior_metadata.as_deref()).execute(&mut **tx).await
        .map_err(|error| database_problem(database, "publish the Messenger contact provenance", &error))?;
    if stage_semantic {
        query(
            "INSERT INTO public.memory_automation_jobs (id,kind,idempotency_key,payload)
             VALUES(gen_random_uuid(), 'semantic_index', encode(sha256(convert_to(
                 'semantic_index:' || $1::text || ':' || $2::text || ':' || gen_random_uuid()::text, 'UTF8')), 'hex'),
                 jsonb_build_object('item_id', $1::text, 'source_fingerprint', $2::text))",
        ).bind(&id).bind(&rendered.semantic).execute(&mut **tx).await
            .map_err(|error| database_problem(database, "stage the Messenger contact semantic intent", &error))?;
    }
    Ok(ContactReceipt { item_id: id, change })
}

enum Prepared {
    Authoritative(String),
    Alias(String),
    Publish { reference: String, rendered: Box<Rendered>, prior: Option<galaris_database::PgRow> },
}

/// Verify that the exact source, roster and editorial representation can be
/// processed without changing any durable state. The caller must reuse the
/// same PostgreSQL transaction to apply an admitted replay.
pub async fn admit(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, observation: &Observation<'_>,
) -> Result<(), ContactProblem> {
    prepare(tx, database, observation).await.map(|_| ())
}

/// A first publication must not reuse a roster entry, revive a source or
/// allocate a successor to a historical contact. Keep this proof with Memory's
/// selection rules and run it in the same transaction as the observation.
pub async fn admits_first_creation(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, observation: &Observation<'_>,
) -> Result<bool, ContactProblem> {
    Ok(matches!(prepare(tx, database, observation).await?,
        Prepared::Publish { reference: selected, prior: None, .. } if selected == reference(observation)))
}

/// Prove which existing private projection Memory would actually use, without
/// changing it or assigning an alias. An authoritative manual snapshot is
/// not an automatic account binding.
pub async fn admits_replay_binding(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, observation: &Observation<'_>, item: &str,
) -> Result<bool, ContactProblem> {
    Ok(match prepare(tx, database, observation).await? {
        Prepared::Alias(id) => id == item,
        Prepared::Publish { prior: Some(row), .. } => row.get::<&str, _>("id") == item,
        _ => false,
    })
}

/// Verify that the observed identity resolves to the already pinned manual
/// snapshot. Callers must also prove the explicit identities they rely on.
pub async fn admits_authoritative_replay_binding(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, observation: &Observation<'_>, item: &str,
) -> Result<bool, ContactProblem> {
    Ok(matches!(prepare(tx, database, observation).await?,
        Prepared::Authoritative(id) if id.as_str() == item))
}

async fn prepare(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, observation: &Observation<'_>,
) -> Result<Prepared, ContactProblem> {
    validate(&observation)?;
    let owner = observation.owner_agent_id;
    let present: Option<i32> = query_scalar("SELECT id FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE")
        .bind(owner).fetch_optional(&mut **tx).await
        .map_err(|error| database_problem(database, "verify the Messenger contact's private owner", &error))?;
    if present.is_none() {
        return Err(ContactProblem::Invalid("Messenger contact owner is no longer active"));
    }
    let mut source_ref = reference(observation);
    let channel = identity_target(tx, database, owner, "messenger", observation.messaging_id, observation.canonical_user_id).await?;
    let mut source = by_reference(tx, database, &source_ref).await?;
    if let Some(row) = &source { validate_row(row, owner)?; }
    let galaris_id = observation.galaris_user_id.map(|user| user.to_string());
    let galaris = if let Some(id) = &galaris_id {
        identity_target(tx, database, owner, "galaris_user", "galaris", id).await?
    } else { None };

    // A channel alias takes precedence, then an unmanaged source snapshot,
    // and finally a strong Galaris alias. Never rewrite a merged alias's body.
    let target = if let Some(channel) = channel {
        Some(by_id(tx, database, &channel).await?)
    } else if source.as_ref().is_some_and(|row| !managed(&row.get("metadata"))) {
        source.take()
    } else if let Some(galaris) = galaris {
        Some(by_id(tx, database, &galaris).await?)
    } else {
        // A manually managed snapshot whose name was no longer in its roster
        // does not acquire the forgotten identity. A fresh observation uses a
        // distinct deterministic successor instead.
        let mut visited = BTreeSet::new();
        while let Some(row) = &source {
            validate_row(row, owner)?;
            if !managed(&row.get("metadata")) { break; }
            let id: String = row.get("id");
            source_ref = hash(&format!("{source_ref}:{id}"));
            if !visited.insert(id) {
                return Err(ContactProblem::Invalid("Messenger contact source has a cyclic successor chain"));
            }
            source = by_reference(tx, database, &source_ref).await?;
        }
        source
    };

    if let Some(row) = target {
        validate_row(&row, owner)?;
        let metadata: Value = row.get("metadata");
        let item_id: String = row.get("id");
        if managed(&metadata) {
            return Ok(Prepared::Authoritative(item_id));
        }
        if metadata.get("messaging_id").and_then(Value::as_str) == Some(observation.messaging_id)
            && metadata.get("user_id").and_then(Value::as_str) == Some(observation.canonical_user_id)
        {
            source_ref = row.get::<String, _>("managed_source_ref");
            let rendered = render(observation, &source_ref, metadata, PreviousDisplay {
                name: row.get("previous_display_name"),
                override_name: row.get("previous_display_override"),
            })?;
            Ok(Prepared::Publish { reference: source_ref, rendered: Box::new(rendered), prior: Some(row) })
        } else {
            protected(strip(&bounded(observation.display_name, 500)))?;
            Ok(Prepared::Alias(item_id))
        }
    } else {
        let rendered = render(observation, &source_ref, json!({}), PreviousDisplay::default())?;
        Ok(Prepared::Publish { reference: source_ref, rendered: Box::new(rendered), prior: None })
    }
}

/// Observe a proven canonical sender. On any error, the caller must roll back
/// this scope (or its savepoint) before retrying or delegating.
pub async fn observe(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, observation: Observation<'_>,
) -> Result<ContactReceipt, ContactProblem> {
    observe_with_account_names(tx, database, observation, false).await
}

/// Replay observations in their original order without rewriting an account
/// roster entry to intermediate names during an otherwise stable replay.
pub async fn observe_during_replay(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, observation: Observation<'_>,
) -> Result<ContactReceipt, ContactProblem> {
    observe_with_account_names(tx, database, observation, true).await
}

async fn observe_with_account_names(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, observation: Observation<'_>,
    replay: bool,
) -> Result<ContactReceipt, ContactProblem> {
    let owner = observation.owner_agent_id;
    let receipt = match prepare(tx, database, &observation).await? {
        Prepared::Authoritative(item_id) => return Ok(ContactReceipt { item_id, change: Change::Retained }),
        Prepared::Alias(item_id) => ContactReceipt { item_id, change: Change::Retained },
        Prepared::Publish { reference, rendered, prior } => publish(tx, database, owner, &reference, *rendered, prior).await?,
    };

    let name = strip(&bounded(observation.display_name, 500)).to_owned();
    // A merged alias may skip rendering altogether. Its display name is still
    // governed Memory metadata and must not persist credentials.
    protected(&name)?;
    let keys = (receipt.item_id.as_str(), owner);
    if observation.messaging_id != "internal" || observation.galaris_user_id.is_none() {
        update_identity(tx, database, keys, "messenger", observation.messaging_id, observation.canonical_user_id, &name, None).await?;
    }
    if let Some(user) = observation.galaris_user_id {
        if replay {
            stage_account_alias(tx, database, keys, &name, user).await?;
        } else {
            update_identity(tx, database, keys, "galaris_user", "galaris", &user.to_string(), &name, Some(user)).await?;
        }
    }
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use galaris_database::{Acquire, Connection};

    fn observation(owner: i32, external: &str) -> Observation<'_> {
        Observation { owner_agent_id: owner, messaging_id: "matrix", canonical_user_id: external,
            display_name: "Example [Lab]", galaris_user_id: None }
    }

    #[test]
    fn matches_the_historical_contact_render_and_refuses_unqualified_data() {
        let current = observation(7, "@synthetic:example.test");
        let source_ref = reference(&current);
        let rendered = render(&current, &source_ref, json!({}), PreviousDisplay::default()).unwrap();
        // Generated with Python's _projection_ref, contact_document,
        // convert_to_html, visible_text and semantic_fingerprint_values.
        assert_eq!(source_ref, "88c44b41a8c3097abb7720d3f7108224c772229285e0bfa8e997484376ae6e7b");
        assert_eq!(rendered.title, r"Contact — Example \[Lab\]");
        assert_eq!(rendered.keywords, json!(["contact", "messenger", "messaging:matrix", "user:@synthetic:example.test", "Example [Lab]"]));
        assert_eq!(rendered.digest, "fb55ab1e220029ea6a2b632861e98a9ae27adaca1d96dfee6aa06d43ad633956");
        assert_eq!(rendered.bytes, 158);
        assert_eq!(rendered.search, "Contact Messenger\n• Nom affiché : Example [Lab]\n• Messagerie : matrix\n• Identifiant utilisateur : @synthetic:example.test");
        assert_eq!(rendered.semantic, "140b0550c9ad474f825fd21af19044548411f4e1a4a2e9cf431b639fa05f6c24");
        let accented = render(&Observation { display_name: "Élodie", ..current }, &source_ref, json!({}), PreviousDisplay::default()).unwrap();
        assert!(accented.search.contains("Élodie"));
        assert!(matches!(render(&current, &source_ref, json!({"nested": {"token": "synthetic-fixture"}}), PreviousDisplay::default()),
            Err(ContactProblem::Invalid(_))));
        let coordinates = json!({
            "phone_numbers":[{"number":"  555-0101 ", "country":"CA", "label":"Réception"}],
            "postal_addresses":[{"street":"1 [Studio]", "city":"Example", "postal_code":"A0A 0A0", "country":"CA"}],
        });
        let saved = render(&current, &source_ref, json!({"coordinates": coordinates}), PreviousDisplay::default()).unwrap();
        assert_eq!(saved.metadata["coordinates"], coordinates);
        assert!(saved.provenance_patch.get("coordinates").is_none());
        assert!(saved.search.contains("555-0101 (CA) — Réception"));
        assert!(saved.search.contains("1 [Studio], A0A 0A0, Example, CA"));
        assert_eq!(saved.keywords, json!(["contact", "messenger", "messaging:matrix",
            "user:@synthetic:example.test", "Example [Lab]", "555-0101", "CA", "Réception",
            "1 [Studio]", "A0A 0A0", "Example"]));
        assert!(matches!(render(&current, &source_ref, json!({"coordinates": {"postal_addresses": [{"country":"CA"}]}}), PreviousDisplay::default()),
            Err(ContactProblem::Storage(_))));
    }

    fn isolated_database() -> Settings {
        let raw = std::env::var("GALARIS_CONTACT_QUALIFICATION_DB").expect("provide the disposable contact database settings");
        let value: Value = serde_json::from_str(&raw).expect("invalid contact qualification settings");
        assert_eq!(value.get("database").and_then(Value::as_str), Some("galaris_contact_qualification"));
        serde_json::from_value(value).expect("invalid contact qualification settings")
    }

    async fn seed_agents(tx: &mut Transaction<'_, Postgres>) -> (i32, i32) {
        let user: i32 = query_scalar("INSERT INTO public.users (email,hashed_password,is_active) VALUES
            ('contact-rust-probe@example.test','synthetic',true) RETURNING id").fetch_one(&mut **tx).await.unwrap();
        let title: i32 = query_scalar("INSERT INTO public.titles (label,gender) VALUES ('Contact fixture','X') RETURNING id")
            .fetch_one(&mut **tx).await.unwrap();
        let ids = query_scalar::<_, i32>("INSERT INTO public.agents (user_id,title_id,first_name,last_name,code)
            VALUES ($1,$2,'A','Contact','contact-rust-owner'), ($1,$2,'B','Contact','contact-rust-peer') RETURNING id")
            .bind(user).bind(title).fetch_all(&mut **tx).await.unwrap();
        (ids[0], ids[1])
    }

    #[tokio::test]
    #[ignore = "requires GALARIS_CONTACT_QUALIFICATION_DB and a synthetic galaris_contact_qualification PostgreSQL database"]
    async fn postgres_private_contact_projection_ownership_replay_and_rollback() {
        let database = isolated_database();
        let mut connection = database.connect_for_write("galaris-contact-test").await.unwrap();
        let mut tx = Connection::begin(&mut connection).await.unwrap();
        let (owner, peer) = seed_agents(&mut tx).await;
        let external = "@synthetic:example.test";
        let first = observe(&mut tx, &database, observation(owner, external)).await.unwrap();
        assert_eq!(first.change, Change::Created);
        let item = &first.item_id;

        let snapshot: Value = query_scalar("SELECT jsonb_build_object('owner',i.owner_agent_id,'body',i.content,
            'media_type',i.media_type,'kind',i.managed_source_kind,'read_only',i.read_only,'profile',i.content_profile_version,
            'revision',i.revision,'name',i.metadata->>'display_name','strong',identity.external_id,'strong_owner',identity.owner_agent_id,
            'stored_revision_body',r.content,'provenance',s.metadata->'managed_projection','digest',i.content_hash,
            'source_reads_search',s.excerpt=i.search_text,'semantic_intent',j.payload->>'source_fingerprint'=i.semantic_fingerprint)
            FROM public.memory_items i JOIN public.memory_revisions r ON r.item_id=i.id
            JOIN public.memory_sources s ON s.item_id=i.id JOIN public.memory_contact_identities identity ON identity.contact_item_id=i.id
            JOIN public.memory_automation_jobs j ON j.payload->>'item_id'=i.id::text
            WHERE i.id=$1::text::uuid").bind(item).fetch_one(&mut *tx).await.unwrap();
        let expected = render(&observation(owner, external), &reference(&observation(owner, external)), json!({}), PreviousDisplay::default()).unwrap();
        assert_eq!(snapshot, json!({"owner":owner,"body":null,"media_type":"application/json","kind":SOURCE,
            "read_only":true,"profile":null,"revision":1,"name":"Example [Lab]","strong":external,"strong_owner":owner,
            "stored_revision_body":null,"provenance":true,"digest":expected.digest,"source_reads_search":true,"semantic_intent":true}));
        let duplicate = observe(&mut tx, &database, observation(owner, external)).await.unwrap();
        assert_eq!(duplicate.item_id, *item);
        assert_eq!(duplicate.change, Change::Retained);

        let second_owner = observe(&mut tx, &database, observation(peer, external)).await.unwrap();
        assert_ne!(second_owner.item_id, *item);
        let revised = observe(&mut tx, &database, Observation { display_name: "Renamed contact", ..observation(owner, external) }).await.unwrap();
        assert_eq!(revised.item_id, *item);
        assert_eq!(revised.change, Change::Revised);
        assert_eq!(query_scalar::<_, i64>("SELECT count(*) FROM public.memory_revisions WHERE item_id=$1::text::uuid AND content IS NULL")
            .bind(item).fetch_one(&mut *tx).await.unwrap(), 2);

        query("UPDATE public.memory_items SET metadata=jsonb_set(metadata,'{identities_managed}','true') WHERE id=$1::text::uuid")
            .bind(item).execute(&mut *tx).await.unwrap();
        let manual = observe(&mut tx, &database, observation(owner, external)).await.unwrap();
        assert_eq!(manual.item_id, *item);
        assert_eq!(manual.change, Change::Retained);
        query("DELETE FROM public.memory_contact_identities WHERE contact_item_id=$1::text::uuid")
            .bind(item).execute(&mut *tx).await.unwrap();
        let successor = observe(&mut tx, &database, observation(owner, external)).await.unwrap();
        assert_ne!(successor.item_id, *item);
        assert_eq!(successor.change, Change::Created);
        assert_eq!(query_scalar::<_, i64>("SELECT count(*) FROM public.memory_contact_identities WHERE contact_item_id=$1::text::uuid")
            .bind(item).fetch_one(&mut *tx).await.unwrap(), 0);
        query("UPDATE public.memory_items SET deleted_at=pg_catalog.now() WHERE id=$1::text::uuid")
            .bind(&successor.item_id).execute(&mut *tx).await.unwrap();
        assert!(matches!(observe(&mut tx, &database, observation(owner, external)).await, Err(ContactProblem::Invalid(_))));

        query("ALTER TABLE public.memory_contact_identities ADD CONSTRAINT synthetic_contact_failure
            CHECK (external_id <> 'rejected-fixture')").execute(&mut *tx).await.unwrap();
        let mut savepoint = tx.begin().await.unwrap();
        let fault = observe(&mut savepoint, &database, observation(owner, "rejected-fixture")).await.unwrap_err();
        assert!(fault.to_string().contains("publish the strong Messenger contact identity: SQLSTATE 23514"));
        assert!(!fault.to_string().contains("rejected-fixture"));
        savepoint.rollback().await.unwrap();
        let rolled_back: bool = query_scalar("SELECT NOT EXISTS(SELECT 1 FROM public.memory_items WHERE managed_source_ref=$1)")
            .bind(reference(&observation(owner,"rejected-fixture"))).fetch_one(&mut *tx).await.unwrap();
        assert!(rolled_back);
        tx.rollback().await.unwrap();
    }
}
