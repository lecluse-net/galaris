use super::*;
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

/// Read and mute have no typed agent_id parameter in FastAPI. The room
/// assertion alone inspects the last value and selects a managed view only
/// for a positive integer. The write still targets the human membership.
pub(in crate::app::chat) async fn authorize_viewer_query(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    headers: &HeaderMap,
    room: Uuid,
    query: Option<&str>,
) -> Result<bool, ApiError> {
    let Some(id) = query.and_then(agent_id) else {
        return Ok(false);
    };
    // A positive number outside the database key space must never silently
    // downgrade the assertion to a personal view.
    let agent = i32::try_from(id).map_err(|_| forbidden(headers))?;
    let global =
        authorize::lock_any(db, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    super::super::history_router::room_agent(db, room, actor, headers, Some(agent), global).await?;
    Ok(true)
}

fn agent_id(query: &str) -> Option<u32> {
    let (_, value) = url::form_urlencoded::parse(query.as_bytes())
        .filter(|(key, _)| key == "agent_id")
        .last()?;
    let value = value.trim();
    let digits = value.strip_prefix('+').unwrap_or(value);
    let mut id = 0u32;
    for group in digits.split('_') {
        if group.is_empty() {
            return None;
        }
        for ch in group.chars() {
            // Python int() also accepts Unicode decimal digits. Nd blocks
            // consist of one or more adjacent sets ordered from zero to nine.
            let digit = if let Some(n) = ch.to_digit(10) {
                n
            } else if ch.general_category() == GeneralCategory::DecimalNumber {
                let mut start = u32::from(ch);
                while char::from_u32(start - 1)
                    .is_some_and(|c| c.general_category() == GeneralCategory::DecimalNumber)
                {
                    start -= 1;
                }
                (u32::from(ch) - start) % 10
            } else {
                return None;
            };
            id = id.saturating_mul(10).saturating_add(digit);
        }
    }
    (id > 0).then_some(id)
}

#[test]
fn viewer_query_uses_the_last_positive_integer_like_the_room_assertion() {
    assert_eq!(agent_id("agent_id=3&agent_id=oops"), None);
    assert_eq!(agent_id("agent_id=1__2"), None);
    assert_eq!(agent_id("agent_id=-1"), None);
    assert_eq!(agent_id("agent_id=0"), None);
    assert_eq!(agent_id("agent_id=0&agent%5Fid=+%2B1_２+"), Some(12));
    assert!(agent_id("agent_id=99999999999999").unwrap() > i32::MAX as u32);
}
