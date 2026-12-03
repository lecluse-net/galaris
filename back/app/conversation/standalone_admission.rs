//! Prepare one canonical internal Messenger input for the Conversation queue.
//!
//! The caller holds the exact Messenger room lock and keeps the input journal
//! insertion, round link, and final admission receipt in one transaction.

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};

type Tx<'a> = Transaction<'a, Postgres>;

pub enum Gate {
    Plain(Plan),
    ModeChanged(bool),
    Unsupported,
}

pub struct Plan {
    room: String,
    requester: i32,
    existing: Option<String>,
}

pub enum DeepExit {
    Allowed(ExitPlan),
    ModeChanged(bool),
    Unavailable,
}

pub struct ExitPlan {
    room: String,
}

/// The legacy command may be surrounded by whitespace and is case-insensitive.
/// A prefixed request with content is not a toggle and still needs a Deep worker.
pub fn bare_deep_command(text: &str) -> bool {
    text.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
        .eq_ignore_ascii_case("@deep")
}

/// The same room lock used to admit an ordinary message protects the mode
/// decision. A standalone server may leave an existing mode but cannot enable
/// one when it has no Deep executor.
pub async fn prepare_deep_exit(
    db: &mut Tx<'_>,
    room: &str,
    expected_deep: Option<bool>,
) -> Result<DeepExit, Error> {
    let enabled: bool = query_scalar(
        "SELECT enabled FROM public.deep_room_modes WHERE room_id=$1::text::uuid FOR NO KEY UPDATE",
    )
    .bind(room)
    .fetch_optional(&mut **db)
    .await?
    .unwrap_or(false);
    if expected_deep.is_some_and(|expected| expected != enabled) {
        return Ok(DeepExit::ModeChanged(enabled));
    }
    if !enabled {
        return Ok(DeepExit::Unavailable);
    }
    Ok(DeepExit::Allowed(ExitPlan { room: room.into() }))
}

/// Keep the same canonical durable toggle receipt as the original Deep
/// path. A toggle must not mutate or bind a Deep session.
pub async fn admit_deep_exit(
    db: &mut Tx<'_>,
    plan: ExitPlan,
    message: &str,
) -> Result<(), Error> {
    let switched = query(
        "UPDATE public.deep_room_modes SET enabled=false WHERE room_id=$1::text::uuid AND enabled",
    )
    .bind(&plan.room)
    .execute(&mut **db)
    .await?
    .rows_affected();
    if switched != 1 {
        return Err(Error::Protocol("Canonical Chat Deep mode changed under its room lock".into()));
    }
    let recorded = query(
        "INSERT INTO public.deep_submissions (id,message_id,state,last_sequence)
         SELECT gen_random_uuid(),m.id,'toggle',0 FROM public.messenger_messages m
          WHERE m.id=$1::text::uuid AND m.messenger_room_id=$2::text::uuid
            AND m.direction='inbound' AND m.platform='internal' AND m.status='received'",
    )
    .bind(message)
    .bind(&plan.room)
    .execute(&mut **db)
    .await?
    .rows_affected();
    if recorded != 1 {
        return Err(Error::Protocol("Canonical Chat input lost its Deep toggle identity".into()));
    }
    Ok(())
}

pub async fn prepare_plain(
    db: &mut Tx<'_>,
    room: &str,
    requester: i32,
    expected_deep: Option<bool>,
) -> Result<Gate, Error> {
    let deep: bool = query_scalar(
        "SELECT COALESCE((SELECT enabled FROM public.deep_room_modes WHERE room_id=$1::text::uuid),false)"
    ).bind(room).fetch_one(&mut **db).await?;
    if expected_deep.is_some_and(|expected| expected != deep) {
        return Ok(Gate::ModeChanged(deep));
    }
    if deep {
        return Ok(Gate::Unsupported);
    }

    // Supersession and transfer of paused attempts require the full authority
    // and checkpoint path. Do not silently mint a parallel round here.
    let waiting: bool = query_scalar(
        "SELECT EXISTS(SELECT FROM public.conversation_rounds
          WHERE room_id=$1::text::uuid AND voice_session_id IS NULL
            AND status IN ('PAUSED','WAITING_APPROVAL'))",
    ).bind(room).fetch_one(&mut **db).await?;
    if waiting {
        return Ok(Gate::Unsupported);
    }
    let pending = query(
        "SELECT id::text, requester_user_id, driver_code, response_only, effect_started,
                encrypted_checkpoint IS NOT NULL AS checkpoint, contact_authorization_pending,
                delivery_state, control_action
           FROM public.conversation_rounds WHERE room_id=$1::text::uuid
            AND voice_session_id IS NULL AND status='FROZEN'
            FOR NO KEY UPDATE",
    ).bind(room).fetch_optional(&mut **db).await?;
    let existing = match pending {
        Some(row) if row.try_get::<Option<i32>, _>("requester_user_id")? == Some(requester)
            && row.try_get::<&str, _>("driver_code")? == "internal"
            && row.try_get::<&str, _>("delivery_state")? == "PENDING"
            && row.try_get::<Option<&str>, _>("control_action")?.is_none()
            && !row.try_get::<bool, _>("response_only")?
            && !row.try_get::<bool, _>("effect_started")?
            && !row.try_get::<bool, _>("checkpoint")?
            && !row.try_get::<bool, _>("contact_authorization_pending")? =>
        {
            Some(row.try_get("id")?)
        }
        Some(_) => return Ok(Gate::Unsupported),
        None => None,
    };
    Ok(Gate::Plain(Plan { room: room.to_owned(), requester, existing }))
}

pub async fn admit_plain(
    db: &mut Tx<'_>,
    plan: Plan,
    input: &str,
    topic: Option<&str>,
    contact: Option<&str>,
    language: &str,
) -> Result<String, Error> {
    let round: String = if let Some(round) = plan.existing {
        query(
            "UPDATE public.conversation_rounds SET language=$2, topic_id=$3::text::uuid,
                    contact_memory_item_id=COALESCE($4::text::uuid,contact_memory_item_id)
              WHERE id=$1::text::uuid",
        ).bind(&round).bind(language).bind(topic).bind(contact).execute(&mut **db).await?;
        round
    } else {
        query_scalar(
            "INSERT INTO public.conversation_rounds
             (id,room_id,requester_user_id,topic_id,contact_memory_item_id,language,driver_code,status)
             VALUES(gen_random_uuid(),$1::text::uuid,$2,$3::text::uuid,$4::text::uuid,$5,'internal','FROZEN')
             RETURNING id::text",
        ).bind(&plan.room).bind(plan.requester).bind(topic).bind(contact).bind(language)
         .fetch_one(&mut **db).await?
    };
    query(
        "INSERT INTO public.conversation_round_messages(round_id,message_id,role,sequence)
         SELECT $1::text::uuid,$2::text::uuid,'input',COALESCE(max(sequence),0)+1
           FROM public.conversation_round_messages WHERE round_id=$1::text::uuid AND role='input'",
    ).bind(&round).bind(input).execute(&mut **db).await?;
    Ok(round)
}
