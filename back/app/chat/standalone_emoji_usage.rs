//! Chat's per-user emoji picker history, independent of message reactions.

use galaris_database::{Error, PgConnection, Postgres, Transaction, query, query_scalar};
use serde::Serialize;

pub const MAX_EMOJI_LENGTH: usize = 64;
const FREQUENT_EMOJI_LIMIT: i64 = 25;

#[derive(Serialize)]
pub struct FrequentEmojis {
    items: Vec<String>,
    limit: i64,
}

pub struct Emoji<'a>(&'a str);

impl<'a> Emoji<'a> {
    pub fn parse(value: &'a str) -> Option<Self> {
        // Keep the historical scalar-range policy. A Unicode grapheme or an
        // exact catalogue entry is not required by the existing API.
        (!value.is_empty()
            && value.chars().count() <= MAX_EMOJI_LENGTH
            && !value.chars().any(|ch| ch.is_whitespace() || matches!(ch, '\x1c'..='\x1f'))
            && value.chars().any(emoji_codepoint))
        .then_some(Self(value))
    }
}

fn emoji_codepoint(ch: char) -> bool {
    matches!(ch as u32,
        0x00A9 | 0x00AE | 0x203C | 0x2049 | 0x20E3 | 0x2122 | 0x2139 | 0x3030 | 0x303D | 0x3297 | 0x3299
        | 0x2190..=0x23FF | 0x25A0..=0x27BF | 0x2B00..=0x2BFF | 0x1F000..=0x1FAFF)
}

pub async fn frequent(connection: &mut PgConnection, user: i32) -> Result<FrequentEmojis, Error> {
    let items = query_scalar(
        "SELECT emoji FROM public.chat_emoji_usages WHERE user_id = $1
         ORDER BY usage_count DESC, last_used_at DESC, emoji ASC LIMIT $2",
    )
    .bind(user)
    .bind(FREQUENT_EMOJI_LIMIT)
    .fetch_all(connection)
    .await?;
    Ok(FrequentEmojis { items, limit: FREQUENT_EMOJI_LIMIT })
}

/// Store one use for the already authorized user. This does not publish an
/// event or change a room, a message, or any transport's reactions.
pub async fn record(
    tx: &mut Transaction<'_, Postgres>,
    user: i32,
    emoji: Emoji<'_>,
) -> Result<FrequentEmojis, Error> {
    query(
        "INSERT INTO public.chat_emoji_usages (user_id, emoji, usage_count) VALUES ($1, $2, 1)
         ON CONFLICT ON CONSTRAINT uq_chat_emoji_usage_user_emoji DO UPDATE SET
         usage_count = chat_emoji_usages.usage_count + 1, last_used_at = now()",
    )
    .bind(user)
    .bind(emoji.0)
    .execute(&mut **tx)
    .await?;
    frequent(&mut **tx, user).await
}
