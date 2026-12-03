//! Restore exact Hermes session scopes from durable messaging routes.

use std::collections::{BTreeSet, HashMap, HashSet};

use galaris_database::{Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::{
    dataset_merge::{Counts, transactional},
    native_action::sql_diagnostic,
    native_data::ReconcileContext,
};
use sha2::{Digest, Sha256};

type Tx<'a> = Transaction<'a, Postgres>;
type Routes = HashMap<(String, String), BTreeSet<i32>>;

struct Binding {
    id: i32,
    hash: String,
    platform: String,
    key: String,
    session: String,
}

#[derive(PartialEq, Eq)]
struct Scope {
    hash: String,
    platform: String,
    key: String,
}

fn legacy_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}'))
}

fn platform(raw: &str, messenger: &str) -> String {
    match legacy_trim(raw).to_lowercase().replace('-', "_").as_str() {
        "nextcloud" | "talk" => "nextcloud_talk".into(),
        "onebot" => "one_bot".into(),
        "messenger" => messenger.into(),
        "" => raw.into(),
        normalized => normalized.into(),
    }
}

fn key(platform: &str, original: &str) -> String {
    if platform != "one_bot" {
        return original.into();
    }
    let split = |room: &str| !room.is_empty() && !room.starts_with("group:") && !room.starts_with("direct:");
    if let Some(room) = original.strip_prefix("room:") {
        return if split(room) { format!("room:group:{room}") } else { original.into() };
    }
    match original.split_once(":room:") {
        Some((prefix, room)) if split(room) => format!("{prefix}:room:group:{room}"),
        _ => original.into(),
    }
}

fn scope_hash(platform: &str, key: &str) -> String {
    let mut sha = Sha256::new();
    sha.update(platform.as_bytes());
    sha.update([0]);
    sha.update(key.as_bytes());
    format!("{:x}", sha.finalize())
}

fn valid_session(raw: &str) -> Option<&str> {
    let session = legacy_trim(raw);
    (!session.is_empty() && session.chars().count() <= 256
        && !session.bytes().any(|b| matches!(b, 0..=31 | 127)))
        .then_some(session)
}

fn derived(session: &str, key: &str) -> bool {
    key.rsplit(':').next() == Some(session)
        || key.split_once(':').is_some_and(|(_, tail)| tail == session)
        || key.split_once(":room:").is_some_and(|(_, room)| room == session)
}

fn canonical(binding: &Binding, messenger: &str, routes: &Routes) -> Scope {
    let platform = platform(&binding.platform, messenger);
    let mut key = key(&platform, &binding.key);
    if let Some(room) = key.strip_prefix("room:")
        && let Some(connections) = routes.get(&(platform.clone(), room.to_owned()))
        && connections.len() == 1
        && let Some(connection) = connections.first()
    {
        key = format!("connection:{connection}:room:{room}");
    }
    Scope { hash: scope_hash(&platform, &key), platform, key }
}

async fn bindings(tx: &mut Tx<'_>, db: &Settings, agent: i32) -> Result<Vec<Binding>, String> {
    query(
        "SELECT id, scope_hash, message_platform, conversation_key, session_id
         FROM public.hermes_session_bindings WHERE agent_id = $1 ORDER BY id FOR UPDATE",
    )
    .bind(agent).fetch_all(&mut **tx).await
    .and_then(|rows| rows.into_iter().map(|row| Ok(Binding {
        id: row.try_get("id")?,
        hash: row.try_get("scope_hash")?,
        platform: row.try_get("message_platform")?,
        key: row.try_get("conversation_key")?,
        session: row.try_get("session_id")?,
    })).collect())
    .map_err(|error| sql_diagnostic(db, "read Hermes session bindings", &error))
}

async fn routes(
    tx: &mut Tx<'_>, db: &Settings, agent: i32, bindings: &[Binding], messenger: &str,
) -> Result<Routes, String> {
    let rooms = bindings.iter().filter_map(|binding| {
        key(&platform(&binding.platform, messenger), &binding.key).strip_prefix("room:").map(str::to_owned)
    }).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>();
    let mut routes = Routes::new();
    for batch in rooms.chunks(200) {
        // Tasks include archived routes. The canonical journal intentionally
        // excludes deleted messages, matching the public ORM history filter.
        let rows = query(
            "SELECT message_platform AS platform, message_group_id AS room, messenger_connection_id AS connection
             FROM public.tasks WHERE agent_id = $1 AND message_group_id = ANY($2::text[])
               AND message_platform IS NOT NULL AND messenger_connection_id IS NOT NULL
             UNION
             SELECT m.platform, m.room_id AS room, m.connection_id AS connection
             FROM public.connections c JOIN public.messenger_messages m ON m.connection_id = c.id
             WHERE c.agent_id = $1 AND m.room_id = ANY($2::text[]) AND m.deleted_at IS NULL",
        )
        .bind(agent).bind(batch).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(db, "read durable Hermes route evidence", &error))?;
        let decode = |e| sql_diagnostic(db, "decode durable Hermes route evidence", &e);
        for row in rows {
            let raw: String = row.try_get("platform").map_err(decode)?;
            let room: String = row.try_get("room").map_err(decode)?;
            let connection: i32 = row.try_get("connection").map_err(decode)?;
            routes.entry((platform(&raw, messenger), room)).or_default().insert(connection);
        }
    }
    Ok(routes)
}

async fn opaque_session(
    tx: &mut Tx<'_>, db: &Settings, reserved: &mut HashSet<String>,
) -> Result<String, String> {
    loop {
        let session: String = query_scalar("SELECT 'galaris_' || replace(gen_random_uuid()::text, '-', '')")
            .fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "allocate an opaque Hermes session", &error))?;
        if reserved.insert(session.clone()) {
            return Ok(session);
        }
    }
}

async fn reconcile_agent(
    tx: &mut Tx<'_>, db: &Settings, agent: i32, messenger: &str,
) -> Result<(), String> {
    let bindings = bindings(tx, db, agent).await?;
    let routes = routes(tx, db, agent, &bindings, messenger).await?;
    let targets: Vec<_> = bindings.iter().map(|row| canonical(row, messenger, &routes)).collect();
    let mut occupied: HashMap<&str, usize> = bindings.iter().enumerate()
        .map(|(index, row)| (row.hash.as_str(), index)).collect();
    let mut reserved: HashSet<_> = bindings.iter().filter_map(|row| valid_session(&row.session))
        .map(str::to_owned).collect();
    let mut seen = HashSet::new();

    for (index, (row, target)) in bindings.iter().zip(&targets).enumerate() {
        if let Some(&survivor) = occupied.get(target.hash.as_str()).filter(|&&other| other != index) {
            // A canonical pointer already owns this scope. Never treat a hash
            // stored for a different logical scope as evidence for deletion.
            if targets[survivor] != *target {
                return Err(format!("Conflicting Hermes scope digest for agent {agent}, binding {}", row.id));
            }
            query("DELETE FROM public.hermes_session_bindings WHERE id = $1")
                .bind(row.id).execute(&mut **tx).await
                .map_err(|error| sql_diagnostic(db, "remove duplicate Hermes scope alias", &error))?;
            occupied.remove(row.hash.as_str());
            continue;
        }
        occupied.remove(row.hash.as_str());
        occupied.insert(target.hash.as_str(), index);
        let valid = valid_session(&row.session);
        let session = if valid.is_none_or(|value| {
            // Check the final key too, so namespace repair cannot turn an
            // otherwise valid old session into a derived one on the next run.
            derived(&row.session, &row.key) || derived(value, &target.key) || !seen.insert(value.to_owned())
        }) {
            opaque_session(tx, db, &mut reserved).await?
        } else {
            row.session.clone()
        };
        if (row.hash.as_str(), row.platform.as_str(), row.key.as_str(), row.session.as_str())
            != (target.hash.as_str(), target.platform.as_str(), target.key.as_str(), session.as_str())
        {
            query(
                "UPDATE public.hermes_session_bindings SET scope_hash = $2, message_platform = $3,
                 conversation_key = $4, session_id = $5, updated_at = clock_timestamp() WHERE id = $1",
            )
            .bind(row.id).bind(&target.hash).bind(&target.platform).bind(&target.key).bind(session)
            .execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(db, "repair Hermes session scope", &error))?;
        }
    }
    Ok(())
}

pub async fn reconcile(context: ReconcileContext<'_>) -> Result<(), String> {
    let database = context.database;
    transactional(database, async |tx| {
        // A newly inserted canonical pointer cannot race alias retirement.
        // This leaves normal readers unblocked and serializes writers only
        // while the upgrade's consistent pass is in progress.
        query("LOCK TABLE public.hermes_session_bindings IN EXCLUSIVE MODE")
            .execute(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "serialize Hermes session reconciliation", &error))?;
        let messenger: Option<Option<String>> = query_scalar("SELECT value FROM public.params WHERE name = 'MESSENGER_DRIVER'")
            .fetch_optional(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "read configured legacy messenger driver", &error))?;
        let messenger = messenger.as_ref().and_then(|raw| raw.as_deref()).map(legacy_trim)
            .filter(|value| matches!(*value, "nextcloud_talk" | "matrix" | "one_bot" | "telegram" | "whatsapp"))
            .unwrap_or("nextcloud_talk");
        let mut last = None::<i32>;
        loop {
            let next: Option<i32> = query_scalar(
                "SELECT agent_id FROM public.hermes_session_bindings
                 WHERE ($1::integer IS NULL OR agent_id > $1) ORDER BY agent_id LIMIT 1",
            ).bind(last).fetch_optional(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "select Hermes reconciliation agent", &error))?;
            let Some(agent) = next else { return Ok(Counts::default()); };
            reconcile_agent(tx, database, agent, messenger).await?;
            last = Some(agent);
        }
    }).await?;
    Ok(())
}
