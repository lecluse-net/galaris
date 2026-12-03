//! Rebuild the private editorial Memory projection of a canonical Agent.

use std::sync::LazyLock;

use galaris_database::{Acquire, PgConnection, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::{native_action::sql_diagnostic, native_data::{ReconcileContext, ReconcileEvent}};
use galaris_editorial::{Profile, convert_legacy_markdown, normalize_html, visible_text};
use regex::{Captures, Regex};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const KEY: &str = "app.memory.agent_source_projections";
pub(super) const VERSION: i32 = 2;
pub(super) const MISSING: &str = "_Non renseigné._";
const SENSITIVE: &str = "_[contenu sensible retiré]_";

static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\p{L}\p{N}_]$").unwrap());
static PRIVATE_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(
    r"(?i)-----beg[i\u{130}\u{131}]n (?:rsa |ec |openssh )?pr[i\u{130}\u{131}]vate key-----"
).unwrap());
static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(
    r#"(?i)(ap[i\u{130}\u{131}][_ -]?key|password|passwd|token|secret)([\s\u{1c}-\u{1f}]*[:=][\s\u{1c}-\u{1f}]*)(<redacted>|[^\s\u{1c}-\u{1f},;<>"']+)"#,
).unwrap());
static BEARER: LazyLock<Regex> = LazyLock::new(|| Regex::new(
    r"(?i)bearer[\s\u{1c}-\u{1f}]+[a-z0-9._~+/=\u{130}\u{131}-]{12,}"
).unwrap());

fn word(ch: char) -> bool { WORD.is_match(ch.encode_utf8(&mut [0; 4])) }
fn space(ch: char) -> bool { ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch) }
fn strip(value: &str) -> &str { value.trim_matches(space) }

fn replace_at_word_start(
    source: &str, pattern: &Regex, replace: impl Fn(&Captures<'_>, &str) -> String,
) -> String {
    let mut result = String::new();
    let (mut scan, mut consumed) = (0, 0);
    while let Some(captures) = pattern.captures_at(source, scan) {
        let found = captures.get(0).expect("the entire credential match");
        let prefix = &source[..found.start()];
        if prefix.chars().next_back().is_some_and(word) {
            // A rejected boundary must not swallow a later, genuine match.
            scan = found.start() + found.as_str().chars().next().unwrap().len_utf8();
            continue;
        }
        result.push_str(&source[consumed..found.start()]);
        result.push_str(&replace(&captures, prefix));
        scan = found.end();
        consumed = scan;
    }
    result.push_str(&source[consumed..]);
    result
}

pub(super) fn redact(value: &str) -> Option<String> {
    if PRIVATE_KEY.is_match(value) { return None }
    let assignment = replace_at_word_start(value, &ASSIGNMENT, |captures, prefix| {
        let (key, separator, raw) = (&captures[1], &captures[2], &captures[3]);
        let prose_secret = key.replace('ſ', "s").eq_ignore_ascii_case("secret") && separator.contains(':')
            && prefix.chars().rev().find(|&ch| matches!(ch, '\r' | '\n') || !space(ch)).is_some_and(word);
        if prose_secret || matches!(raw.to_ascii_lowercase().as_str(), "[redacted]" | "<redacted>" | "***" | "xxxxx" | "example") {
            captures[0].to_owned()
        } else {
            format!("{key}{separator}[redacted]")
        }
    });
    Some(replace_at_word_start(&assignment, &BEARER, |_, _| "Bearer [redacted]".into()))
}

pub(super) fn safe_text(value: &str, limit: usize) -> String {
    let value = strip(value);
    if value.is_empty() { return MISSING.into() }
    let Some(filtered) = redact(value) else { return SENSITIVE.into() };
    match filtered.char_indices().nth(limit) {
        None => filtered,
        Some((offset, _)) => format!("{}\n\n_[contenu tronqué]_", filtered[..offset].trim_end_matches(space)),
    }
}

pub(super) fn safe_inline(value: &str) -> String {
    safe_inline_limit(value, 500)
}

pub(super) fn safe_inline_limit(value: &str, limit: usize) -> String {
    safe_text(value, limit).split(space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

pub(super) fn agent_name(id: i32, first: &str, last: &str) -> String {
    let name = [safe_inline(first), safe_inline(last)].into_iter()
        .filter(|value| !value.is_empty() && value != MISSING).collect::<Vec<_>>().join(" ");
    if name.is_empty() { format!("Agent #{id}") } else { name }
}

fn substitute_fragment(source: &str, fragment: &str, marker: &str) -> String {
    let mut output = String::new();
    let mut tail = 0;
    for (offset, _) in source.match_indices(fragment) {
        let end = offset + fragment.len();
        if (offset == 0 || source.as_bytes()[offset - 1] == b'\n')
            && (end == source.len() || source.as_bytes()[end] == b'\n')
        {
            output.push_str(&source[tail..offset]);
            output.push_str(marker);
            tail = end;
        }
    }
    output.push_str(&source[tail..]);
    output
}

struct Agent<'a> {
    id: i32, code: &'a str, title: &'a str, first: &'a str, last: &'a str, teams: &'a str,
    job_title: &'a str, driver: &'a str, description: &'a str, personality: &'a str,
    created: &'a str, updated: &'a str,
}

pub(super) struct Projection {
    pub(super) title: String,
    pub(super) html: String,
    pub(super) search: String,
    pub(super) keywords: String,
    pub(super) metadata: String,
    provenance: String,
    pub(super) digest: String,
    pub(super) semantic: String,
}

fn hash(value: &str) -> String { format!("{:x}", Sha256::digest(value.as_bytes())) }

fn build(agent: Agent<'_>, max_bytes: usize) -> Result<Projection, String> {
    // Agent's public admission owns this code grammar. Do not normalize a
    // corrupt identity during a derived-state reconciliation.
    if agent.code.is_empty() || !agent.code.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)) {
        return Err("The canonical Agent code is invalid".into());
    }
    let name = agent_name(agent.id, agent.first, agent.last);
    let title = format!("Profil agent — {name}");
    let bullet = |label: &str, value: &str| format!("- **{label} :** {}", safe_inline(value));
    let markdown = [
        format!("# Profil agent — {name}"), String::new(),
        "> Projection générée automatiquement depuis la fiche Agent de Galaris. ".into(),
        "> La fiche Agent reste la source de vérité.".into(), String::new(), "## Identité".into(), String::new(),
        bullet("ID Galaris", &agent.id.to_string()), bullet("Code", agent.code), bullet("Civilité", agent.title),
        bullet("Prénom", agent.first), bullet("Nom", agent.last), bullet("Équipes", agent.teams), String::new(),
        "## Fonction".into(), String::new(), bullet("Intitulé du poste", agent.job_title),
        bullet("Moteur agentique", agent.driver), String::new(), "### Fiche de poste".into(), String::new(),
        safe_text(agent.description, 100_000), String::new(), "## Personnalité".into(), String::new(),
        safe_text(agent.personality, 100_000), String::new(), "## Repères".into(), String::new(),
        bullet("Créé le", agent.created), bullet("Mis à jour le", agent.updated),
    ].join("\n") + "\n";
    let code = agent.code.to_ascii_lowercase();
    let keywords = json!(["agent", "profile", "profil", "identity", "identité", "personality", "personnalité",
                          "job", "poste", format!("agent:{}", agent.id), format!("agent-code:{code}")]);
    let provenance = json!({"projection_version":VERSION,"source_kind":"agent","agent_id":agent.id,"agent_code":code});
    prepare(title, markdown, &[agent.description, agent.personality], keywords, provenance,
        format!("agent-{}.html", agent.id), max_bytes)
}

pub(super) fn prepare(
    title: String, mut markdown: String, raw_fragments: &[&str], keywords: Value,
    mut provenance: Value, filename: String, max_bytes: usize,
) -> Result<Projection, String> {
    let title: String = strip(&title).chars().take(500).collect();
    let bad_editorial = |_| "Could not render the canonical rich-text Memory projection".to_owned();
    let mut fragments = Vec::new();
    for (index, &raw) in raw_fragments.iter().enumerate() {
        let safe = safe_text(raw, 100_000);
        if raw.is_empty() || !markdown.contains(&safe) { continue }
        let marker = format!("GALARISEDITORIALFRAGMENT{index}END");
        markdown = substitute_fragment(&markdown, &safe, &marker);
        // The legacy projector reinserts the normalized fragment. Its final
        // Memory admission still refuses any credentials reintroduced here.
        fragments.push((marker, normalize_html(raw, Profile::RichText, true).map_err(bad_editorial)?));
    }
    let mut html = convert_legacy_markdown(&markdown, Profile::RichText).map_err(bad_editorial)?.html;
    for (marker, fragment) in fragments { html = html.replace(&format!("<p>{marker}</p>"), &fragment); }
    let html = normalize_html(&html, Profile::RichText, true).map_err(bad_editorial)?;
    if redact(&html).as_deref() != Some(html.as_str()) {
        return Err("The Memory projection contains credential-like material".into());
    }
    if html.len() > max_bytes { return Err("The Memory projection exceeds the configured resource byte limit".into()); }
    let search = visible_text(&html, false).map_err(bad_editorial)?.chars().take(2_000_000).collect();
    let mut metadata = provenance.clone();
    metadata["memory_filename"] = json!(filename);
    provenance["managed_projection"] = Value::Bool(true);
    let digest = hash(&html);
    let semantic = hash(&json!({"content_hash":digest,"content_type":"text","keywords":keywords,
        "media_type":"text/html","summary_hash":"","title":strip(&title),"version":6}).to_string());
    Ok(Projection { title, html, search, keywords: keywords.to_string(), metadata: metadata.to_string(),
        provenance: provenance.to_string(), digest, semantic })
}

const NEXT_AGENT: &str = "
    SELECT a.id, a.code, a.first_name, a.last_name, a.agent_driver, t.label,
           coalesce(a.job_title, '') job_title, coalesce(a.job_description, '') description,
           coalesce(a.personality, '') personality, a.memory_item_id::text memory_item_id,
           coalesce((SELECT string_agg(g.name, ', ' ORDER BY g.\"order\", g.name, g.id)
               FROM public.agent_teams m JOIN public.agent_groups g ON g.id = m.team_id
               WHERE m.agent_id = a.id AND g.deleted_at IS NULL), '') teams,
           to_char(a.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS') ||
               CASE WHEN extract(microseconds FROM a.created_at)::bigint % 1000000 = 0 THEN ''
                    ELSE to_char(a.created_at AT TIME ZONE 'UTC', '.US') END || '+00:00' AS created,
           coalesce(to_char(a.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS') ||
               CASE WHEN extract(microseconds FROM a.updated_at)::bigint % 1000000 = 0 THEN ''
                    ELSE to_char(a.updated_at AT TIME ZONE 'UTC', '.US') END || '+00:00', '') AS updated
    FROM public.agents a JOIN public.titles t ON t.id = a.title_id
    WHERE a.deleted_at IS NULL AND a.id > $1 AND (a.memory_item_id IS NULL OR EXISTS (
        SELECT 1 FROM public.memory_items i WHERE i.id=a.memory_item_id AND i.deleted_at IS NULL AND i.source_managed
          AND ((i.metadata->>'projection_version') IS NULL OR (i.metadata->>'projection_version')::integer < $2)
    ))
    ORDER BY a.id LIMIT 1 FOR UPDATE OF a";

async fn publish(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, row: &galaris_database::PgRow, max_bytes: usize,
) -> Result<(), String> {
    let id: i32 = row.get("id");
    let src = format!("agent:{id}");
    let pointed: Option<&str> = row.get("memory_item_id");
    let rendered = build(Agent {
        id, code: row.get("code"), title: row.get("label"), first: row.get("first_name"), last: row.get("last_name"),
        teams: row.get("teams"), job_title: row.get("job_title"), driver: row.get("agent_driver"),
        description: row.get("description"), personality: row.get("personality"), created: row.get("created"), updated: row.get("updated"),
    }, max_bytes)?;
    let item = publish_private(tx, database, PrivateSource {
        owner: id, kind: "agent", reference: &src, pointed, restore_goal_owner: false,
    }, &rendered).await?;
    if pointed != Some(item.as_str()) {
        query("UPDATE public.agents SET memory_item_id=$2::text::uuid, updated_at=now() WHERE id=$1")
            .bind(id).bind(&item).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "attach the Memory projection to its canonical Agent", &error))?;
    }
    Ok(())
}

pub(super) struct PrivateSource<'a> {
    pub owner: i32,
    pub kind: &'static str,
    pub reference: &'a str,
    pub pointed: Option<&'a str>,
    /// Goal ownership may have changed through the protected Document workflow.
    pub restore_goal_owner: bool,
}

/// Update one exact native source-managed projection in its caller's transaction.
pub(super) async fn publish_private(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, source: PrivateSource<'_>, rendered: &Projection,
) -> Result<String, String> {
    let PrivateSource { owner, kind, reference: src, pointed, restore_goal_owner } = source;
    let existing = query(
        "SELECT id::text id, title, source_managed, owner_agent_id, owner_user_id, node_kind, topic_id IS NOT NULL has_topic,
                provider_code, read_only, managed_source_kind, managed_source_ref, content_type, media_type, content_hash,
                content_profile_version, semantic_fingerprint, keywords = $3::text::jsonb AS same_keywords,
                metadata = $4::text::jsonb AS same_metadata
         FROM public.memory_items WHERE deleted_at IS NULL AND
             (id=$1::text::uuid OR (source_managed AND managed_source_kind=$5 AND managed_source_ref=$2))
         ORDER BY (id=$1::text::uuid) DESC NULLS LAST LIMIT 1 FOR UPDATE",
    ).bind(pointed).bind(src).bind(&rendered.keywords).bind(&rendered.metadata).bind(kind)
        .fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "lock the private source Memory projection", &error))?;
    let (item, revision, enqueue) = if let Some(old) = existing {
        let owner_changed = old.get::<Option<i32>, _>("owner_agent_id") != Some(owner);
        if !old.get::<bool, _>("source_managed") || old.get::<Option<&str>, _>("managed_source_kind") != Some(kind)
            || old.get::<Option<&str>, _>("managed_source_ref") != Some(src)
            || (owner_changed && !restore_goal_owner)
            || old.get::<Option<i32>, _>("owner_user_id").is_some() || old.get::<bool, _>("has_topic")
            || old.get::<&str, _>("node_kind") != "memory" || old.get::<&str, _>("provider_code") != "native"
        {
            return Err("The source points to a different, non-native or user-managed Memory item".into());
        }
        let item: String = old.get("id");
        let body = old.get::<&str, _>("content_hash") != rendered.digest;
        let keywords_changed = !old.get::<bool, _>("same_keywords");
        let changed = owner_changed || body || keywords_changed || old.get::<&str, _>("title") != rendered.title
            || !old.get::<bool, _>("same_metadata") || !old.get::<bool, _>("read_only")
            || old.get::<&str, _>("content_type") != "text" || old.get::<&str, _>("media_type") != "text/html";
        let enqueue = old.get::<&str, _>("semantic_fingerprint") != rendered.semantic;
        if changed || enqueue || old.get::<Option<i32>, _>("content_profile_version") != Some(1) {
            query(
                "UPDATE public.memory_items SET title=$2, metadata=$3::text::jsonb, keywords=$4::text::jsonb,
                   owner_agent_id=$12,
                   content_type='text', media_type='text/html', content_profile_version=1, read_only=true,
                   content=CASE WHEN $9 THEN $5 ELSE content END,
                   content_hash=CASE WHEN $9 THEN $6 ELSE content_hash END,
                   size_bytes=CASE WHEN $9 THEN octet_length($5) ELSE size_bytes END,
                   search_text=CASE WHEN $9 THEN $7 ELSE search_text END,
                   resource_id=CASE WHEN $9 THEN gen_random_uuid()::text ELSE resource_id END,
                   semantic_fingerprint=$8, updated_at=CASE WHEN $10 THEN now() ELSE updated_at END,
                   revision=revision + ($11::boolean::integer), lock_version=lock_version+1
                 WHERE id=$1::text::uuid",
            ).bind(&item).bind(&rendered.title).bind(&rendered.metadata).bind(&rendered.keywords)
                .bind(&rendered.html).bind(&rendered.digest).bind(&rendered.search).bind(&rendered.semantic)
                .bind(body).bind(body || keywords_changed).bind(changed).bind(owner).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "write the revised source Memory projection", &error))?;
        }
        (item, changed, enqueue)
    } else {
        let item: String = query_scalar(
            "INSERT INTO public.memory_items (id, owner_agent_id, resource_id, content, title, content_type,
                 media_type, content_profile_version, keywords, metadata, read_only, source_managed, managed_source_kind,
                 managed_source_ref, content_hash, size_bytes, search_text, semantic_fingerprint)
             VALUES(gen_random_uuid(), $1, gen_random_uuid()::text, $2, $3, 'text', 'text/html', 1,
                 $4::text::jsonb, $5::text::jsonb, true, true, $10, $6, $7, octet_length($2), $8, $9)
             RETURNING id::text",
        ).bind(owner).bind(&rendered.html).bind(&rendered.title).bind(&rendered.keywords).bind(&rendered.metadata)
            .bind(src).bind(&rendered.digest).bind(&rendered.search).bind(&rendered.semantic).bind(kind)
            .fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "create the private source Memory projection", &error))?;
        (item, true, true)
    };
    publish_projection_receipts(tx, database, &item, kind, src, rendered, revision, enqueue).await?;
    Ok(item)
}

/// All inline managed editorial projections carry the same revision,
/// source provenance and semantic indexing intent.
pub(super) async fn publish_projection_receipts(
    tx: &mut Transaction<'_, Postgres>, database: &Settings, item: &str,
    kind: &str, src: &str, rendered: &Projection, revision: bool, enqueue: bool,
) -> Result<(), String> {
    if revision {
        query(
            "INSERT INTO public.memory_revisions (id, item_id, revision, provider_code, resource_id, content,
                    content_hash, content_type, media_type, content_profile_version, filename, title, keywords, metadata, temporal)
             SELECT gen_random_uuid(), id, revision, provider_code, resource_id, content, content_hash,
                    content_type, media_type, content_profile_version, metadata->>'memory_filename', title, keywords, metadata, temporal
             FROM public.memory_items WHERE id=$1::text::uuid",
        ).bind(item).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "publish the historical source Memory revision", &error))?;
    }
    query(
        "INSERT INTO public.memory_sources AS prior (id, item_id, source_kind, source_ref, excerpt, content_hash, metadata)
         SELECT gen_random_uuid(), id, $4, $2, left(search_text, 8000), content_hash, $3::text::jsonb
           FROM public.memory_items WHERE id=$1::text::uuid
         ON CONFLICT(item_id,source_kind,source_ref) DO UPDATE SET excerpt=excluded.excerpt,
              content_hash=excluded.content_hash, metadata=excluded.metadata
         WHERE (prior.excerpt,prior.content_hash,prior.metadata) IS DISTINCT FROM
               (excluded.excerpt,excluded.content_hash,excluded.metadata)",
    ).bind(item).bind(src).bind(&rendered.provenance).bind(kind).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "publish the canonical source Memory provenance", &error))?;
    if enqueue {
        query(
            "INSERT INTO public.memory_automation_jobs (id,kind,idempotency_key,payload)
             VALUES(gen_random_uuid(), 'semantic_index', encode(sha256(convert_to(
                 'semantic_index:' || $1::text || ':' || $2::text || ':' || gen_random_uuid()::text, 'UTF8')), 'hex'),
                 jsonb_build_object('item_id', $1::text, 'source_fingerprint', $2::text))",
        ).bind(item).bind(&rendered.semantic).execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "queue the committed source Memory semantic projection", &error))?;
    }
    Ok(())
}

pub(super) async fn read_limit(connection: &mut PgConnection, database: &Settings) -> Result<usize, String> {
    let limit: Option<String> = query_scalar::<_, Option<String>>("SELECT value FROM public.params WHERE name='MEMORY_RESOURCE_MAX_BYTES'")
        .fetch_optional(connection).await
        .map_err(|error| sql_diagnostic(database, "read the declared Memory storage byte limit", &error))?.flatten();
    limit.as_deref().map(strip).unwrap_or("100000000").parse::<usize>()
        .ok().filter(|limit| *limit >= 1024).ok_or_else(|| "The configured Memory resource byte limit is invalid".into())
}

pub async fn reconcile(context: ReconcileContext<'_>) -> Result<(), String> {
    let database = context.database;
    let mut connection = database.connect_for_write("galaris-dbadmin-agent-source-memory").await?;
    let max_bytes = read_limit(&mut connection, database).await?;
    let mut cursor = 0_i32;
    let mut failures = Vec::new();
    loop {
        let mut tx = connection.begin().await
            .map_err(|error| sql_diagnostic(database, "begin one Agent Memory projection", &error))?;
        let row = query(NEXT_AGENT).bind(cursor).bind(VERSION).fetch_optional(&mut *tx).await
            .map_err(|error| sql_diagnostic(database, "find the next unmapped or outdated Agent Memory", &error))?;
        let Some(row) = row else { break };
        cursor = row.get("id");
        if let Err(message) = publish(&mut tx, database, &row, max_bytes).await {
            tx.rollback().await.map_err(|error| format!("{message}\n{}", sql_diagnostic(database,
                "roll back the Agent Memory projection", &error)))?;
            let object = format!("agent:{cursor}");
            (context.report)(ReconcileEvent::Notice { object: object.clone(), message })?;
            failures.push(object);
        } else {
            tx.commit().await.map_err(|error| sql_diagnostic(database, "commit one private Agent Memory projection", &error))?;
        }
        (context.report)(ReconcileEvent::Progress)?;
    }
    if failures.is_empty() { Ok(()) }
    else { Err(format!("Agent Memory projections did not converge: {}", failures.join(", "))) }
}
