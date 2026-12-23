//! Capture only complete HTML blocks from a visible agent message. The client
//! chooses a block number and cannot supply HTML or a browser owner.
use super::*;
use crate::{app::{dream, file_share::thumbnail_cache as cache}, core::user::LocalizedAccount};
use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
use sha2::{Digest, Sha256};

fn block(text: &str, mut index: usize) -> Option<String> {
    let source = text.trim();
    if source.starts_with('<') {
        return (index == 0).then(|| source.to_owned());
    }
    let mut events = Parser::new(source);
    while let Some(event) = events.next() {
        let Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) = event else { continue };
        let language = info.split_whitespace().next().unwrap_or_default();
        if !language.eq_ignore_ascii_case("html") && !language.eq_ignore_ascii_case("htm") {
            continue;
        }
        if index > 0 {
            index -= 1;
            continue;
        }
        let mut html = String::new();
        for part in events.by_ref() {
            match part {
                Event::Text(content) => html.push_str(&content),
                Event::End(TagEnd::CodeBlock) => return Some(html),
                _ => {}
            }
        }
    }
    None
}

pub(super) async fn read(
    State(state): State<AppState>,
    LocalizedAccount(actor, headers): LocalizedAccount,
    Path((room, message, index)): Path<(Uuid, Uuid, usize)>,
    Query(viewer): Query<Viewer>,
) -> Result<Response, ApiError> {
    let source = || read_room_snapshot(
        &state, &actor, &headers, room, viewer.agent_id,
        move |db, membership, _, _| Box::pin(async move {
            let Some((text, Some(_))) =
                native_history::visible_message_with_agent(db, &membership, message).await?
            else { return Err(RoomReadError::Api(missing())) };
            block(&text, index).ok_or_else(|| RoomReadError::Api(missing()))
        }),
    );
    let html = source().await?;
    let owner = match viewer.agent_id {
        Some(id) => json!({"agent_id":id}),
        None => json!({"user_id":actor.user.id}),
    };
    let key = format!("chat-html/{owner}/{room}/{message}/{index}/{:x}", Sha256::digest(html.as_bytes()));
    let root = cache::root();
    let _guard = cache::generation(&key).await;
    let bytes = if let Some(bytes) = cache::read(&root, &key).await {
        bytes
    } else {
        let settings = dream::thumbnail_settings(&state.pool).await?;
        let bytes = dream::capture_thumbnail(settings, owner, None, html.as_bytes()).await?;
        cache::write(&root, &key, &bytes).await;
        bytes
    };
    if source().await? != html {
        return Err(missing());
    }
    Ok(([
        ("Content-Type", "image/webp"),
        ("Cache-Control", "private, no-store"),
        ("X-Content-Type-Options", "nosniff"),
    ], bytes).into_response())
}

#[test]
fn selects_html_only_in_display_order() {
    let text = "Page\n```js\nalert()\n```\n~~~HTML\n<p>A</p>\n~~~\n```htm\n<p>B</p>\n```";
    assert_eq!(block(text, 0).unwrap().trim(), "<p>A</p>");
    assert_eq!(block(text, 1).unwrap().trim(), "<p>B</p>");
    assert_eq!(block(text, 2), None);
    assert_eq!(block("<html>Raw</html>", 0).as_deref(), Some("<html>Raw</html>"));
}
