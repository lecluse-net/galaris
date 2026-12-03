//! Compatible DbAdmin replay for an admitted cohort of historical Messenger contacts.
//!
//! The Python-owned catalogue node invokes this operation, but remains the
//! release owner until the entire historical input domain is compiled.

#[cfg(test)]
#[path = "contact_replay_tests.rs"]
mod tests;

use std::{borrow::Cow, collections::HashSet, io::{BufRead, Write}};

use galaris_database::{Acquire, Connection, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::sql_diagnostic;
use galaris_dbadmin::native_data::{Catalogue, ReconcileContext, ReconcileEvent};
use galaris_memory::{contact_display, contact_email};
use galaris_memory::messenger_contact_projection::{self, Change, ContactProblem, Observation};
use galaris_params::ParameterEncryption;
use galaris_runtime_protocol::{receive, send};
use galaris_services::effective_parameters::{GlobalMatch, Resolution, global_match, global_matches_with};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

type Tx<'a> = Transaction<'a, Postgres>;
const MAX_FAILURES: usize = 100;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request { database: Settings }

#[derive(Default, Serialize)]
struct Counts {
    rows_scanned: u64,
    contacts_synced: u64,
    ai_senders_skipped: u64,
    invalid_senders_skipped: u64,
    journal_rows_linked: u64,
    output_messages_linked: u64,
    conversation_rounds_linked: u64,
    tasks_linked: u64,
    failures: Vec<String>,
}

enum Outcome { Applied(Counts), NotApplicable }

#[derive(Clone, Copy, PartialEq, Eq)]
enum CommitPolicy { HistoricalReport, AtomicCompiled }

enum InstanceBinding { Pinned(String), AccountAlias(String), Authoritative(String), FirstCreation }

struct Sender<'a> {
    destination: i32,
    owner: i32,
    raw: &'a str,
    canonical: Cow<'a, str>,
    channel: &'static str,
    name: Cow<'a, str>,
    galaris_user: Option<i32>,
    binding: Option<InstanceBinding>,
}

impl<'a> Sender<'a> {
    fn observation(&self) -> Observation<'_> {
        Observation { owner_agent_id: self.owner, messaging_id: self.channel, canonical_user_id: &self.canonical,
            display_name: &self.name, galaris_user_id: self.galaris_user }
    }
}

enum Candidate<'a> { Repair(Sender<'a>), Ai, Invalid, UnprovenProvenance, Delegate }

const CONTRADICTORY_PROVENANCE: &str = "Messenger contact replay found contradictory journal provenance";

/// Required contribution for the standalone DbAdmin coordinator. An
/// unproven history must stop reconciliation without partial publication.
pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_reconciler(
        "app.messenger", "app.messenger.contact_memory",
        &["app.memory.source_projections", "app.messenger.agent_identities"], true, compiled,
    )
}

async fn compiled(context: ReconcileContext<'_>) -> Result<(), String> {
    let mut progress = || (context.report)(ReconcileEvent::Progress);
    match reconcile(context.database, &mut progress, CommitPolicy::AtomicCompiled).await? {
        Outcome::Applied(_) => Ok(()),
        Outcome::NotApplicable => Err("Messenger contact history is outside the compiled reconciliation profile".into()),
    }
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let request: Request = serde_json::from_value(receive(input)?).map_err(|_| "invalid Messenger contact replay request")?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()
        .map_err(|_| "could not start Messenger contact replay")?;
    let mut progress = || send(output, json!({"kind":"progress"})).map_err(str::to_owned);
    let outcome = match runtime.block_on(reconcile(&request.database, &mut progress, CommitPolicy::HistoricalReport)) {
        Ok(outcome) => outcome,
        Err(cause) => {
            let cause = request.database.scrub_secrets(&cause);
            if let Err(report) = send(output, json!({"kind":"error","message":cause})) {
                return Err(format!("{cause}\nreport Messenger contact replay failure: {report}"));
            }
            return Err(cause);
        }
    };
    let frame = match outcome {
        Outcome::Applied(counts) => json!({"kind":"applied","counts":counts}),
        Outcome::NotApplicable => json!({"kind":"not_applicable"}),
    };
    send(output, frame).map_err(str::to_owned)
}

async fn reconcile(
    database: &Settings, progress: &mut dyn FnMut() -> Result<(), String>, policy: CommitPolicy,
) -> Result<Outcome, String> {
    let mut connection = database.connect_for_write("galaris-dbadmin-messenger-contact-replay").await?;
    let mut tx = Connection::begin(&mut connection).await
        .map_err(|error| sql_diagnostic(database, "begin Messenger contact replay", &error))?;
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").execute(&mut *tx).await
        .map_err(|error| sql_diagnostic(database, "stabilize Messenger contact replay input", &error))?;
    let encryption = std::env::var("ENCRYPTION_MASTER_KEY").ok()
        .and_then(|master| ParameterEncryption::new(&master).ok());
    let outcome = async {
        // Never return NotApplicable from the write phase. Two bounded scans
        // share one repeatable snapshot, and admission's Memory method is
        // read-only. No contact, job, provenance or journal row has been touched
        // when this branch returns to the Python owner.
        if !admit(&mut tx, database, encryption.as_ref(), progress, policy).await? {
            return Ok(Outcome::NotApplicable);
        }
        let counts = apply(&mut tx, database, encryption.as_ref(), progress).await?;
        // The transition CLI retains the published rebuild's per-contact
        // failure report. A failed required compiled reconciler must not
        // commit the other scopes and leave an ambiguous partial result.
        if policy == CommitPolicy::AtomicCompiled && !counts.failures.is_empty() {
            return Err(format!("Messenger-contact reconciliation failed for: {}", counts.failures.join(", ")));
        }
        Ok(Outcome::Applied(counts))
    }.await;
    match outcome {
        Ok(applied @ Outcome::Applied(_)) => {
            tx.commit().await.map_err(|error| sql_diagnostic(database, "commit Messenger contact replay", &error))?;
            Ok(applied)
        }
        deferred => {
            match tx.rollback().await {
                Ok(()) => deferred,
                Err(error) => {
                    let rollback = sql_diagnostic(database, "roll back Messenger contact replay", &error);
                    Err(match deferred { Err(cause) => format!("{cause}\n{rollback}"), Ok(_) => rollback })
                }
            }
        }
    }
}

// Do not accept address data over the control pipe. Read only the newest
// persisted inbound row per current (connection, provider sender), ordered as
// in the legacy replay. No `Message.text`, payloads or credentials are loaded.
const CURSOR: &str = "DECLARE messenger_contact_journal NO SCROLL CURSOR FOR
WITH latest AS (
    SELECT DISTINCT ON (message.connection_id,message.user_id)
           message.id,message.connection_id,message.service_id,message.user_id,message.created_at,
           (message.metadata->'sender_display_name')::text display_name,
           message.messenger_user_id,message.sender_messenger_user_id
    FROM public.messenger_messages message
    WHERE message.direction='inbound' AND message.deleted_at IS NULL AND message.user_id IS NOT NULL
    ORDER BY message.connection_id,message.user_id,message.created_at DESC,message.id DESC
)
SELECT latest.connection_id, latest.user_id, latest.display_name, latest.service_id recorded_service,
       route.agent_id, route.service_id, agent.deleted_at IS NOT NULL archived_agent,
       service.messenger_config, identity.galaris_user_id,
       CASE WHEN identity.id IN (latest.messenger_user_id,latest.sender_messenger_user_id)
            THEN identity.id::text END AS witnessed_sender,
       coalesce(identity.is_ai,false) OR EXISTS (
           SELECT 1 FROM public.messenger_users witness
           WHERE witness.id IN (latest.messenger_user_id,latest.sender_messenger_user_id)
             AND witness.service_id=route.service_id AND witness.is_ai
       ) historical_ai,
       identity.deleted_at IS NOT NULL OR EXISTS (
           SELECT 1 FROM public.messenger_users witness
           WHERE witness.id IN (latest.messenger_user_id,latest.sender_messenger_user_id)
             AND (witness.service_id<>route.service_id OR witness.deleted_at IS NOT NULL
                  OR witness.external_id<>latest.user_id)
       ) bad_witness
FROM latest
JOIN public.connections route ON route.id=latest.connection_id
JOIN public.agents agent ON agent.id=route.agent_id
JOIN public.services service ON service.id=route.service_id
LEFT JOIN public.messenger_users identity ON identity.service_id=route.service_id AND identity.external_id=latest.user_id
ORDER BY latest.created_at DESC,latest.id DESC
FOR SHARE OF route, agent, service";

async fn open(tx: &mut Tx<'_>, database: &Settings) -> Result<(), String> {
    query(CURSOR).persistent(false).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "open Messenger contact replay journal", &error))?;
    Ok(())
}

async fn page(tx: &mut Tx<'_>, database: &Settings) -> Result<Vec<galaris_database::PgRow>, String> {
    query("FETCH FORWARD 500 FROM messenger_contact_journal").persistent(false).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "read a bounded Messenger contact replay page", &error))
}

async fn close(tx: &mut Tx<'_>, database: &Settings) -> Result<(), String> {
    query("CLOSE messenger_contact_journal").persistent(false).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "close Messenger contact replay journal", &error))?;
    Ok(())
}

fn space(ch: char) -> bool { ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch) }

fn bridge_binding(raw: &str) -> Option<(&'static str, &'static str)> {
    let normalized = raw.trim_matches(space).to_lowercase().replace(['-', ' '], "_");
    let kind = normalized.strip_prefix("messenger.").unwrap_or(&normalized);
    Some(match kind {
        "matrix" => ("matrix", "user_id"),
        "mail" => ("mail", "user_id"),
        "telegram" => ("telegram", "user_id"),
        "nextcloud_talk" | "talk" | "nextcloud" => ("nextcloud_talk", "login"),
        "one_bot" | "onebot" => ("one_bot", "user_id"),
        "whatsapp" | "wa" => ("whatsapp", "user_id"),
        _ => return None,
    })
}

#[derive(PartialEq, Eq)]
enum InstanceScope { SingleService, Disjoint, PeerAddress(Vec<i32>) }

async fn replay_instance_scope(
    tx: &mut Tx<'_>, database: &Settings, owner: i32, current: i32, channel: &str,
    raw: &str, witnessed: bool, galaris_user: Option<i32>,
) -> Result<InstanceScope, String> {
    // Instance-local sender IDs are not globally unique. The historical
    // Memory scope lacks a Service ID, and a disabled connection can still
    // own an existing Memory identity. A rename changes no IDs and does not
    // create another authority. Look for actual conflicting history on the
    // other instances before considering an exact observation. A peer raw
    // address without enough evidence is still not proof of disjoint scope.
    let mut after = None::<i32>;
    let mut other_instance = false;
    let mut peers = Vec::new();
    loop {
        let rows = query("SELECT service.id, service.messenger_config->'service' kind,
            $5 AND EXISTS (
                SELECT 1 FROM public.messenger_messages history
                JOIN public.connections origin ON origin.id=history.connection_id
                JOIN public.messenger_users sender ON sender.id IN (history.messenger_user_id,history.sender_messenger_user_id)
                  AND sender.service_id=service.id AND sender.external_id=$4
                WHERE origin.agent_id=$1 AND origin.service_id=service.id AND history.service_id=service.id
                  AND history.direction='inbound' AND history.user_id=$4
                  AND NOT ($6::integer IS NOT NULL AND sender.galaris_user_id IS NOT DISTINCT FROM $6)
            ) AS competing_identity,
            EXISTS(SELECT 1 FROM public.messenger_users peer WHERE peer.service_id=service.id AND peer.external_id=$4)
              OR EXISTS(SELECT 1 FROM public.messenger_messages history
                        JOIN public.connections origin ON origin.id=history.connection_id
                        WHERE origin.agent_id=$1 AND origin.service_id=service.id
                          AND history.direction='inbound' AND history.user_id=$4) AS peer_address
            FROM public.services service WHERE service.id <> $2
              AND ($3::integer IS NULL OR service.id > $3)
              AND EXISTS(SELECT 1 FROM public.connections account
                          WHERE account.agent_id=$1 AND account.service_id=service.id)
            ORDER BY service.id LIMIT 64 FOR SHARE OF service")
            .bind(owner).bind(current).bind(after).bind(raw).bind(witnessed).bind(galaris_user)
            .fetch_all(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "prove the instance-local Messenger contact scope", &error))?;
        if rows.is_empty() {
            return Ok(if !peers.is_empty() {
                InstanceScope::PeerAddress(peers)
            } else if other_instance { InstanceScope::Disjoint } else { InstanceScope::SingleService });
        }
        for row in rows {
            let raw: Option<Value> = row.get("kind");
            if raw.as_ref().and_then(Value::as_str).and_then(bridge_binding)
                .is_some_and(|(other, _)| other == channel)
            {
                other_instance = true;
                if row.get::<bool, _>("competing_identity") {
                    return Err("Messenger contact replay found competing proven instance identities".into());
                }
                if row.get::<bool, _>("peer_address") {
                    peers.push(row.get("id"));
                }
            }
            after = Some(row.get("id"));
        }
    }
}

async fn has_exact_unlinked_instance_history(
    tx: &mut Tx<'_>, database: &Settings, sender: &Sender<'_>, service: i32, witness: &str,
) -> Result<bool, String> {
    // The writer will link by exact Connection + raw address. Prove that
    // this does not overwrite a pointer or acquire sparse/retired history.
    // A second Connection to the same Service is not an implicit alias.
    let exact = query_scalar("SELECT NOT EXISTS (
            SELECT 1 FROM public.messenger_messages history
            WHERE history.connection_id=$1 AND history.user_id=$3 AND history.direction='inbound'
              AND (history.deleted_at IS NOT NULL OR history.service_id IS DISTINCT FROM $2
                   OR history.contact_memory_item_id IS NOT NULL
                   OR (history.messenger_user_id IS NULL AND history.sender_messenger_user_id IS NULL)
                   OR (history.messenger_user_id IS NOT NULL AND history.messenger_user_id<>identity.id)
                   OR (history.sender_messenger_user_id IS NOT NULL AND history.sender_messenger_user_id<>identity.id))
        ) AND NOT EXISTS (
            SELECT 1 FROM public.connections peer
            JOIN public.messenger_messages history ON history.connection_id=peer.id
            WHERE peer.agent_id=$5 AND peer.service_id=$2 AND peer.id<>$1
              AND history.direction='inbound' AND history.user_id=$3
        ) FROM public.messenger_users identity
        WHERE identity.id=$4::text::uuid AND identity.service_id=$2 AND identity.external_id=$3
          AND identity.deleted_at IS NULL AND NOT identity.is_ai
          AND identity.galaris_user_id IS NOT DISTINCT FROM $6
          AND ($6::integer IS NULL OR (
              identity.agent_id IS NULL
              AND EXISTS(SELECT 1 FROM public.users account WHERE account.id=$6 AND account.is_active FOR SHARE OF account)
              -- Two observed addresses for the same Galaris account can
              -- change Memory's preparation between admission and apply.
              -- Leave cross-address alias selection to its existing path.
              AND NOT EXISTS (
                  SELECT 1 FROM public.messenger_users alias
                  JOIN public.connections origin ON origin.service_id=alias.service_id
                  JOIN public.messenger_messages history ON history.connection_id=origin.id
                      AND history.direction='inbound' AND history.user_id=alias.external_id
                  WHERE alias.galaris_user_id=$6 AND origin.agent_id=$5 AND alias.id<>identity.id
              )
          ))
        FOR SHARE OF identity")
        .bind(sender.destination).bind(service).bind(sender.raw).bind(witness).bind(sender.owner)
        .bind(sender.galaris_user)
        .fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "prove an unlinked instance contact history", &error))?;
    Ok(exact.unwrap_or(false))
}

async fn has_pinned_galaris_identity(
    tx: &mut Tx<'_>, database: &Settings, sender: &Sender<'_>, service: i32, witness: &str,
    item: &str, user: i32,
) -> Result<bool, String> {
    // The inbound identity and user must still exist independently of Memory.
    // Lock them and the exact existing roster rather than trusting a profile
    // name or assigning the account to a different contact during replay.
    let active = query_scalar::<_, i32>("SELECT account.id FROM public.users account
        JOIN public.messenger_users identity ON identity.galaris_user_id=account.id
        WHERE account.id=$1 AND account.is_active AND identity.id=$2::text::uuid
          AND identity.service_id=$3 AND identity.external_id=$4 AND identity.deleted_at IS NULL
          AND NOT identity.is_ai AND identity.agent_id IS NULL
        FOR SHARE OF account, identity")
        .bind(user).bind(witness).bind(service).bind(sender.raw).fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "verify the pinned Messenger user's active account", &error))?;
    if active.is_none() { return Ok(false); }

    let rows = query("SELECT roster.external_id, roster.galaris_user_id, roster.contact_item_id::text item,
            contact.metadata->'galaris_user_id'=pg_catalog.to_jsonb($2::integer)
              AND EXISTS(SELECT 1 FROM public.memory_sources source WHERE source.item_id=contact.id
                  AND source.source_kind='messenger_contact' AND source.source_ref=contact.managed_source_ref
                  AND source.content_hash=contact.content_hash AND source.metadata->'managed_projection'='true'::jsonb
                  AND source.metadata->>'messaging_id'=$4 AND source.metadata->>'user_id'=$5
                  AND source.metadata->'galaris_user_id'=pg_catalog.to_jsonb($2::integer)) AS recorded
        FROM public.memory_contact_identities roster JOIN public.memory_items contact ON contact.id=$3::text::uuid
        WHERE roster.owner_agent_id=$1 AND roster.identity_kind='galaris_user' AND roster.namespace='galaris'
          AND (roster.external_id=$2::integer::text OR roster.galaris_user_id=$2)
        FOR SHARE OF roster")
        .bind(sender.owner).bind(user).bind(item).bind(sender.channel).bind(sender.raw)
        .fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "verify the pinned Galaris roster and provenance", &error))?;
    let Some(row) = rows.first() else { return Ok(false); };
    let external = user.to_string();
    if rows.len() != 1 || row.get::<&str, _>("item") != item
        || row.get::<Option<i32>, _>("galaris_user_id") != Some(user)
        || row.get::<&str, _>("external_id") != external.as_str()
    {
        return Err("Messenger contact replay found conflicting pinned Galaris identity".into());
    }
    Ok(row.get::<Option<bool>, _>("recorded").unwrap_or(false))
}

async fn pinned_contact_roster(
    tx: &mut Tx<'_>, database: &Settings, sender: &Sender<'_>,
) -> Result<Option<String>, String> {
    // Roster precedence belongs to Memory. Prove its first (exact channel)
    // choice instead of reconstructing its source reference or allowing a
    // Galaris alias to merge two instance-scoped contacts in this path.
    let candidate = query(
        "SELECT contact.id::text item,
            contact.owner_agent_id IS DISTINCT FROM $1 OR contact.owner_user_id IS NOT NULL AS wrong_owner,
            contact.deleted_at IS NULL AND contact.node_kind='memory' AND contact.source_managed
            AND contact.managed_source_kind='messenger_contact' AND contact.metadata->>'messaging_id'=$2
            AND contact.metadata->>'user_id'=$3
            AND coalesce(nullif(contact.metadata->'identities_managed','null'::jsonb),'false'::jsonb)='false'::jsonb
            AND EXISTS (SELECT 1 FROM public.memory_sources source WHERE source.item_id=contact.id
                  AND source.source_kind='messenger_contact' AND source.source_ref=contact.managed_source_ref
                  AND source.content_hash=contact.content_hash AND source.metadata->'managed_projection'='true'::jsonb
                  AND source.metadata->>'messaging_id'=$2 AND source.metadata->>'user_id'=$3) AS compatible
         FROM public.memory_contact_identities roster JOIN public.memory_items contact ON contact.id=roster.contact_item_id
         WHERE roster.owner_agent_id=$1 AND roster.identity_kind='messenger' AND roster.namespace=$2
           AND roster.external_id=$3 FOR SHARE OF roster, contact",
    ).bind(sender.owner).bind(sender.channel).bind(sender.raw).fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "check the exact instance contact roster and provenance", &error))?;
    let Some(candidate) = candidate else { return Ok(None) };
    if candidate.get::<bool, _>("wrong_owner") {
        return Err("Messenger contact replay found conflicting private contact ownership".into());
    }
    Ok(candidate.get::<Option<bool>, _>("compatible").unwrap_or(false).then(|| candidate.get("item")))
}

async fn pinned_instance_contact(
    tx: &mut Tx<'_>, database: &Settings, sender: &Sender<'_>, service: i32, witness: &str,
) -> Result<Option<String>, String> {
    let Some(item) = pinned_contact_roster(tx, database, sender).await? else { return Ok(None) };
    let evidence = query(
        "SELECT EXISTS(SELECT 1 FROM public.messenger_messages history
             WHERE history.connection_id=$1 AND history.service_id=$2 AND history.user_id=$3
               AND history.direction='inbound' AND history.deleted_at IS NULL
               AND $4::text::uuid IN (history.messenger_user_id,history.sender_messenger_user_id)
               AND history.contact_memory_item_id=$5::text::uuid) AS anchored,
            EXISTS(SELECT 1 FROM public.messenger_messages history
                    WHERE history.connection_id=$1 AND history.user_id=$3 AND history.direction='inbound'
                      AND history.deleted_at IS NULL AND (history.service_id IS NULL
                           OR (history.messenger_user_id IS NULL AND history.sender_messenger_user_id IS NULL))) AS sparse,
            EXISTS(SELECT 1 FROM public.messenger_messages history
                    WHERE history.connection_id=$1 AND history.user_id=$3 AND history.direction='inbound'
                      AND ((history.service_id IS NOT NULL AND history.service_id<>$2)
                           OR (history.messenger_user_id IS NOT NULL AND history.messenger_user_id<>$4::text::uuid)
                           OR (history.sender_messenger_user_id IS NOT NULL AND history.sender_messenger_user_id<>$4::text::uuid)
                           OR (history.contact_memory_item_id IS NOT NULL AND history.contact_memory_item_id<>$5::text::uuid)))
              OR EXISTS(SELECT 1 FROM public.messenger_messages history JOIN public.connections origin ON origin.id=history.connection_id
                   WHERE history.direction='inbound' AND history.contact_memory_item_id=$5::text::uuid
                     AND (origin.agent_id<>$6 OR origin.service_id<>$2 OR history.user_id IS DISTINCT FROM $3)) AS conflicting",
    ).bind(sender.destination).bind(service).bind(sender.raw).bind(witness).bind(&item).bind(sender.owner)
        .fetch_one(&mut **tx).await.map_err(|error| sql_diagnostic(database, "verify the historical instance contact binding", &error))?;
    if evidence.get::<bool, _>("conflicting") {
        return Err("Messenger contact replay found conflicting historical instance contact bindings".into());
    }
    if !evidence.get::<bool, _>("anchored") || evidence.get::<bool, _>("sparse") { return Ok(None); }
    if let Some(user) = sender.galaris_user {
        if !has_pinned_galaris_identity(tx, database, sender, service, witness, &item, user).await? {
            return Ok(None);
        }
    }
    Ok(Some(item))
}

async fn historical_disjoint_service_binding(
    tx: &mut Tx<'_>, database: &Settings, sender: &Sender<'_>, service: i32,
) -> Result<Option<InstanceBinding>, String> {
    // Older journal rows only recorded a Connection and raw address. The
    // caller has already excluded every peer Service that knows this raw
    // address. Connections of the same agent to the same Service share one
    // namespace. Only the newest Connection will be linked by replay, but
    // prove the whole Service history before trusting any existing binding.
    let pinned = pinned_contact_roster(tx, database, sender).await?;
    let evidence = query(
        "WITH known AS MATERIALIZED (
           SELECT id, galaris_user_id, deleted_at, agent_id, is_ai FROM public.messenger_users
           WHERE service_id=$1 AND external_id=$2 FOR SHARE
         ), local_journal AS MATERIALIZED (
           SELECT j.service_id, j.messenger_user_id, j.sender_messenger_user_id,
                  j.contact_memory_item_id, j.deleted_at
           FROM public.messenger_messages j JOIN public.connections origin ON origin.id=j.connection_id
           WHERE origin.service_id=$1 AND origin.agent_id=$3 AND j.user_id=$2 AND j.direction='inbound'
           FOR SHARE OF origin
         )
         SELECT NOT EXISTS (SELECT 1 FROM known
                     WHERE galaris_user_id IS NOT NULL OR deleted_at IS NOT NULL OR agent_id IS NOT NULL OR is_ai)
                AND NOT EXISTS (SELECT 1 FROM local_journal j
                     WHERE j.deleted_at IS NOT NULL OR (j.service_id IS NOT NULL AND j.service_id<>$1)
                       OR (j.messenger_user_id IS NOT NULL AND j.messenger_user_id IS DISTINCT FROM (SELECT id FROM known))
                       OR (j.sender_messenger_user_id IS NOT NULL AND j.sender_messenger_user_id IS DISTINCT FROM (SELECT id FROM known))
                       OR (j.contact_memory_item_id IS NOT NULL AND j.contact_memory_item_id IS DISTINCT FROM $4::text::uuid))
                AND NOT EXISTS (SELECT 1 FROM public.messenger_messages j
                     JOIN public.connections origin ON origin.id=j.connection_id
                     WHERE j.direction='inbound' AND j.contact_memory_item_id=$4::text::uuid
                       AND (origin.service_id<>$1 OR origin.agent_id<>$3 OR j.user_id IS DISTINCT FROM $2))
                AND NOT EXISTS (SELECT 1 FROM public.memory_contact_identities alias
                     WHERE alias.contact_item_id=$4::text::uuid AND alias.identity_kind='galaris_user')
                AND NOT EXISTS (SELECT 1 FROM public.memory_items contact
                     WHERE contact.id=$4::text::uuid AND contact.metadata->>'galaris_user_id' IS NOT NULL)
                AS exclusive,
                EXISTS (SELECT 1 FROM local_journal j
                    WHERE j.contact_memory_item_id=$4::text::uuid AND j.deleted_at IS NULL) AS anchored",
    ).bind(service).bind(sender.raw).bind(sender.owner).bind(pinned.as_deref())
        .fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "prove the exclusive historical Messenger service", &error))?;
    if !evidence.get::<bool, _>("exclusive") {
        return Ok(None);
    }
    if let Some(item) = pinned {
        if !evidence.get::<bool, _>("anchored") {
            return Ok(None);
        }
        return match messenger_contact_projection::admits_replay_binding(tx, database, &sender.observation(), &item).await {
            Ok(true) => Ok(Some(InstanceBinding::Pinned(item))),
            Ok(false) | Err(ContactProblem::Invalid(_) | ContactProblem::Unsupported(_)) => Ok(None),
            Err(error) => Err(error.to_string()),
        };
    }
    match messenger_contact_projection::admits_first_creation(tx, database, &sender.observation()).await {
        Ok(true) => Ok(Some(InstanceBinding::FirstCreation)),
        Ok(false) | Err(ContactProblem::Invalid(_) | ContactProblem::Unsupported(_)) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

async fn shared_instance_binding(
    tx: &mut Tx<'_>, database: &Settings, sender: &Sender<'_>,
    service: i32, peers: &[i32], witness: &str, user: i32,
) -> Result<Option<InstanceBinding>, String> {
    // The raw address is not proof of identity across instances. Every
    // overlapping Service must independently identify the same active human.
    let mut services = Vec::with_capacity(peers.len() + 1);
    services.extend_from_slice(peers);
    services.push(service);
    let identities = query(
        "SELECT identity.id::text AS id, identity.service_id FROM public.messenger_users identity
         JOIN public.users account ON account.id=identity.galaris_user_id
         WHERE account.id=$1 AND account.is_active AND identity.service_id=ANY($2)
           AND identity.external_id=$3 AND identity.deleted_at IS NULL
           AND NOT identity.is_ai AND identity.agent_id IS NULL
         ORDER BY identity.service_id FOR SHARE OF account, identity",
    ).bind(user).bind(&services).bind(sender.raw).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "prove the shared Messenger account across Services", &error))?;
    if identities.len() != services.len() || !identities.iter().any(|row| {
        row.get::<i32, _>("service_id") == service && row.get::<&str, _>("id") == witness
    }) {
        return Ok(None);
    }

    let item = pinned_contact_roster(tx, database, sender).await?;
    let history = query(
        "WITH known AS (
           SELECT id, service_id FROM public.messenger_users
           WHERE service_id=ANY($2) AND external_id=$3 AND galaris_user_id=$4
         ), cohort AS (
           SELECT history.contact_memory_item_id, history.deleted_at, origin.service_id,
                history.service_id IS DISTINCT FROM origin.service_id
                OR (history.messenger_user_id IS NULL AND history.sender_messenger_user_id IS NULL)
                OR (history.messenger_user_id IS NOT NULL AND history.messenger_user_id<>known.id)
                OR (history.sender_messenger_user_id IS NOT NULL AND history.sender_messenger_user_id<>known.id) AS inexact,
                (history.service_id IS NOT NULL AND history.service_id<>origin.service_id)
                OR (history.messenger_user_id IS NOT NULL AND history.messenger_user_id<>known.id)
                OR (history.sender_messenger_user_id IS NOT NULL AND history.sender_messenger_user_id<>known.id) AS contradiction
           FROM public.messenger_messages history JOIN public.connections origin ON origin.id=history.connection_id
           JOIN known ON known.service_id=origin.service_id
           WHERE origin.agent_id=$1 AND history.user_id=$3 AND history.direction='inbound'
         )
         SELECT (SELECT count(DISTINCT service_id) FROM cohort WHERE deleted_at IS NULL AND NOT inexact)
                     = cardinality($2) AS all_witnessed,
                EXISTS(SELECT 1 FROM cohort WHERE inexact OR deleted_at IS NOT NULL) AS sparse,
                EXISTS(SELECT 1 FROM cohort WHERE contact_memory_item_id IS NOT NULL) AS linked,
                EXISTS(SELECT 1 FROM cohort WHERE contradiction
                         OR ($5::text IS NOT NULL AND contact_memory_item_id IS NOT NULL
                             AND contact_memory_item_id<>$5::text::uuid))
                OR EXISTS(SELECT 1 FROM public.messenger_messages history
                     JOIN public.connections origin ON origin.id=history.connection_id
                     LEFT JOIN known ON known.service_id=origin.service_id
                     WHERE history.direction='inbound' AND history.contact_memory_item_id=$5::text::uuid
                       AND (origin.agent_id<>$1 OR history.user_id IS DISTINCT FROM $3
                            OR known.id IS NULL)) AS conflicting",
    ).bind(sender.owner).bind(&services).bind(sender.raw).bind(user).bind(item.as_deref())
        .fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "verify shared Messenger journal witnesses and contact binding", &error))?;
    if history.get::<bool, _>("conflicting") {
        return Err("Messenger contact replay found conflicting shared instance contact bindings".into());
    }
    if !history.get::<bool, _>("all_witnessed") || history.get::<bool, _>("sparse") {
        return Ok(None);
    }
    let linked: bool = history.get("linked");
    if let Some(item) = item {
        if !linked || !has_pinned_galaris_identity(tx, database, sender, service, witness, &item, user).await? {
            return Ok(None);
        }
        return Ok(Some(InstanceBinding::Pinned(item)));
    }
    if linked {
        return Ok(None);
    }
    // First creation still belongs to Memory. Reject a pre-existing alias,
    // manual snapshot or successor rather than relocating it between Services.
    match messenger_contact_projection::admits_first_creation(tx, database, &sender.observation()).await {
        Ok(true) => Ok(Some(InstanceBinding::FirstCreation)),
        Ok(false) | Err(ContactProblem::Invalid(_) | ContactProblem::Unsupported(_)) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

// Two distinct instance-local addresses may identify the same person through
// a pre-existing, active Galaris account. An address or display name alone
// never establishes this relationship. Prove the whole account cohort before
// using its roster and repeat the proof after the first alias is published.
async fn distinct_account_alias_binding(
    tx: &mut Tx<'_>, database: &Settings, sender: &Sender<'_>, witness: &str, user: i32,
) -> Result<Option<InstanceBinding>, String> {
    let rows = query(
        "SELECT identity.id::text AS identity, identity.external_id, service.messenger_config->'service' kind,
                evidence.preservable, evidence.witnessed, evidence.anchored, evidence.sparse,
                evidence.routes, evidence.targets, evidence.target
         FROM public.messenger_users identity
         JOIN public.users account ON account.id=identity.galaris_user_id AND account.is_active
         JOIN public.services service ON service.id=identity.service_id
         JOIN LATERAL (
           SELECT count(*) AS observations, count(DISTINCT journal.route) AS routes,
               count(DISTINCT journal.target) AS targets, min(journal.target::text) AS target,
               bool_and(journal.witnessed OR journal.sparse) AS preservable,
               bool_or(journal.witnessed) AS witnessed,
               bool_or(journal.witnessed AND journal.target IS NOT NULL) AS anchored,
               bool_or(journal.sparse) AS sparse
           FROM (
               SELECT origin.id AS route, history.contact_memory_item_id AS target,
                   (history.deleted_at IS NULL AND history.service_id IS NOT DISTINCT FROM service.id
                    AND (history.messenger_user_id IS NOT NULL OR history.sender_messenger_user_id IS NOT NULL)
                    AND (history.messenger_user_id IS NULL OR history.messenger_user_id=identity.id)
                    AND (history.sender_messenger_user_id IS NULL OR history.sender_messenger_user_id=identity.id)) AS witnessed,
                   (history.deleted_at IS NULL AND history.service_id IS NOT DISTINCT FROM service.id
                    AND history.messenger_user_id IS NULL AND history.sender_messenger_user_id IS NULL
                    AND history.contact_memory_item_id IS NOT NULL) AS sparse
               FROM public.messenger_messages history
               JOIN public.connections origin ON origin.id=history.connection_id
               WHERE origin.agent_id=$1 AND origin.service_id=identity.service_id
                   AND history.direction='inbound' AND history.user_id=identity.external_id
           ) journal
         ) evidence ON evidence.observations>0
         WHERE account.id=$2
           AND identity.deleted_at IS NULL AND NOT identity.is_ai AND identity.agent_id IS NULL
           AND NOT EXISTS (
               SELECT 1 FROM public.messenger_users peer
               JOIN public.connections route ON route.service_id=peer.service_id AND route.agent_id=$1
               WHERE peer.service_id<>identity.service_id AND peer.external_id=identity.external_id
           )
         ORDER BY identity.id FOR SHARE OF account, identity, service",
    ).bind(sender.owner).bind(user).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "prove distinct instance account aliases", &error))?;
    let mut ids = Vec::new();
    let mut addresses = HashSet::new();
    let mut anchors = HashSet::new();
    let mut sparse = Vec::new();
    let mut linked = HashSet::<&str>::new();
    for row in &rows {
        let kind: Option<Value> = row.get("kind");
        let address: &str = row.get("external_id");
        let Some((channel, _)) = kind.as_ref().and_then(Value::as_str).and_then(bridge_binding) else {
            return Ok(None);
        };
        let address = if channel == "mail" {
            let Some(address) = contact_email::canonicalize(address) else { return Ok(None) };
            Cow::Owned(address)
        } else {
            Cow::Borrowed(address)
        };
        let address = (channel, address);
        if !row.get::<bool, _>("preservable") || !row.get::<bool, _>("witnessed") || row.get::<i64, _>("routes") != 1
            || !addresses.insert(address.clone())
        {
            return Ok(None);
        }
        let identity: &str = row.get("identity");
        ids.push(identity);
        if row.get::<bool, _>("anchored") { anchors.insert(address.clone()); }
        if row.get::<bool, _>("sparse") { sparse.push((identity, address)); }
        if row.get::<i64, _>("targets") > 1 {
            return Err("Messenger contact replay found conflicting journal targets for account aliases".into());
        }
        if let Some(target) = row.get::<Option<&str>, _>("target") {
            linked.insert(target);
        }
    }
    if ids.len() < 2 || !ids.contains(&witness) {
        return Ok(None);
    }
    // A row disqualified above (archived, AI, conflicting raw authority) must
    // not silently disappear from the account proof.
    let unresolved: bool = query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.messenger_users identity
         JOIN public.connections origin ON origin.service_id=identity.service_id AND origin.agent_id=$1
         JOIN public.messenger_messages history ON history.connection_id=origin.id
           AND history.direction='inbound' AND history.user_id=identity.external_id
         WHERE identity.galaris_user_id=$2 AND identity.id::text<>ALL($3))",
    ).bind(sender.owner).bind(user).bind(&ids).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "check completeness of distinct Messenger alias evidence", &error))?;
    if unresolved {
        return Ok(None);
    }
    if linked.len() > 1 {
        return Err("Messenger contact replay found distinct historical contacts for one account".into());
    }
    let roster = query(
        "SELECT item.id::text AS item, item.metadata->>'user_id' AS origin,
            item.metadata->>'messaging_id' AS origin_channel,
            roster.external_id, roster.galaris_user_id,
            item.owner_agent_id IS NOT DISTINCT FROM $1 AND item.owner_user_id IS NULL
            AND item.deleted_at IS NULL AND item.node_kind='memory' AND item.source_managed
            AND item.managed_source_kind='messenger_contact'
            AND item.metadata->'galaris_user_id'=pg_catalog.to_jsonb($2::integer)
            AND EXISTS (SELECT 1 FROM public.memory_sources source WHERE source.item_id=item.id
                AND source.source_kind='messenger_contact' AND source.source_ref=item.managed_source_ref
                AND source.content_hash=item.content_hash AND source.metadata->'managed_projection'='true'::jsonb
                AND source.metadata->>'messaging_id'=item.metadata->>'messaging_id'
                AND source.metadata->>'user_id'=item.metadata->>'user_id'
                AND source.metadata->'galaris_user_id'=pg_catalog.to_jsonb($2::integer)) AS compatible,
            item.owner_agent_id IS NOT DISTINCT FROM $1 AND item.owner_user_id IS NULL
            AND item.deleted_at IS NULL AND item.node_kind='memory' AND item.source_managed
            AND item.managed_source_kind='messenger_contact' AND item.metadata->'identities_managed'='true'::jsonb
            AND EXISTS (SELECT 1 FROM public.memory_sources source WHERE source.item_id=item.id
                AND source.source_kind='messenger_contact' AND source.source_ref=item.managed_source_ref
                AND source.content_hash=item.content_hash AND source.metadata->'managed_projection'='true'::jsonb
                AND source.metadata->'identities_managed'='true'::jsonb
                AND source.metadata->>'messaging_id'=item.metadata->>'messaging_id'
                AND source.metadata->>'user_id'=item.metadata->>'user_id') AS authoritative
         FROM public.memory_contact_identities roster JOIN public.memory_items item ON item.id=roster.contact_item_id
         WHERE roster.owner_agent_id=$1 AND roster.identity_kind='galaris_user' AND roster.namespace='galaris'
           AND (roster.external_id=$2::integer::text OR roster.galaris_user_id=$2)
         FOR SHARE OF roster, item",
    ).bind(sender.owner).bind(user).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "verify private roster for distinct Messenger aliases", &error))?;
    let Some(entry) = roster.first() else {
        if !linked.is_empty() {
            return Ok(None);
        }
        return match messenger_contact_projection::admits_first_creation(tx, database, &sender.observation()).await {
            Ok(true) => Ok(Some(InstanceBinding::FirstCreation)),
            Ok(false) | Err(ContactProblem::Invalid(_) | ContactProblem::Unsupported(_)) => Ok(None),
            Err(error) => Err(error.to_string()),
        };
    };
    if roster.len() != 1 || entry.get::<Option<i32>, _>("galaris_user_id") != Some(user)
        || entry.get::<&str, _>("external_id") != user.to_string()
    {
        return Err("Messenger contact replay found conflicting roster rows for account aliases".into());
    }
    let item: &str = entry.get("item");
    let authoritative = entry.get::<Option<bool>, _>("authoritative").unwrap_or(false);
    if !linked.contains(item) { return Ok(None); }
    if authoritative {
        // A pre-existing account association cannot replace an explicit
        // channel alias, especially after an operator has removed one. For
        // this cohort, every route has a fully witnessed old pointer and a
        // retained alias. The manual source can have a different primary
        // namespace without changing the owner or the observed routes.
        if !sparse.is_empty() || anchors.len() != rows.len() { return Ok(None); }
        let (namespaces, canonical): (Vec<_>, Vec<_>) = addresses.iter()
            .map(|(namespace, address)| (*namespace, address.as_ref())).unzip();
        let aliases: Vec<String> = query_scalar(
            "SELECT contact_item_id::text FROM public.memory_contact_identities
             WHERE owner_agent_id=$1 AND identity_kind='messenger'
               AND (namespace, external_id) IN (SELECT * FROM unnest($2::text[], $3::text[]))
             ORDER BY id FOR SHARE",
        ).bind(sender.owner).bind(&namespaces).bind(&canonical).fetch_all(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify explicit channel aliases on a manual contact", &error))?;
        if aliases.iter().any(|target| target.as_str() != item) {
            return Err("Messenger contact replay found conflicting roster rows for a manual contact".into());
        }
        if aliases.len() != addresses.len() { return Ok(None); }
    }
    let origin: Option<(&str, Cow<'_, str>)> = entry.get::<Option<&str>, _>("origin_channel")
        .zip(entry.get::<Option<&str>, _>("origin"))
        .map(|(channel, address)| (channel, Cow::Borrowed(address)));
    if !authoritative && (!entry.get::<Option<bool>, _>("compatible").unwrap_or(false)
        || !origin.as_ref().is_some_and(|origin| addresses.contains(origin))) {
        return Ok(None);
    }
    if !sparse.is_empty() {
        // A sparse row cannot create proof. The canonical source must have a
        // fully witnessed old link, and each affected raw alias must already
        // be assigned to that source. This never repairs a sparse pointer.
        if !origin.as_ref().is_some_and(|origin| anchors.contains(origin)) { return Ok(None); }
        let namespaces: Vec<_> = sparse.iter().map(|(_, (namespace, _))| *namespace).collect();
        let canonical: Vec<_> = sparse.iter().map(|(_, (_, address))| address.as_ref()).collect();
        let aliases: Vec<String> = query_scalar(
            "SELECT contact_item_id::text FROM public.memory_contact_identities
             WHERE owner_agent_id=$1 AND identity_kind='messenger'
               AND (namespace, external_id) IN (SELECT * FROM unnest($2::text[], $3::text[]))
             ORDER BY id FOR SHARE",
        ).bind(sender.owner).bind(&namespaces).bind(&canonical).fetch_all(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify existing aliases for sparse Messenger history", &error))?;
        if aliases.iter().any(|target| target.as_str() != item) {
            return Err("Messenger contact replay found conflicting roster rows for sparse account aliases".into());
        }
        if aliases.len() != sparse.len() { return Ok(None); }
    }
    let sparse_ids: Vec<_> = sparse.iter().map(|(identity, _)| *identity).collect();
    let unproved: bool = query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.messenger_messages history
          JOIN public.connections route ON route.id=history.connection_id
          WHERE history.direction='inbound' AND history.contact_memory_item_id=$2::text::uuid
            AND (route.agent_id<>$1 OR NOT EXISTS (
              SELECT 1 FROM public.messenger_users identity
              WHERE identity.id::text=ANY($3) AND identity.service_id=route.service_id
                AND identity.external_id=history.user_id AND history.service_id=route.service_id
                AND (identity.id IN (history.messenger_user_id,history.sender_messenger_user_id)
                    OR (history.deleted_at IS NULL AND history.messenger_user_id IS NULL
                        AND history.sender_messenger_user_id IS NULL AND identity.id::text=ANY($4::text[]))))))",
    ).bind(sender.owner).bind(item).bind(&ids).bind(&sparse_ids).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "exclude unproved contacts on distinct Messenger alias routes", &error))?;
    if unproved {
        return Err("Messenger contact replay found an unrelated journal pointer for account aliases".into());
    }
    if authoritative {
        return match messenger_contact_projection::admits_authoritative_replay_binding(tx, database, &sender.observation(), item).await {
            Ok(true) => Ok(Some(InstanceBinding::Authoritative(item.to_owned()))),
            Ok(false) | Err(ContactProblem::Invalid(_) | ContactProblem::Unsupported(_)) => Ok(None),
            Err(error) => Err(error.to_string()),
        };
    }
    match messenger_contact_projection::admits_replay_binding(tx, database, &sender.observation(), item).await {
        Ok(true) => Ok(Some(InstanceBinding::AccountAlias(item.to_owned()))),
        Ok(false) | Err(ContactProblem::Invalid(_) | ContactProblem::Unsupported(_)) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

async fn candidate<'r>(
    tx: &mut Tx<'_>, database: &Settings, key: Option<&ParameterEncryption>, row: &'r galaris_database::PgRow,
) -> Result<Candidate<'r>, String> {
    let identity: &str = row.get("user_id");
    if identity.trim_matches(space).is_empty() || identity.chars().count() > 512 {
        return Ok(Candidate::Invalid);
    }
    let config: Option<Value> = row.get("messenger_config");
    let Some(kind) = config.as_ref().and_then(|config| config.get("service")) else { return Ok(Candidate::Invalid) };
    let Some(kind) = kind.as_str() else { return Ok(Candidate::Invalid) };
    let Some((channel, identity_param)) = bridge_binding(kind) else { return Ok(Candidate::Invalid) };
    let service: i32 = row.get("service_id");
    let owner: i32 = row.get("agent_id");
    if row.get::<bool, _>("archived_agent") { return Ok(Candidate::Invalid); }
    if row.get::<bool, _>("bad_witness")
        || row.get::<Option<i32>, _>("recorded_service").is_some_and(|recorded| recorded != service)
    {
        return Ok(Candidate::UnprovenProvenance);
    }
    if row.get::<bool, _>("historical_ai") { return Ok(Candidate::Ai); }
    let recorded: Option<i32> = row.get("recorded_service");
    let witness: Option<&str> = row.get("witnessed_sender");
    let galaris_user: Option<i32> = row.get("galaris_user_id");
    let mapping = config.as_ref().and_then(|config| config.get("param_map"));
    let parameter = if let Some(mapping) = mapping {
        let Some(mapping) = mapping.as_object().filter(|mapping| mapping.values().all(Value::is_string)) else {
            return Ok(Candidate::Delegate);
        };
        mapping.get(identity_param).and_then(Value::as_str).filter(|value| !value.is_empty()).unwrap_or(identity_param)
    } else { identity_param };
    let inherited = global_match(tx, service, parameter, identity, key.map(ParameterEncryption::fernet)).await
        .map_err(|error| sql_diagnostic(database, "resolve effective Messenger contact identity", &error))?;
    let Resolution::Known(inherited) = inherited else { return Ok(Candidate::Delegate); };
    // Both unique and ambiguous configured remote agents are not proven
    // humans. A formerly mapped AI stays ineligible even after configuration
    // or agent deletion. Never copy those journal pointers into private data.
    let configured: bool = query_scalar("SELECT EXISTS (
          SELECT 1 FROM public.connections account LEFT JOIN public.connection_params identity
          ON account.id=identity.connection_id AND identity.param_name=$2
          WHERE account.service_id=$1 AND (CASE WHEN $4 THEN $5
               ELSE identity.param_value=$3 OR ($5 AND coalesce(identity.param_value,'')='') END))")
        .bind(service).bind(parameter).bind(identity).bind(inherited.forced).bind(inherited.matches)
        .fetch_one(&mut **tx).await.map_err(|error| sql_diagnostic(database, "exclude configured Messenger agent identities", &error))?;
    if configured { return Ok(Candidate::Ai); }
    let instance_scope = if matches!(channel, "nextcloud_talk" | "one_bot") {
        replay_instance_scope(tx, database, owner, service, channel, identity,
                              recorded == Some(service) && witness.is_some(), galaris_user).await?
    } else { InstanceScope::SingleService };
    let canonical = if channel == "mail" {
        let Some(address) = contact_email::canonicalize(identity) else { return Ok(Candidate::Invalid) };
        Cow::Owned(address)
    } else { Cow::Borrowed(identity) };

    if channel == "mail" {
        // A differently cased alias of a configured mailbox cannot become a
        // human merely because the raw journal spelling differs. Only compare
        // canonical Mail identities, never fold any other namespace.
        let Resolution::Known(inherited_canonical) = global_matches_with(
            tx, service, parameter, key.map(ParameterEncryption::fernet),
            |configured| contact_email::canonicalize(configured).as_deref() == Some(canonical.as_ref()),
        ).await.map_err(|error| sql_diagnostic(database, "resolve canonical Mail account settings", &error))?
        else { return Ok(Candidate::Delegate) };
        if configured_mailbox(tx, database, service, parameter, &canonical, inherited_canonical).await? {
            return Ok(Candidate::Ai);
        }
    }
    let name = contact_display::from_db(row.get("display_name"))?.map_or(Cow::Borrowed(identity), Cow::Owned);
    let mut sender = Sender { destination: row.get("connection_id"), owner,
        raw: identity, canonical, channel, name, galaris_user, binding: None };
    if instance_scope != InstanceScope::SingleService {
        if instance_scope == InstanceScope::Disjoint && galaris_user.is_none()
            && let Some(binding) = historical_disjoint_service_binding(tx, database, &sender, service).await?
        {
            sender.binding = Some(binding);
            return Ok(Candidate::Repair(sender));
        }
        let Some(witness) = witness.filter(|_| recorded == Some(service)) else {
            return Ok(Candidate::Delegate);
        };
        if let (InstanceScope::PeerAddress(peers), Some(user)) = (&instance_scope, galaris_user) {
            let Some(binding) = shared_instance_binding(tx, database, &sender, service, peers, witness, user).await?
            else { return Ok(Candidate::Delegate); };
            sender.binding = Some(binding);
            return Ok(Candidate::Repair(sender));
        }
        if instance_scope == InstanceScope::Disjoint && let Some(user) = galaris_user
            && let Some(binding) = distinct_account_alias_binding(tx, database, &sender, witness, user).await?
        {
            sender.binding = Some(binding);
            return Ok(Candidate::Repair(sender));
        }
        sender.binding = if let Some(bound) = pinned_instance_contact(tx, database, &sender, service, witness).await? {
            Some(InstanceBinding::Pinned(bound))
        } else if instance_scope == InstanceScope::Disjoint
            && has_exact_unlinked_instance_history(tx, database, &sender, service, witness).await?
        {
            match messenger_contact_projection::admits_first_creation(tx, database, &sender.observation()).await {
                Ok(true) => Some(InstanceBinding::FirstCreation),
                Ok(false) | Err(ContactProblem::Invalid(_) | ContactProblem::Unsupported(_)) => return Ok(Candidate::Delegate),
                Err(error) => return Err(error.to_string()),
            }
        } else { return Ok(Candidate::Delegate) };
    }
    Ok(Candidate::Repair(sender))
}

async fn configured_mailbox(
    tx: &mut Tx<'_>, database: &Settings, service: i32, parameter: &str, wanted: &str, global: GlobalMatch,
) -> Result<bool, String> {
    // The global parameter only applies where a local value is absent,
    // unless the Service forces it. Disabled accounts still identify AI.
    let mut after = None::<i32>;
    loop {
        let rows = query("SELECT account.id, CASE WHEN NOT $4 THEN identity.param_value END AS local_value
            FROM public.connections account LEFT JOIN public.connection_params identity
              ON account.id=identity.connection_id AND identity.param_name=$2
            WHERE account.service_id=$1 AND ($3::integer IS NULL OR account.id>$3)
            ORDER BY account.id LIMIT 128")
            .bind(service).bind(parameter).bind(after).bind(global.forced)
            .fetch_all(&mut **tx).await.map_err(|error| sql_diagnostic(database, "exclude canonical Mail account identities", &error))?;
        if rows.is_empty() { return Ok(false); }
        for row in rows {
            let local: Option<&str> = row.get("local_value");
            let matches = match local {
                Some(value) if !value.is_empty() => contact_email::canonicalize(value).as_deref() == Some(wanted),
                _ => global.matches,
            };
            if matches { return Ok(true); }
            after = Some(row.get("id"));
        }
    }
}

async fn has_contradictory_history(
    tx: &mut Tx<'_>, database: &Settings, sender: &Sender<'_>, service: i32,
) -> Result<bool, String> {
    // Rebuilding a scope may link older rows as well as the latest sender.
    // An absent legacy FK is not itself contradictory, but a recorded
    // Service or sender that points elsewhere must never acquire a link.
    query_scalar("SELECT EXISTS (
        SELECT 1 FROM public.messenger_messages history
        WHERE history.connection_id=$1 AND history.user_id=$2
          AND history.direction='inbound' AND history.deleted_at IS NULL
          AND (history.service_id<>$3 OR EXISTS (
            SELECT 1 FROM public.messenger_users witness
            WHERE witness.id IN (history.messenger_user_id,history.sender_messenger_user_id)
              AND (witness.service_id<>$3 OR witness.deleted_at IS NOT NULL OR witness.external_id<>history.user_id)))
    )").bind(sender.destination).bind(sender.raw).bind(service).fetch_one(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "verify older Messenger journal provenance", &error))
}

async fn admit(
    tx: &mut Tx<'_>, database: &Settings, key: Option<&ParameterEncryption>, progress: &mut dyn FnMut() -> Result<(), String>,
    policy: CommitPolicy,
) -> Result<bool, String> {
    open(tx, database).await?;
    let mut supported = true;
    loop {
        let rows = page(tx, database).await?;
        if rows.is_empty() { break; }
        for row in &rows {
            let candidate = candidate(tx, database, key, row).await?;
            if policy == CommitPolicy::AtomicCompiled {
                match &candidate {
                    Candidate::UnprovenProvenance => return Err(CONTRADICTORY_PROVENANCE.into()),
                    Candidate::Repair(sender) => {
                        if has_contradictory_history(tx, database, sender, row.get("service_id")).await? {
                            return Err(CONTRADICTORY_PROVENANCE.into());
                        }
                    }
                    _ => {},
                }
            }
            match candidate {
                // A missing proof is not a collision. Continue reading so an
                // unsupported row cannot hide contradictory evidence later.
                Candidate::Delegate => supported = false,
                // Candidate classification already used Memory preparation.
                Candidate::Repair(sender) if matches!(&sender.binding, Some(InstanceBinding::FirstCreation | InstanceBinding::AccountAlias(_) | InstanceBinding::Authoritative(_))) => {},
                Candidate::Repair(sender) => match messenger_contact_projection::admit(tx, database, &sender.observation()).await {
                    Ok(()) | Err(ContactProblem::Invalid(_)) => {},
                    Err(ContactProblem::Unsupported(_)) => supported = false,
                    Err(error) => return Err(error.to_string()),
                },
                Candidate::Ai | Candidate::Invalid | Candidate::UnprovenProvenance => {},
            }
        }
        progress()?;
    }
    close(tx, database).await?;
    Ok(supported)
}

async fn apply(
    tx: &mut Tx<'_>, database: &Settings, key: Option<&ParameterEncryption>, progress: &mut dyn FnMut() -> Result<(), String>,
) -> Result<Counts, String> {
    let mut counts = Counts::default();
    let mut failures = 0;
    query("CREATE TEMP TABLE completed_contact_replay (owner integer, channel text, address text,
           PRIMARY KEY (owner,channel,address)) ON COMMIT DROP")
        .execute(&mut **tx).await.map_err(|error| sql_diagnostic(database, "track deduplicated Messenger observations", &error))?;
    messenger_contact_projection::begin_contact_alias_replay(tx, database).await
        .map_err(|error| error.to_string())?;
    open(tx, database).await?;
    loop {
        let rows = page(tx, database).await?;
        if rows.is_empty() { break; }
        for row in &rows {
            counts.rows_scanned += 1;
            let sender = match candidate(tx, database, key, row).await? {
                Candidate::Delegate => return Err("Messenger contact replay changed scope after admission".into()),
                Candidate::Ai => { counts.ai_senders_skipped += 1; continue; },
                Candidate::Invalid | Candidate::UnprovenProvenance => { counts.invalid_senders_skipped += 1; continue; },
                Candidate::Repair(sender) => sender,
            };
            let completed: bool = query_scalar("SELECT EXISTS (SELECT 1 FROM pg_temp.completed_contact_replay
                WHERE owner=$1 AND channel=$2 AND address=$3)")
                .bind(sender.owner).bind(sender.channel).bind(sender.canonical.as_ref()).fetch_one(&mut **tx).await
                .map_err(|error| sql_diagnostic(database, "check completed Messenger observations", &error))?;
            if completed { continue; }
            let mut scope = tx.begin().await.map_err(|error| sql_diagnostic(database, "begin one Messenger contact projection", &error))?;
            match messenger_contact_projection::observe_during_replay(&mut scope, database, sender.observation()).await {
                Ok(receipt) => {
                    let mismatch = match &sender.binding {
                        Some(InstanceBinding::Pinned(pinned) | InstanceBinding::AccountAlias(pinned)) if pinned != &receipt.item_id =>
                            Some("Messenger contact projection did not retain the admitted instance binding"),
                        Some(InstanceBinding::Authoritative(pinned)) if pinned != &receipt.item_id || receipt.change != Change::Retained =>
                            Some("Messenger contact projection did not preserve the admitted manual contact"),
                        Some(InstanceBinding::FirstCreation) if receipt.change != Change::Created =>
                            Some("Messenger contact projection did not create the admitted first instance contact"),
                        _ => None,
                    };
                    if let Some(cause) = mismatch {
                        return match scope.rollback().await {
                            Ok(()) => Err(cause.into()),
                            Err(error) => Err(format!("{cause}\n{}", sql_diagnostic(database, "roll back conflicting contact binding", &error))),
                        };
                    }
                    scope.commit().await.map_err(|error| sql_diagnostic(database, "release Messenger contact projection", &error))?;
                    query("UPDATE public.messenger_messages SET contact_memory_item_id=$3::text::uuid, updated_at=pg_catalog.now()
                         WHERE connection_id=$1 AND user_id=$2 AND direction='inbound' AND deleted_at IS NULL
                           AND contact_memory_item_id IS DISTINCT FROM $3::text::uuid")
                        .bind(sender.destination).bind(sender.raw).bind(&receipt.item_id).execute(&mut **tx).await
                        .map_err(|error| sql_diagnostic(database, "link the canonical inbound Messenger journal", &error))?;
                    counts.journal_rows_linked += query_scalar::<_, i64>("SELECT count(*) FROM public.messenger_messages
                        WHERE connection_id=$1 AND user_id=$2 AND direction='inbound' AND deleted_at IS NULL
                          AND contact_memory_item_id=$3::text::uuid")
                        .bind(sender.destination).bind(sender.raw).bind(&receipt.item_id).fetch_one(&mut **tx).await
                        .map_err(|error| sql_diagnostic(database, "count linked canonical Messenger journal rows", &error))? as u64;
                    query("INSERT INTO pg_temp.completed_contact_replay (owner,channel,address) VALUES ($1,$2,$3)")
                        .bind(sender.owner).bind(sender.channel).bind(sender.canonical.as_ref()).execute(&mut **tx).await
                        .map_err(|error| sql_diagnostic(database, "record a completed Messenger observation", &error))?;
                    counts.contacts_synced += 1;
                }
                Err(error) => {
                    scope.rollback().await.map_err(|rollback| format!("{error}\n{}",
                        sql_diagnostic(database, "roll back the Messenger contact projection", &rollback)))?;
                    if matches!(&sender.binding, Some(InstanceBinding::FirstCreation)) {
                        // Losing a first-creation race also invalidates the
                        // proof. Do not commit any other new scope in this run.
                        return Err(format!("create the admitted first instance contact: {error}"));
                    }
                    if matches!(&sender.binding, Some(InstanceBinding::AccountAlias(_) | InstanceBinding::Authoritative(_))) {
                        return Err(format!("publish the admitted instance contact alias: {error}"));
                    }
                    if matches!(error, ContactProblem::Unsupported(_)) {
                        return Err("Messenger contact shape changed after admission".into());
                    }
                    failures += 1;
                    if counts.failures.len() < MAX_FAILURES {
                        // Diagnostics are stage/class only, never sender names or addresses.
                        counts.failures.push(format!("connection_id={} messaging_id={} error={error}", sender.destination, sender.channel));
                    }
                }
            }
        }
        progress()?;
    }
    close(tx, database).await?;
    messenger_contact_projection::finish_contact_alias_replay(tx, database).await
        .map_err(|error| error.to_string())?;
    let linked = crate::contact_projection_links::apply(tx, database).await?;
    counts.conversation_rounds_linked = linked.rounds;
    counts.output_messages_linked = linked.replies;
    counts.tasks_linked = linked.tasks;
    if failures > MAX_FAILURES {
        counts.failures.truncate(MAX_FAILURES - 1);
        counts.failures.push(format!("additional_failures={}", failures - counts.failures.len()));
    }
    Ok(counts)
}
