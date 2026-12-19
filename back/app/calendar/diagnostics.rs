//! Read-only discovery for a connection already authorized by the caller.
use super::journal::decrypt;
use crate::{
    app::{connection::calendar_oauth, services::calendar},
    bridge::calendar::{
        Provider,
        transport::{self, Authorization, Request},
    },
    core::http::AppState,
};
use reqwest::{Method, StatusCode};

#[derive(sqlx::FromRow)]
struct Source {
    kind: String,
    root: Option<String>,
    username: Option<String>,
    password: Option<String>,
}

pub(crate) async fn test_saved_connection(state: &AppState, id: i32) -> Option<bool> {
    let (agent,user) = match sqlx::query_as::<_, (Option<i32>,Option<i32>)>(
        "SELECT c.agent_id,c.user_id FROM public.connections c JOIN public.services s ON s.id=c.service_id
         WHERE c.id=$1 AND jsonb_typeof(s.calendar_config)='object'",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(agent) => agent?,
        Err(_) => return Some(false),
    };
    Some(probe(state, id, agent, user).await.is_some())
}

async fn probe(state: &AppState, id: i32, agent: Option<i32>, user: Option<i32>) -> Option<()> {
    let key = state.encryption.as_deref()?;
    let mut db = state.pool.acquire().await.ok()?;
    let binding = calendar::resolve_owner(&mut db, agent, user, Some(id), None, false)
        .await
        .ok()?;
    let kind = binding.setting("source_kind").unwrap_or("caldav");
    let fixed = match kind {
        "google" => Some("https://www.googleapis.com/calendar/v3/users/me/calendarList"),
        "microsoft" => Some("https://graph.microsoft.com/v1.0/me/calendars"),
        "icloud" => Some("https://caldav.icloud.com/"),
        _ => None,
    };
    let sources = if fixed.is_some() || binding.maps("url") {
        let mut params = binding
            .parameters(&mut db, &["url", "username", "password"], Some(key))
            .await
            .ok()?;
        vec![Source {
            kind: kind.into(),
            root: fixed.map(String::from).or_else(|| params.remove("url")),
            username: params.remove("username"),
            password: params.remove("password"),
        }]
    } else {
        let mut sources=sqlx::query_as::<_,Source>(
            "SELECT source_kind AS kind, coalesce(source_root_encrypted,url_encrypted) AS root,
             username_encrypted AS username,password_encrypted AS password FROM public.calendar_feeds
             WHERE connection_id=$1 AND deleted_at IS NULL")
            .bind(id).fetch_all(&mut *db).await.ok()?;
        for source in &mut sources {
            for field in [&mut source.root, &mut source.username, &mut source.password] {
                *field = field
                    .take()
                    .map(|value| decrypt(value, Some(key)))
                    .transpose()
                    .ok()?;
            }
        }
        sources
    };
    drop(db);
    if sources.is_empty() {
        return None;
    }
    for source in sources {
        if source.kind == "internal" {
            continue;
        }
        let url = transport::parse_https(&source.root?).ok()?;
        let bearer = if matches!(source.kind.as_str(), "google" | "microsoft")
            || (source.kind != "ical" && binding.setting("auth_type") == Some("oauth"))
        {
            Some(
                calendar_oauth::access_token_for(&state.pool, id, agent, user, key)
                    .await
                    .ok()?,
            )
        } else {
            None
        };
        let auth = if let Some(token) = bearer.as_deref() {
            Authorization::Bearer(token)
        } else if let Some(username) = source.username.as_deref().filter(|v| !v.is_empty()) {
            Authorization::Basic {
                username,
                password: source.password.as_deref(),
            }
        } else {
            Authorization::None
        };
        if source.kind == "ical" {
            let response = transport::request(Request {
                method: Method::GET,
                url: &url,
                auth,
                headers: Default::default(),
                body: None,
                accept_status: &[],
                allow_redirects: true,
                icloud: false,
            })
            .await
            .ok()?;
            const BEGIN: &[u8] = b"BEGIN:VCALENDAR";
            if response.status != StatusCode::OK
                || !response.content.windows(BEGIN.len()).any(|w| w == BEGIN)
            {
                return None;
            }
        } else {
            Provider::new(&source.kind, auth)
                .ok()?
                .discover(&url)
                .await
                .ok()?;
        }
    }
    Some(())
}
