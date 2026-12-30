//! Adapt a canonical reply to the Telegram text protocol.

use super::polling::Error;

const MAX_TEXT: usize = 4096;

#[derive(Clone, Copy)]
pub(super) struct Target {
    pub(super) chat_id: i64,
    pub(super) reply_id: i64,
}

impl Target {
    pub(super) fn from_anchor(room: &str, message: &str) -> Result<Self, Error> {
        let (chat, reply) = message.split_once(':').ok_or(Error::BadResponse)?;
        if chat != room {
            return Err(Error::BadResponse);
        }
        let chat_id = chat.parse::<i64>().map_err(|_| Error::BadResponse)?;
        let reply_id = reply.parse::<i64>().map_err(|_| Error::BadResponse)?;
        if chat_id == 0 || reply_id <= 0 {
            return Err(Error::BadResponse);
        }
        Ok(Self { chat_id, reply_id })
    }
}

/// Keep the same splitting convention as the Python Telegram bridge. The
/// bound counts Unicode code points, not bytes, and never splits a code point.
pub(super) fn chunks(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        while !text.is_empty() {
            let Some((limit, next)) = text.char_indices().nth(MAX_TEXT) else {
                return Some(std::mem::take(&mut text));
            };
            let cut = text[..limit + next.len_utf8()]
                .rfind(['\n', ' '])
                .filter(|offset| text[..*offset].chars().count() >= MAX_TEXT / 2)
                .unwrap_or(limit);
            let (part, remaining) = text.split_at(cut);
            text = remaining.trim_start();
            let part = part.trim_end();
            if !part.is_empty() {
                return Some(part);
            }
        }
        None
    })
}

#[cfg(test)]
#[path = "tests/outbound/mod.rs"]
mod tests;
