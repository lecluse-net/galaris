//! Create one distinct private Chat room in the caller's transaction.

use std::{collections::HashSet, sync::LazyLock};

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use regex::Regex;

use super::standalone_room_read::CHAT_CONNECTION_CHANNEL;

type Tx<'a> = Transaction<'a, Postgres>;

/// The caller owns Chat admission, Topic/Document access and the commit.
/// Each successful call creates a room. Identities, unlike rooms, are reused.
pub async fn create(
    tx: &mut Tx<'_>,
    requester: i32,
    agent: i32,
    label: Option<&str>,
    topic: Option<&str>,
    show_last_message: bool,
) -> Result<Option<String>, Error> {
    // Service/connection parameter writers fence Service first. Take only the
    // connection's NO KEY UPDATE lock so journal FK checks can still proceed.
    let Some(service) =
        query_scalar::<_, i32>("SELECT id FROM public.services WHERE code='chat' FOR SHARE")
            .fetch_optional(&mut **tx)
            .await?
    else {
        return Ok(None);
    };
    let active_connection = format!(
        "SELECT c.id, a.first_name, a.last_name, a.code, u.display_name, u.email
         FROM public.connections c
         JOIN public.services s ON s.id=c.service_id
         JOIN public.agents a ON a.id=c.agent_id AND a.deleted_at IS NULL
         JOIN public.users u ON u.id=$3 AND u.is_active
         WHERE c.agent_id=$1 AND c.service_id=$2 AND c.active
           AND lower({CHAT_CONNECTION_CHANNEL}) IN ('true','1')
         ORDER BY c.id LIMIT 2 FOR NO KEY UPDATE OF c FOR SHARE OF a,u",
    );
    // The Service guard above also fences both legacy and native parameter
    // writers. The connection row lock itself handles changes to c.active.
    let rows = query(&active_connection)
        .bind(agent)
        .bind(service)
        .bind(requester)
        .fetch_all(&mut **tx)
        .await?;
    let row = match rows.as_slice() {
        [row] => row,
        [] => return Ok(None),
        _ => return Err(Error::Protocol("Ambiguous internal Chat connection".into())),
    };
    let connection: i32 = row.try_get("id")?;
    let agent_name = format!(
        "{} {}",
        row.try_get::<&str, _>("first_name")?,
        row.try_get::<&str, _>("last_name")?
    );
    let agent_name = nonempty(trim(&agent_name)).unwrap_or(row.try_get("code")?);
    let requester_name = row
        .try_get::<Option<&str>, _>("display_name")?
        .and_then(nonempty)
        .unwrap_or(row.try_get("email")?);
    let agent_external = format!("agent:{agent}");
    let human_external = format!("user:{requester}");

    // Keep the journal's external-ID order when taking either unique-key lock.
    let member = identity(tx, service, &agent_external, agent_name, Some(agent), None).await?;
    let owner = identity(
        tx,
        service,
        &human_external,
        requester_name,
        None,
        Some(requester),
    )
    .await?;
    let existing: HashSet<String> = query_scalar(
        "SELECT COALESCE(m.custom_label, r.label)
         FROM public.messenger_rooms r
         JOIN public.messenger_room_users m ON m.room_id=r.id AND m.role='owner'
         JOIN public.messenger_users u ON u.id=m.user_id AND NOT u.is_ai AND u.deleted_at IS NULL
         WHERE r.connection_id=$1 AND r.kind='direct' AND r.conversation_type='text'
           AND r.deleted_at IS NULL AND u.external_id=$2",
    )
    .bind(connection)
    .bind(&human_external)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .collect();
    let requested = label.map(trim).map(|name| first_chars(name, 500));
    let label = available_label(
        requested.and_then(nonempty).unwrap_or(agent_name),
        &existing,
    );
    let locator_prefix = format!("chat:direct:{agent}:{requester}:");
    let id: String = query_scalar(
        "WITH new_id AS (SELECT gen_random_uuid() AS id)
         INSERT INTO public.messenger_rooms
            (id,connection_id,external_id,label,kind,conversation_type,topic_id,created_by,updated_by)
         SELECT id,$1,$2||id::text,$3,'direct','text',$4::text::uuid,$5,$5 FROM new_id RETURNING id::text",
    )
    .bind(connection)
    .bind(locator_prefix)
    .bind(label)
    .bind(topic)
    .bind(requester)
    .fetch_one(&mut **tx)
    .await?;
    query(
        "INSERT INTO public.messenger_room_users (room_id,user_id,role,show_last_message)
         VALUES ($1::text::uuid,$2::text::uuid,'member',true),($1::text::uuid,$3::text::uuid,'owner',$4)",
    )
    .bind(&id)
    .bind(member)
    .bind(owner)
    .bind(show_last_message)
    .execute(&mut **tx)
    .await?;
    Ok(Some(id))
}

async fn identity(
    tx: &mut Tx<'_>,
    service: i32,
    external: &str,
    display: &str,
    agent: Option<i32>,
    requester: Option<i32>,
) -> Result<String, Error> {
    let name = nonempty(trim(first_chars(display, 500)));
    if let Some(id) = query_scalar(
        "INSERT INTO public.messenger_users
           (id,service_id,external_id,display_name,agent_id,galaris_user_id,is_ai)
         VALUES (gen_random_uuid(),$1,$2,$3,$4,$5,$4::integer IS NOT NULL)
         ON CONFLICT DO NOTHING RETURNING id::text",
    )
    .bind(service)
    .bind(external)
    .bind(name.unwrap_or(external))
    .bind(agent)
    .bind(requester)
    .fetch_optional(&mut **tx)
    .await?
    {
        return Ok(id);
    }
    // A linked human can conflict on either unique key. Only restore the
    // exact historical external identity, never adopt a different locator.
    query_scalar(
        "UPDATE public.messenger_users
         SET display_name=COALESCE($3,NULLIF(display_name,''),external_id),
             agent_id=COALESCE($4,agent_id),galaris_user_id=COALESCE($5,galaris_user_id),
             is_ai=is_ai OR $4::integer IS NOT NULL, updated_at=now(),deleted_at=NULL,deleted_by=NULL
         WHERE service_id=$1 AND external_id=$2 RETURNING id::text",
    )
    .bind(service)
    .bind(external)
    .bind(name)
    .bind(agent)
    .bind(requester)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| Error::Protocol("Conflicting Messenger identity".into()))
}

fn python_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{001c}'..='\u{001f}')
}

fn trim(s: &str) -> &str {
    s.trim_matches(python_space)
}
fn nonempty(s: &str) -> Option<&str> {
    (!s.is_empty()).then_some(s)
}

fn first_chars(s: &str, chars: usize) -> &str {
    s.char_indices()
        .nth(chars)
        .map_or(s, |(byte, _)| &s[..byte])
}

pub(super) fn available_label(requested: &str, existing: &HashSet<String>) -> String {
    let mut base = first_chars(trim(requested), 500);
    if !existing.contains(base) {
        return base.to_owned();
    }
    static NUMBERED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(.+) \(([0-9]+)\)$").unwrap());
    let mut number = Vec::from(b"1".as_slice());
    if let Some(parts) = NUMBERED.captures(base) {
        let digits = parts.get(2).unwrap().as_str().trim_start_matches('0');
        if digits.len() > 1
            || digits
                .as_bytes()
                .first()
                .is_some_and(|digit| *digit >= b'2')
        {
            number = digits.as_bytes().to_vec();
            base = parts.get(1).unwrap().as_str();
        }
    }
    loop {
        // The valid 500-character suffix need not fit a machine integer.
        let mut carry = true;
        for digit in number.iter_mut().rev() {
            if *digit != b'9' {
                *digit += 1;
                carry = false;
                break;
            }
            *digit = b'0';
        }
        if carry {
            number.insert(0, b'1');
        }
        let stem = first_chars(base, 500 - number.len() - 3).trim_end_matches(python_space);
        let candidate = format!("{stem} ({})", std::str::from_utf8(&number).unwrap());
        if !existing.contains(&candidate) {
            return candidate;
        }
    }
}

#[cfg(test)]
#[path = "standalone_room_create_tests.rs"]
mod tests;
