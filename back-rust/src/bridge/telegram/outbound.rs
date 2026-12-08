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
mod tests {
    use super::*;

    #[test]
    fn telegram_text_chunks_preserve_unicode_and_prefer_boundaries() {
        let prefix = "é".repeat(3500);
        let suffix = "🧪".repeat(3000);
        let text = format!("{prefix}\n  {suffix}");
        assert_eq!(chunks(&text).collect::<Vec<_>>(), vec![&prefix, &suffix]);
        let word = "🧪".repeat(4097);
        assert_eq!(
            chunks(&word)
                .map(|part| part.chars().count())
                .collect::<Vec<_>>(),
            vec![4096, 1]
        );
        assert_eq!(
            chunks("message avec espaces ").collect::<Vec<_>>(),
            ["message avec espaces "]
        );
    }

    #[test]
    fn telegram_reply_anchor_requires_same_chat_and_positive_message() {
        let target = Target::from_anchor("-20", "-20:17").unwrap();
        assert_eq!((target.chat_id, target.reply_id), (-20, 17));
        for invalid in ["20:17", "-20:0", "-20:17:42", "17"] {
            assert!(Target::from_anchor("-20", invalid).is_err());
        }
    }
}
