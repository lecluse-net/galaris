//! Native ownership of the existing durable VoiceSession. The PG connection
//! and advisory fence stay with the media owner until physical teardown.

use blake2::{
    Blake2bVar,
    digest::{Update, VariableOutput},
};
use galaris_database::{Connection, Error, PgConnection, Settings, query, query_scalar};

use crate::browser_supervisor::Binding;

const LEASE_APP: &str = "galaris-voice-session";

pub trait SessionAuthority {
    /// Validate the live authenticated actor, permission, and exact Chat
    /// target in the transaction using the existing Chat admission policy.
    fn allows(
        &self,
        db: &mut PgConnection,
        binding: &Binding,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
}

pub struct VoiceSession {
    id: String,
    binding: Binding,
    db: PgConnection,
}

pub enum Terminal {
    Completed,
    Cancelled,
    Error,
}

fn lock_key(id: &str) -> Option<i64> {
    let mut uuid = [0; 16];
    if id.len() != 36
        || !id
            .bytes()
            .enumerate()
            .all(|(index, byte)| (byte == b'-') == matches!(index, 8 | 13 | 18 | 23))
    {
        return None;
    }
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    let mut hex = id.bytes().filter(|byte| *byte != b'-');
    for out in &mut uuid {
        *out = digit(hex.next()?)? * 16 + digit(hex.next()?)?;
    }
    let mut hash = Blake2bVar::new(8).expect("fixed BLAKE2b output length");
    hash.update(b"voice-owner:");
    hash.update(&uuid);
    let mut result = [0; 8];
    hash.finalize_variable(&mut result)
        .expect("exact BLAKE2b output buffer");
    Some(i64::from_be_bytes(result))
}

impl VoiceSession {
    /// Do not lend out this connection from a generic pool. If negotiation or
    /// admission fails, dropping it releases the session advisory lock.
    pub async fn open(
        config: &Settings,
        binding: Binding,
        authority: &impl SessionAuthority,
    ) -> Result<Option<Self>, String> {
        let mut db = config.connect_for_write(LEASE_APP).await?;
        let mut tx = db
            .begin()
            .await
            .map_err(|error| config.diagnostic(&error))?;
        if !authority
            .allows(&mut tx, &binding)
            .await
            .map_err(|error| config.diagnostic(&error))?
        {
            return Ok(None);
        }
        let id: String = query_scalar("SELECT gen_random_uuid()::text")
            .fetch_one(&mut *tx)
            .await
            .map_err(|error| config.diagnostic(&error))?;
        let key = lock_key(&id).ok_or("invalid VoiceSession UUID from PostgreSQL")?;
        if !query_scalar::<_, bool>("SELECT pg_try_advisory_lock_shared($1)")
            .bind(key)
            .fetch_one(&mut *tx)
            .await
            .map_err(|error| config.diagnostic(&error))?
        {
            return Ok(None);
        }
        // A direct browser call must have the single human requester which
        // the general Voice contract would assign. No separate call alias.
        let inserted = query(
            "INSERT INTO public.voice_sessions (id,messenger_room_id,requester_user_id,started_at)
             SELECT $1::text::uuid,r.id,$2,clock_timestamp()
             FROM public.messenger_rooms r
             JOIN public.connections c ON r.connection_id=c.id AND c.id=$4
             WHERE r.id=$3::text::uuid AND c.agent_id=$5 AND r.external_id=$6
               AND r.deleted_at IS NULL AND c.active
               AND (SELECT array_agg(DISTINCT u.galaris_user_id)
                    FROM public.messenger_room_users m JOIN public.messenger_users u ON u.id=m.user_id
                    WHERE m.room_id=r.id AND NOT u.is_ai AND u.deleted_at IS NULL)=ARRAY[$2::int]",
        ).bind(&id).bind(binding.owner()).bind(binding.canonical_room()).bind(binding.connection())
            .bind(binding.agent()).bind(binding.external_room()).execute(&mut *tx).await
            .map_err(|error| config.diagnostic(&error))?.rows_affected();
        if inserted != 1 {
            return Ok(None);
        }
        tx.commit()
            .await
            .map_err(|error| config.diagnostic(&error))?;
        Ok(Some(Self { id, binding, db }))
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// The caller applies a short deadline and stops the entire medium on
    /// denial, loss of the owner connection, or failure of the authority.
    pub async fn still_live(&mut self, authority: &impl SessionAuthority) -> Result<bool, Error> {
        if !authority.allows(&mut self.db, &self.binding).await? {
            return Ok(false);
        }
        query_scalar(
            "SELECT EXISTS(SELECT FROM public.voice_sessions WHERE id=$1::text::uuid AND status='ACTIVE'
                           AND messenger_room_id=$2::text::uuid AND requester_user_id=$3 AND deleted_at IS NULL)",
        ).bind(&self.id).bind(self.binding.canonical_room()).bind(self.binding.owner())
            .fetch_one(&mut self.db).await
    }

    /// Only call after the pair has closed and all physical calls/rounds
    /// have been settled. A terminal decision by another owner is immutable.
    /// Explicitly closing the dedicated connection acknowledges fence release.
    pub async fn finish(mut self, state: Terminal, diagnostic: Option<&str>) -> Result<(), Error> {
        let state = match state {
            Terminal::Completed => "COMPLETED",
            Terminal::Cancelled => "CANCELLED",
            Terminal::Error => "ERROR",
        };
        let diagnostic = diagnostic
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(|text| {
                text.chars()
                    .filter(|ch| *ch != '\0')
                    .take(4_000)
                    .collect::<String>()
            });
        let mut tx = self.db.begin().await?;
        let status: Option<String> = query_scalar(
            "SELECT status FROM public.voice_sessions WHERE id=$1::text::uuid
             AND messenger_room_id=$2::text::uuid AND requester_user_id=$3 FOR UPDATE",
        )
        .bind(&self.id)
        .bind(self.binding.canonical_room())
        .bind(self.binding.owner())
        .fetch_optional(&mut *tx)
        .await?;
        if status.as_deref() == Some("ACTIVE") {
            if query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM public.conversation_rounds WHERE voice_session_id=$1::text::uuid
                 AND status IN ('RUNNING','CLAIMED','FROZEN','WAITING_APPROVAL'))",
            ).bind(&self.id).fetch_one(&mut *tx).await? {
                return Err(Error::Protocol("a Voice round has not settled".into()));
            }
            query(
                "UPDATE public.voice_sessions SET status=$2,error=$3,finished_at=clock_timestamp(),
                       revision=revision+1,updated_at=clock_timestamp() WHERE id=$1::text::uuid",
            )
            .bind(&self.id)
            .bind(state)
            .bind(diagnostic)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        self.db.close().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_key_matches_python_variable_output_vectors() {
        assert_eq!(
            lock_key("00000000-0000-0000-0000-000000000000"),
            Some(6503304623339980517)
        );
        assert_eq!(
            lock_key("01010101-0101-0101-0101-010101010101"),
            Some(6972035214170874345)
        );
        assert_eq!(
            lock_key("070c6d1d-e3d1-48bd-9081-816cabf4bc43"),
            Some(8090971953703786363)
        );
        assert_eq!(lock_key("invalid"), None);
    }
}
