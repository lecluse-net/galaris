//! Agent-scoped projection of internal identity discovery. The legacy native
//! provider materializes identity IDs even for users who have never opened Chat.

use galaris_database::{Acquire, Error, Row, query, query_scalar};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Outcome, Scope, Tx};

const MAX_DIRECTORY: usize = 500;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    id: String,
    external: String,
    agent: Option<i32>,
    human: Option<i32>,
}

async fn local_only(tx: &mut Tx<'_>, scope: &Scope, channels: &[String]) -> Result<bool, Error> {
    // The historical aggregate includes every active owned directory route.
    // A provider not implemented here cannot turn into a complete local result.
    let rows = query(
        "SELECT c.id, s.messenger_config->>'service' AS kind
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.agent_id=$1 AND c.active AND c.id<>$2
           AND NULLIF(s.messenger_config->>'service','') IS NOT NULL
         ORDER BY c.id FOR SHARE OF c,s",
    )
    .bind(scope.agent_id)
    .bind(scope.connection_id)
    .fetch_all(&mut **tx)
    .await?;
    for row in rows {
        let value: &str = row.try_get("kind")?;
        let kind = value.trim().to_ascii_lowercase().replace(['-', ' '], "_");
        let kind = match kind.strip_prefix("messenger.").unwrap_or(&kind) {
            "nextcloud" | "talk" => "nextcloud_talk",
            "onebot" => "one_bot",
            other => other,
        };
        if matches!(kind, "matrix" | "nextcloud_talk" | "one_bot" | "internal")
            && channels.iter().any(|enabled| enabled == kind)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) async fn search(
    tx: &mut Tx<'_>,
    scope: &Scope,
    search: &str,
    channels: &[String],
) -> Result<(Outcome, Vec<Identity>), Error> {
    if !local_only(tx, scope, channels).await? {
        return Ok((Outcome::BridgeRequired, Vec::new()));
    }

    let value = search
        .trim_matches(python_space)
        .chars()
        .take(500)
        .collect::<String>()
        .to_lowercase();
    let terms = value
        .split(python_space)
        .filter(|term| !term.is_empty())
        .collect::<Vec<_>>();
    let exact = value.split_once(':').is_some_and(|(kind, id)| {
        matches!(kind, "user" | "agent")
            && !id.is_empty()
            && id.bytes().all(|byte| byte.is_ascii_digit())
    });
    let rows = query(DIRECTORY)
        .bind(scope.agent_id)
        .bind(&terms)
        .bind(exact.then_some(&value))
        .bind((MAX_DIRECTORY + 1) as i64)
        .fetch_all(&mut **tx)
        .await?;
    if rows.len() > MAX_DIRECTORY {
        return Ok((Outcome::DirectoryTooLarge, Vec::new()));
    }
    if rows.is_empty() {
        return Ok((Outcome::NoUsers, Vec::new()));
    }
    let entries = rows.iter().map(|row| {
        let external: &str = row.try_get("external")?;
        let name: &str = row.try_get("name")?;
        let name = name.chars().take(500).collect::<String>();
        let name = name.trim_matches(python_space);
        Ok(json!({"external":external,"name":if name.is_empty() { external } else { name },
            "human":row.try_get::<Option<i32>,_>("human")?,"agent":row.try_get::<Option<i32>,_>("agent")?}))
    }).collect::<Result<Vec<Value>, Error>>()?;

    // This write only gives a known platform identity its own canonical UUID.
    // Conflicting links are never adopted or disclosed, and an incomplete
    // batch cannot leak any identities or commit partial materialization.
    let mut batch = tx.begin().await?;
    let hydrated = query(HYDRATE)
        .bind(scope.service_id)
        .bind(Value::Array(entries))
        .fetch_all(&mut *batch)
        .await;
    let mut users = match hydrated {
        Ok(result) if result.len() == rows.len() => result,
        Ok(_) => { batch.rollback().await?; return Ok((Outcome::InconsistentJournal,Vec::new())); }
        Err(Error::Database(error)) if error.is_unique_violation() => {
            batch.rollback().await?;
            return Ok((Outcome::InconsistentJournal,Vec::new()));
        }
        Err(error) => { batch.rollback().await?; return Err(error); }
    }.iter().map(|row| {
        let display: String = row.try_get("display_name")?;
        let external: String = row.try_get("external_id")?;
        let id: String = row.try_get("id")?;
        let agent: Option<i32> = row.try_get("agent_id")?;
        let human: Option<i32> = row.try_get("galaris_user_id")?;
        let kind = if agent.is_some() { "agent" } else { "human" };
        let agent_field = agent.map(|id| format!("; agent_id: {id}")).unwrap_or_default();
        let line = format!(
            "{display} (id: {id}; external_id: {external}; service_code: chat; channel: internal; type: {kind}{agent_field})"
        );
        Ok((display.to_lowercase(), Identity { id, external, agent, human }, line))
    }).collect::<Result<Vec<_>, Error>>()?;
    users.sort_unstable_by(|a, b| (&a.0, &a.1.id).cmp(&(&b.0, &b.1.id)));
    batch.commit().await?;
    let (identities, lines): (Vec<_>, Vec<_>) = users
        .into_iter()
        .map(|(_, identity, line)| (identity, line))
        .unzip();
    Ok((Outcome::Found(Value::String(lines.join("\n"))), identities))
}

/// Verify only the identities already disclosed by this receipt, never search
/// again or update an identity that has since been retired. Names and other
/// editable fields are deliberately not part of this proof.
pub(super) async fn reopen(
    tx: &mut Tx<'_>,
    scope: &Scope,
    channels: &[String],
    ids: &[Identity],
) -> Result<bool, Error> {
    if ids.len() > MAX_DIRECTORY || !local_only(tx, scope, channels).await? {
        return Ok(false);
    }
    if ids.is_empty() {
        return Ok(true);
    }
    let witness = serde_json::to_value(ids).map_err(|error| Error::Protocol(error.to_string()))?;
    let matches: i64 = query_scalar(r#"
        WITH matched AS (
            SELECT identity.id
            FROM jsonb_to_recordset($1::jsonb) AS seen(id text,external text,agent integer,human integer)
            JOIN public.messenger_users identity ON identity.id=CASE WHEN pg_input_is_valid(seen.id,'uuid') THEN seen.id::uuid END
                     AND identity.service_id=$2 AND identity.external_id=seen.external AND identity.deleted_at IS NULL
                     AND identity.agent_id IS NOT DISTINCT FROM seen.agent AND identity.galaris_user_id IS NOT DISTINCT FROM seen.human
                     AND identity.is_ai=(seen.agent IS NOT NULL)
            WHERE ((seen.agent IS NOT NULL AND seen.human IS NULL AND seen.agent<>$3
                        AND EXISTS(SELECT 1 FROM public.agents a WHERE a.id=seen.agent AND a.deleted_at IS NULL FOR SHARE OF a))
                    OR (seen.agent IS NULL AND seen.human IS NOT NULL
                        AND EXISTS(SELECT 1 FROM public.users u WHERE u.id=seen.human AND u.is_active FOR SHARE OF u)))
            FOR SHARE OF identity
        ) SELECT count(DISTINCT id) FROM matched
    "#).bind(witness).bind(scope.service_id).bind(scope.agent_id).fetch_one(&mut **tx).await?;
    Ok(matches == ids.len() as i64)
}

fn python_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{001c}'..='\u{001f}')
}

const DIRECTORY: &str = r#"
WITH humans AS (
 SELECT 'user:'||u.id::text AS external, coalesce(nullif(u.display_name,''),u.email) AS name,
        u.id AS human, NULL::integer AS agent
 FROM public.users u WHERE u.is_active
   AND ($3::text IS NULL OR 'user:'||u.id::text=$3)
   AND NOT EXISTS (SELECT 1 FROM unnest($2::text[]) term
       WHERE strpos(lower(concat_ws(' ',u.display_name,u.email,'user:'||u.id::text)),term)=0)
 ORDER BY u.id LIMIT $4 FOR SHARE OF u
), agents AS (
 SELECT 'agent:'||a.id::text AS external,
        coalesce(nullif(concat_ws(' ',nullif(a.first_name,''),nullif(a.last_name,'')),''),a.code) AS name,
        NULL::integer AS human, a.id AS agent
 FROM public.agents a WHERE a.deleted_at IS NULL AND a.id<>$1
   AND ($3::text IS NULL OR 'agent:'||a.id::text=$3)
   AND NOT EXISTS (SELECT 1 FROM unnest($2::text[]) term
       WHERE strpos(lower(concat_ws(' ',a.first_name,a.last_name,a.code,a.job_title,'agent:'||a.id::text)),term)=0)
 ORDER BY a.id LIMIT $4 FOR SHARE OF a
)
SELECT * FROM humans UNION ALL SELECT * FROM agents LIMIT $4
"#;

const HYDRATE: &str = r#"
WITH entries AS (
 SELECT * FROM jsonb_to_recordset($2::jsonb) AS entry(external text,name text,agent integer,human integer)
), known AS MATERIALIZED (
 SELECT identity.id::text, identity.external_id, entry.name AS display_name, identity.agent_id, identity.galaris_user_id
 FROM entries entry JOIN public.messenger_users identity ON identity.service_id=$1 AND identity.external_id=entry.external
 WHERE identity.deleted_at IS NULL AND identity.agent_id IS NOT DISTINCT FROM entry.agent
   AND identity.galaris_user_id IS NOT DISTINCT FROM entry.human AND identity.is_ai=(entry.agent IS NOT NULL)
), hydrated AS (
 INSERT INTO public.messenger_users AS identity
  (id,service_id,external_id,display_name,agent_id,galaris_user_id,is_ai)
 SELECT gen_random_uuid(),$1,entry.external,entry.name,entry.agent,entry.human,entry.agent IS NOT NULL
 FROM entries entry WHERE NOT EXISTS (SELECT 1 FROM known WHERE known.external_id=entry.external)
 ORDER BY entry.external
 ON CONFLICT (service_id,external_id) DO UPDATE
 SET display_name=EXCLUDED.display_name, agent_id=EXCLUDED.agent_id,
      galaris_user_id=EXCLUDED.galaris_user_id, is_ai=EXCLUDED.is_ai, deleted_at=NULL, deleted_by=NULL
 WHERE (identity.agent_id IS NULL OR identity.agent_id=EXCLUDED.agent_id)
   AND (identity.galaris_user_id IS NULL OR identity.galaris_user_id=EXCLUDED.galaris_user_id)
   AND (NOT identity.is_ai OR EXCLUDED.is_ai)
 RETURNING id::text,external_id,display_name,agent_id,galaris_user_id
)
SELECT * FROM known UNION ALL SELECT * FROM hydrated
"#;
