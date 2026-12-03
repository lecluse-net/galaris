//! Committed Mail receipt transitions. No message bodies or credentials enter this worker.

use std::io::{BufRead, Write};

use base64::Engine;
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use galaris_connection::function_policy::{self, Account, State};
use galaris_database::{
    Connection, Error, PgRow, Postgres, Row, Settings, Transaction, query, query_scalar,
};
use galaris_messenger::inbound_task;
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::{Value, json};

type Tx<'a> = Transaction<'a, Postgres>;

const LOCK_RECEIPT: &str = "
    SELECT r.connection_id, r.agent_id, r.message_ref, r.status, r.authorization_id::text AS authorization,
           r.authorization_generation, r.configuration_fingerprint, r.dispatch_requested,
           r.authorized_at IS NOT NULL AS authorized, r.admitted_at IS NOT NULL AS admitted,
           coalesce(c.active AND c.agent_id = r.agent_id, false) AS active
    FROM public.mail_inbound_receipts r LEFT JOIN public.connections c ON r.connection_id = c.id
    WHERE r.id = $1::text::uuid FOR NO KEY UPDATE OF r";

#[derive(Deserialize)]
struct Start {
    database: Settings,
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
enum Request {
    Record {
        id: String,
        connection: i32,
        agent: i32,
        label: String,
        reference: String,
        sender: String,
        subject: String,
        summary: Value,
        dispatch: bool,
    },
    Match {
        connection: i32,
        agent: i32,
        reference: String,
        provider_id: String,
        sender: String,
    },
    Revalidate {
        id: String,
        connection: i32,
        service: i32,
        agent: i32,
        reference: String,
        generation: i32,
        fingerprint: String,
    },
    Prepare {
        id: String,
    },
    Acknowledge {
        id: String,
        connection: i32,
        agent: i32,
        reference: String,
        generation: i32,
        fingerprint: String,
    },
}

#[derive(Deserialize)]
struct MailboxRef {
    mailbox: String,
    uid_validity: u64,
    uid: u64,
}

fn inbox_reference(reference: &str) -> Option<String> {
    let encoded = reference.strip_prefix("m1_")?;
    if reference.len() > 2048 {
        return None;
    }
    let raw = URL_SAFE_NO_PAD
        .decode(encoded)
        .or_else(|_| URL_SAFE.decode(encoded))
        .ok()?;
    let reference: MailboxRef = serde_json::from_slice(&raw).ok()?;
    if !reference.mailbox.eq_ignore_ascii_case("INBOX")
        || reference.uid == 0
        || reference.uid_validity == 0
    {
        return None;
    }
    Some(format!("{}:{}", reference.uid_validity, reference.uid))
}

fn outcome(state: &str) -> Value {
    json!({"state":state})
}

async fn lock(tx: &mut Tx<'_>, id: &str) -> Result<Option<PgRow>, Error> {
    query(LOCK_RECEIPT).bind(id).fetch_optional(&mut **tx).await
}

fn owner(row: &PgRow, connection: i32, agent: i32, reference: &str) -> Result<bool, Error> {
    Ok(
        row.try_get::<Option<i32>, _>("connection_id")? == Some(connection)
            && row.try_get::<Option<i32>, _>("agent_id")? == Some(agent)
            && row.try_get::<&str, _>("message_ref")? == reference
            && row.try_get::<bool, _>("active")?,
    )
}

async fn prepare(tx: &mut Tx<'_>, id: &str) -> Result<Value, Error> {
    let Some(row) = lock(tx, id).await? else {
        return Ok(outcome("missing"));
    };
    if row.try_get::<&str, _>("status")? == "rejected" {
        return Ok(outcome("rejected"));
    }
    if !row.try_get::<bool, _>("admitted")? {
        return Ok(outcome("process"));
    }
    let connection: Option<i32> = row.try_get("connection_id")?;
    let reference: &str = row.try_get("message_ref")?;
    if let Some(connection) = connection
        && inbound_task::exists(tx, "mail", connection, reference, None, None).await?
    {
        return Ok(outcome("admitted"));
    }
    // Historical acknowledgement without durable work: make it retryable
    // before leaving the receipt lock, never creating the Task here.
    query(
        "UPDATE public.mail_inbound_receipts SET admitted_at = NULL, status = 'authorized',
           updated_at = clock_timestamp() WHERE id = $1::text::uuid",
    )
    .bind(id)
    .execute(&mut **tx)
    .await?;
    Ok(outcome("process"))
}

async fn transition(tx: &mut Tx<'_>, request: Request) -> Result<Value, Error> {
    match request {
        Request::Record {
            id,
            connection,
            agent,
            label,
            reference,
            sender,
            subject,
            summary,
            dispatch,
        } => {
            if inbox_reference(&reference).is_none() {
                return Ok(outcome("invalid_reference"));
            }
            let inserted: Option<String> = query_scalar(
                "INSERT INTO public.mail_inbound_receipts
                   (id, connection_id, agent_id, agent_label, message_ref, sender_address, subject,
                    summary, dispatch_requested, known_contact, status, waiting_contexts)
                 SELECT $1::text::uuid, c.id, c.agent_id, $4, $5, $6, $7, $8, $9, false, 'received', '[]'::jsonb
                 FROM public.connections c WHERE c.id = $2 AND c.agent_id = $3 AND c.active
                 ON CONFLICT ON CONSTRAINT uq_mail_inbound_connection_ref DO NOTHING RETURNING id::text",
            )
            .bind(id).bind(connection).bind(agent).bind(label).bind(&reference).bind(sender)
            .bind(subject).bind(summary).bind(dispatch).fetch_optional(&mut **tx).await?;
            if let Some(id) = inserted {
                return Ok(json!({"state":"recorded","id":id}));
            }
            let id: Option<String> = if dispatch {
                query_scalar("UPDATE public.mail_inbound_receipts r SET dispatch_requested = true, updated_at = clock_timestamp()
                   FROM public.connections c WHERE r.connection_id = $1 AND r.message_ref = $2 AND r.agent_id = $3
                     AND c.id = r.connection_id AND c.active AND c.agent_id = r.agent_id RETURNING r.id::text")
                    .bind(connection).bind(reference).bind(agent).fetch_optional(&mut **tx).await?
            } else {
                query_scalar("SELECT r.id::text FROM public.mail_inbound_receipts r JOIN public.connections c ON c.id = r.connection_id
                   WHERE r.connection_id = $1 AND r.message_ref = $2 AND r.agent_id = $3 AND c.active AND c.agent_id = r.agent_id")
                    .bind(connection).bind(reference).bind(agent).fetch_optional(&mut **tx).await?
            };
            Ok(id.map_or_else(
                || outcome("missing"),
                |id| json!({"state":"recorded","id":id}),
            ))
        }
        Request::Match {
            connection,
            agent,
            reference,
            provider_id,
            sender,
        } => {
            if inbox_reference(&reference).as_deref() != Some(&provider_id) || sender.is_empty() {
                return Ok(outcome("denied"));
            }
            let row = query("SELECT r.id::text, r.sender_address FROM public.mail_inbound_receipts r
                 JOIN public.connections c ON c.id = r.connection_id AND c.active AND c.agent_id = r.agent_id
                 WHERE r.connection_id = $1 AND r.agent_id = $2 AND r.message_ref = $3
                   AND r.authorized_at IS NOT NULL AND r.status <> 'rejected'")
                .bind(connection).bind(agent).bind(reference).fetch_optional(&mut **tx).await?;
            let Some(row) = row else {
                return Ok(outcome("denied"));
            };
            let original: &str = row.try_get("sender_address")?;
            if !original.is_ascii() || !sender.is_ascii() {
                // SMTPUTF8 uses Unicode casefold, not Unicode lowercase.
                return Ok(outcome("delegate"));
            }
            Ok(if original.eq_ignore_ascii_case(&sender) {
                json!({"state":"matched","id":row.try_get::<&str, _>("id")?})
            } else {
                outcome("denied")
            })
        }
        Request::Revalidate {
            id,
            connection,
            service,
            agent,
            reference,
            generation,
            fingerprint,
        } => {
            // A caller may still own this row lock after rejecting stale IMAP
            // headers. Never wait for its own transaction on another connection.
            let statement = format!("{LOCK_RECEIPT} SKIP LOCKED");
            let row = query(&statement)
                .bind(&id)
                .fetch_optional(&mut **tx)
                .await?;
            let Some(row) = row else {
                return Ok(outcome("host_lock"));
            };
            if !owner(&row, connection, agent, &reference)? {
                return Ok(outcome("missing"));
            }
            let Some(policy) = function_policy::committed(
                tx,
                Account {
                    connection,
                    service,
                    agent,
                },
                "mail_process",
                "tool",
                State::Ask,
            )
            .await?
            else {
                return Ok(outcome("missing"));
            };
            if policy.state == State::Disabled {
                return Ok(outcome("blocked"));
            }
            if row.try_get::<&str, _>("status")? == "rejected" {
                return Ok(outcome("rejected"));
            }
            if inbox_reference(&reference).is_none() {
                return Ok(outcome("invalid_reference"));
            }
            if !row.try_get::<bool, _>("authorized")?
                || row.try_get::<i32, _>("authorization_generation")? != generation
                || row.try_get::<Option<&str>, _>("configuration_fingerprint")?
                    != Some(&fingerprint)
            {
                return Ok(outcome("renew"));
            }
            Ok(
                json!({"state":"current","authorization":row.try_get::<Option<&str>, _>("authorization")?}),
            )
        }
        Request::Prepare { id } => prepare(tx, &id).await,
        Request::Acknowledge {
            id,
            connection,
            agent,
            reference,
            generation,
            fingerprint,
        } => {
            let Some(row) = lock(tx, &id).await? else {
                return Ok(outcome("missing"));
            };
            if !owner(&row, connection, agent, &reference)?
                || !row.try_get::<bool, _>("authorized")?
                || !row.try_get::<bool, _>("dispatch_requested")?
                || row.try_get::<&str, _>("status")? == "rejected"
                || row.try_get::<i32, _>("authorization_generation")? != generation
                || row.try_get::<Option<&str>, _>("configuration_fingerprint")?
                    != Some(&fingerprint)
            {
                return Ok(outcome("changed"));
            }
            let Some(provider_id) = inbox_reference(&reference) else {
                return Ok(outcome("invalid_reference"));
            };
            if !inbound_task::exists(
                tx,
                "mail",
                connection,
                &reference,
                Some(&provider_id),
                Some(agent),
            )
            .await?
            {
                return Ok(outcome("task_missing"));
            }
            query("UPDATE public.mail_inbound_receipts SET status = 'admitted', error = NULL,
                   admitted_at = coalesce(admitted_at, clock_timestamp()), updated_at = clock_timestamp()
                   WHERE id = $1::text::uuid AND (admitted_at IS NULL OR status <> 'admitted')")
                .bind(id).execute(&mut **tx).await?;
            Ok(outcome("admitted"))
        }
    }
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let start: Start = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid Mail receipt configuration")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start Mail receipt worker")?;
    let mut db = match runtime.block_on(
        start
            .database
            .connect_for_write("galaris-mail-inbound-receipts"),
    ) {
        Ok(db) => db,
        Err(message) => {
            send(output, json!({"kind":"error","message":message}))?;
            return Ok(());
        }
    };
    send(output, json!({"kind":"ready"}))?;
    while !input
        .fill_buf()
        .map_err(|_| "could not read Mail receipt input")?
        .is_empty()
    {
        let request: Request =
            serde_json::from_value(receive(input)?).map_err(|_| "invalid Mail receipt request")?;
        let result = runtime.block_on(async {
            let mut tx = db.begin().await?;
            match transition(&mut tx, request).await {
                Ok(result) => {
                    tx.commit().await?;
                    Ok(result)
                }
                Err(error) => {
                    let _ = tx.rollback().await;
                    Err(error)
                }
            }
        });
        match result {
            Ok(result) => send(output, json!({"kind":"settled","outcome":result}))?,
            Err(error) => {
                send(
                    output,
                    json!({"kind":"error","message":start.database.diagnostic(&error)}),
                )?;
                return Ok(());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_id_is_bound_to_the_inbox_uid_pair() {
        let encoded = |mailbox: &str, uid| {
            format!(
                "m1_{}",
                URL_SAFE_NO_PAD.encode(
                    serde_json::to_vec(&json!({"mailbox":mailbox,"uid_validity":20,"uid":uid}))
                        .unwrap(),
                )
            )
        };
        assert_eq!(
            inbox_reference(&encoded("Inbox", 51)).as_deref(),
            Some("20:51")
        );
        assert_eq!(inbox_reference(&encoded("Projects", 51)), None);
        assert_eq!(inbox_reference(&encoded("INBOX", 0)), None);
    }
}
