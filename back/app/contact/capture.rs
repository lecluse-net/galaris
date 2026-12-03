//! Conservative standalone acquisition from an authorized Conversation input.
//! An unsupported candidate is never proof that no coordinate was present.

use std::{borrow::Cow, sync::LazyLock};

use galaris_database::{Error, PgConnection, query, query_scalar};
use galaris_editorial::{casefold, visible_text};
use galaris_params::mutation::parse_bool;
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const MAX_SOURCE_BYTES: usize = 64 * 1024;
const MAX_OBSERVATIONS: usize = 100;
const HISTORY_LIMIT: usize = 50;
const CONTEXT_CHARACTERS: usize = 32_000;
const CURRENT_RADIUS: usize = 8_000;

pub enum Preparation {
    Disabled,
    Empty,
    Observations(Prepared),
    Unsupported,
}

/// Fresh, original text, produced only when every at-sign belongs to a
/// supported coordinate and could not match the legacy directive boundary.
pub struct Prepared {
    current: String,
    coordinates: Vec<Coordinate>,
}

/// History is context for later resolution, not a second detection source.
/// The caller supplies speaker names and kinds from verified journal rows.
pub struct History<'a> {
    pub speaker: &'a str,
    pub is_ai: bool,
    pub text: &'a str,
}

#[derive(Serialize)]
struct Coordinate {
    #[serde(rename = "type")]
    kind: &'static str,
    value: String,
    normalized_value: String,
    start: usize,
    end: usize,
    country: Option<&'static str>,
    platform: Option<&'static str>,
}

/// A disabled feature permits the caller to skip capture. A missing row
/// retains the product default (enabled). A malformed setting is not off.
/// Call inside the same writable transaction as admission and staging.
pub async fn prepare(db: &mut PgConnection, current: &[String]) -> Result<Preparation, Error> {
    let flag: Option<Option<String>> = query_scalar(
        "SELECT value FROM public.params WHERE name='CONTACT_CAPTURE_ENABLED' FOR SHARE",
    )
    .fetch_optional(db)
    .await?;
    Ok(
        match flag
            .as_ref()
            .map(|value| value.as_deref().and_then(|value| parse_bool(value.trim())))
        {
            Some(Some(false)) => Preparation::Disabled,
            Some(None) => Preparation::Unsupported,
            Some(Some(true)) | None => inspect(current),
        },
    )
}

fn inspect(current: &[String]) -> Preparation {
    if current.is_empty()
        || current
            .iter()
            .try_fold(0_usize, |sum, text| {
                sum.checked_add(text.len())
                    .and_then(|size| size.checked_add(2))
            })
            .is_none_or(|size| size > MAX_SOURCE_BYTES)
    {
        return Preparation::Unsupported;
    }
    let original = current.join("\n\n");
    let text = plain(&original);
    if unsupported_messaging(&text)
        || (matches!(&text, Cow::Borrowed(_)) && text.contains('<') && text.contains('&'))
    {
        // An unsupported HTML/entity shape cannot prove absence of a
        // coordinate after the historical visible-text projection.
        return Preparation::Unsupported;
    }
    let mut coordinates = Vec::new();
    let mut after = 0;
    for (offset, _) in text.match_indices('@') {
        if text.as_ref() != original.as_str() || coordinates.len() == MAX_OBSERVATIONS {
            // Do not exempt a raw directive for at-signs decoded or hidden
            // by the HTML projection. This cohort proves literal emails only.
            return Preparation::Unsupported;
        }
        let Some((start, end)) = ascii_email(&text, offset) else {
            return Preparation::Unsupported;
        };
        if start < after || numeric_candidate(&text[after..start]) {
            return Preparation::Unsupported;
        }
        let value = &text[start..end];
        let start = text[..start].chars().count();
        coordinates.push(Coordinate {
            kind: "email",
            value: value.to_owned(),
            normalized_value: value.to_ascii_lowercase(),
            start,
            end: start + value.len(),
            platform: None,
            country: None,
        });
        after = end;
    }
    if numeric_candidate(&text[after..]) {
        return Preparation::Unsupported;
    }
    if coordinates.is_empty() {
        Preparation::Empty
    } else {
        Preparation::Observations(Prepared {
            current: text.into_owned(),
            coordinates,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_observation_is_separate_from_unported_coordinates_and_directives() {
        for text in [
            "Bonjour, parle-moi de cette idée.",
            "Aucune coordonnée connue.",
            "<p>Bonsoir Alice.</p>",
        ] {
            assert!(
                matches!(inspect(&[text.into()]), Preparation::Empty),
                "{text}"
            );
        }
        for text in [
            "@task don’t do this",
            "@topic une idée",
            "@deep un plan",
            "alice+@task.com",
            "Matrix: skyline",
            "Telegram est oiseau",
            "Sİgnal: lecteur",
            "signal.me/#p/+33123456789",
            "+33 1 23 45 67 89",
            "75012 Paris",
            "Aucun n° sauf 12",
            "<p>alice&#64;example.org</p>",
            "Contact: alex@example.test",
            "<p>bonjour &commat;plan</p>",
            "alice@example.org\n\n@task",
            "alice@example.org et 718 555 0184",
            "élise@example.org",
            "alice@xn--bcher-kva.org",
            "alice@ab--registry.org",
            "alice@example.org/discord.com/users/lab",
        ] {
            assert!(
                matches!(inspect(&[text.into()]), Preparation::Unsupported),
                "{text}"
            );
        }
    }

    #[test]
    fn supported_email_uses_original_scalar_spans_and_legacy_identity() {
        let Preparation::Observations(capture) = inspect(&[
            "Été 🌱".into(),
            "Nina Fiction: Lab.Alice+tag@EXAMPLE.ORG.".into(),
        ]) else {
            panic!("literal email should be prepared")
        };
        let [coordinate] = capture.coordinates.as_slice() else {
            panic!("one literal span")
        };
        assert_eq!(coordinate.start, "Été 🌱\n\nNina Fiction: ".chars().count());
        let actual: String = capture
            .current
            .chars()
            .skip(coordinate.start)
            .take(coordinate.end - coordinate.start)
            .collect();
        assert_eq!(actual, "Lab.Alice+tag@EXAMPLE.ORG");
        assert_eq!(actual, coordinate.value);
        assert_eq!(coordinate.normalized_value, "lab.alice+tag@example.org");
        let round = "00000000-0000-4000-8000-000000000001";
        let fingerprint = "a".repeat(64);
        let canonical = r#"["conversation_round", "00000000-0000-4000-8000-000000000001", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", ["email", "", "lab.alice+tag@example.org"]]"#;
        assert_eq!(
            observation_key(round, &fingerprint, &coordinate.normalized_value),
            format!("{:x}", Sha256::digest(canonical))
        );
    }

    #[test]
    fn history_preserves_speakers_and_only_the_latest_context() {
        let older = "é".repeat(6000);
        let mut history: Vec<_> = (0..55)
            .map(|_| History {
                speaker: "Synthetic human",
                is_ai: false,
                text: &older,
            })
            .collect();
        history.push(History {
            speaker: "Synthetic AI",
            is_ai: true,
            text: "<p>Nearby context.</p>",
        });
        let context = cropped_context(&history).unwrap();
        assert!(context.len() < HISTORY_LIMIT);
        let last = context.last().unwrap();
        assert_eq!(
            (&*last.speaker, last.kind, &*last.text),
            ("Synthetic AI", "AI", "Nearby context.")
        );
        assert_eq!(context[0].text.chars().count(), 4000);
    }
}

fn plain(text: &str) -> Cow<'_, str> {
    static HTML: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)</?(?:p|div|span|br|a|ul|li|h[1-6]|blockquote|table|script|style)[\s/>]")
            .expect("static editorial Contact detection pattern")
    });
    if HTML.is_match(text)
        && let Ok(value) = visible_text(text, false)
    {
        return Cow::Owned(value);
    }
    Cow::Borrowed(text)
}

fn unsupported_messaging(text: &str) -> bool {
    // The historical regex also matches these four extra characters against
    // ASCII letters under Unicode IGNORECASE. Widening this guard can only
    // keep the unsupported-contact path closed, never admit an observation.
    let legacy_case: String = text
        .chars()
        .map(|ch| match ch {
            'İ' | 'ı' => 'i',
            'ſ' => 's',
            'K' => 'k',
            _ => ch,
        })
        .collect();
    let folded = casefold(&legacy_case);
    if [
        "http://",
        "https://",
        "t.me/",
        "telegram.me/",
        "wa.me/",
        "signal.me/",
        "matrix.to/",
        "discord.com/",
    ]
    .iter()
    .any(|needle| folded.contains(needle))
    {
        return true;
    }
    static LABEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:telegram|signal|discord|matrix|whatsapp|one_?bot|nextcloud(?:[ \t]+talk)?)[ \t]*(?::|=|est|is)")
            .expect("static unported Contact label pattern")
    });
    LABEL.is_match(&folded)
}

fn numeric_candidate(text: &str) -> bool {
    // Phone candidates and every supported historical postal pattern need
    // a decimal digit. is_numeric is deliberately a conservative superset.
    text.chars().any(char::is_numeric)
}

fn local_boundary(ch: char) -> bool {
    ch.is_alphanumeric()
        || "_.!#$%&'*+/=?^`{|}~-".contains(ch)
        || (!ch.is_ascii() && !ch.is_whitespace())
}

fn domain_boundary(ch: char) -> bool {
    ch.is_alphanumeric() || "_.-".contains(ch) || (!ch.is_ascii() && !ch.is_whitespace())
}

fn ascii_email(text: &str, at: usize) -> Option<(usize, usize)> {
    let start = text[..at]
        .char_indices()
        .rev()
        .take_while(|(_, ch)| local_boundary(*ch))
        .last()
        .map_or(at, |(position, _)| position);
    let local = &text[start..at];
    // Legacy dispatch, task, and topic tokens recognize a leading @ only
    // when it is not immediately preceded by a word character. Do not
    // admit even an otherwise valid email whose local part ends in '+' etc.
    if start == at
        || local.len() > 64
        || local.contains("..")
        || !local
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        || !local
            .as_bytes()
            .last()
            .is_some_and(u8::is_ascii_alphanumeric)
        || !local
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"._+-".contains(&ch))
        || text[..start].ends_with('@')
    {
        return None;
    }
    let suffix = &text[at + 1..];
    let boundary = suffix
        .find(|ch| !domain_boundary(ch))
        .unwrap_or(suffix.len());
    let domain = suffix[..boundary].trim_end_matches('.');
    let (registry, top) = domain.rsplit_once('.')?;
    // A conservative public suffix cohort avoids local, reserved and IDNA
    // names without pretending to implement email-validator or DNS policy.
    if !matches!(
        top.to_ascii_lowercase().as_str(),
        "com" | "org" | "net" | "fr" | "eu"
    ) || registry.is_empty()
        || local.len() + domain.len() + 1 > 254
        || !domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.as_bytes()[0].is_ascii_alphanumeric()
                && label.as_bytes()[label.len() - 1].is_ascii_alphanumeric()
                && label.as_bytes().get(2..4) != Some(b"--")
                && label
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
        })
    {
        return None;
    }
    Some((start, at + 1 + domain.len()))
}

#[derive(Serialize)]
struct ContextMessage {
    speaker: String,
    kind: &'static str,
    text: String,
}

fn cropped_context(history: &[History<'_>]) -> Result<Vec<ContextMessage>, Error> {
    let mut messages: Vec<_> = history[history.len().saturating_sub(HISTORY_LIMIT)..]
        .iter()
        .filter(|message| !message.text.trim().is_empty())
        .map(|message| {
            let content = plain(message.text);
            let start = content
                .char_indices()
                .rev()
                .nth(3_999)
                .map(|(i, _)| i)
                .unwrap_or(0);
            ContextMessage {
                speaker: (if message.speaker.is_empty() {
                    "Participant"
                } else {
                    message.speaker
                })
                .chars()
                .take(500)
                .collect(),
                kind: if message.is_ai { "AI" } else { "human" },
                text: content[start..].into(),
            }
        })
        .collect();
    let mut total = 2_usize;
    let lengths = messages
        .iter()
        .map(|message| {
            // Python JSON uses one extra space at each colon/comma, and
            // ensure_ascii=False counts Unicode scalars, not UTF-8 bytes.
            let compact = serde_json::to_string(message).map_err(|_| invalid_source())?;
            let len = compact.chars().count() + 6;
            total += len;
            Ok(len)
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let mut discard = 0;
    for len in lengths.iter().take(messages.len().saturating_sub(1)) {
        if total.saturating_sub(1) <= CONTEXT_CHARACTERS {
            break;
        }
        total -= len;
        discard += 1;
    }
    messages.drain(..discard);
    Ok(messages)
}

fn invalid_source() -> Error {
    Error::Protocol("Invalid authorized Contact discovery source".into())
}

pub(super) fn canonical_round(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, ch)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                ch == b'-'
            } else {
                ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch)
            }
        })
}

fn observation_key(round: &str, current_hash: &str, normalized: &str) -> String {
    // All interpolated inputs are validated ASCII e-mail/UUID/hexadecimal.
    // This is the legacy json.dumps(..., ensure_ascii=False) byte sequence.
    let key = format!(
        r#"["conversation_round", "{round}", "{current_hash}", ["email", "", "{normalized}"]]"#
    );
    format!("{:x}", Sha256::digest(key))
}

impl Prepared {
    fn fingerprint(&self) -> String {
        format!("{:x}", Sha256::digest(self.current.as_bytes()))
    }

    // Reconcile a stored receipt with its original journal text without
    // trusting the observation payload or exposing its contextual history.
    pub(super) fn verified_email(
        &self,
        round: &str,
        key: &str,
        coordinate: &Value,
    ) -> Option<&str> {
        let fingerprint = self.fingerprint();
        self.coordinates.iter().find_map(|candidate| {
            let normalized = &candidate.normalized_value;
            (observation_key(round, &fingerprint, normalized) == key
                && serde_json::to_value(candidate).is_ok_and(|value| &value == coordinate))
            .then_some(normalized.as_str())
        })
    }
}

/// Stage the exact historical queue contract. Only the admission owner
/// supplies the target agent and round, after its current auth/consent checks.
/// No contact, ownership inference, external event or provider call is made.
pub async fn stage(
    db: &mut PgConnection,
    agent: i32,
    round: &str,
    prepared: &Prepared,
    history: &[History<'_>],
) -> Result<u64, Error> {
    if agent <= 0 || !canonical_round(round) {
        return Err(invalid_source());
    }
    let history = cropped_context(history)?;
    let current_hash = prepared.fingerprint();
    let positions: Vec<_> = prepared
        .current
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(prepared.current.len()))
        .collect();
    let chars = positions.len() - 1;
    let records: Vec<Value> = prepared.coordinates.iter().map(|coordinate| {
        let current = if chars <= CONTEXT_CHARACTERS { prepared.current.as_str() } else {
            &prepared.current[positions[coordinate.start.saturating_sub(CURRENT_RADIUS)]
                ..positions[chars.min(coordinate.end + CURRENT_RADIUS)]]
        };
        json!({"observation_key": observation_key(round, &current_hash, &coordinate.normalized_value),
               "coordinate": coordinate, "context": {"history": history, "current": current}})
    }).collect();
    Ok(query(
        "INSERT INTO public.contact_discovery_jobs(id,agent_id,source_kind,source_ref,observation_key,coordinate,context,status)
         SELECT gen_random_uuid(),$1,'conversation_round',$2,r.observation_key,r.coordinate,r.context,'pending'
         FROM jsonb_to_recordset($3::jsonb) AS r(observation_key text,coordinate jsonb,context jsonb)
         ON CONFLICT ON CONSTRAINT uq_contact_discovery_observation DO NOTHING",
    ).bind(agent).bind(round).bind(json!(records)).execute(db).await?.rows_affected())
}
