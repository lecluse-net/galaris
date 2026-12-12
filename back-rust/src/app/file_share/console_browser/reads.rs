//! Dispatch only the URI supplied in the query. Every domain revalidates the
//! active role, selected agent and the resource's own ACL before responding.
use super::*;

pub(in crate::app::file_share) enum Source {
    Console,
    Connected,
    Mail,
    Chat,
    Native,
    Documents,
    Https,
    File,
}

pub(in crate::app::file_share) async fn source(
    state: &AppState,
    agent: i32,
    uri: &str,
) -> Result<Source, ApiError> {
    if uri.chars().count() > 4096 || uri.chars().any(char::is_control) {
        return Err(invalid(&HeaderMap::new()));
    }
    let (scheme, locator) = uri
        .split_once("://")
        .ok_or_else(|| invalid(&HeaderMap::new()))?;
    Ok(match scheme {
        "file" => Source::File,
        "console" => Source::Console,
        "mail" => Source::Mail,
        "chat" => Source::Chat,
        "document" | "data" => Source::Documents,
        "galaris" | "memory" => Source::Native,
        "https" => Source::Https,
        "http" | "" => return Err(invalid(&HeaderMap::new())),
        code => {
            let mail:bool=sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM public.services s JOIN public.connections c ON s.id=c.service_id
                WHERE s.code=$1 AND c.agent_id=$2 AND c.active AND
                (s.file_share_config->>'service'='mail' OR (jsonb_typeof(s.mail_config)='object' AND (s.file_share_config->>'service' IS NULL OR $3))))")
                .bind(code).bind(agent).bind(locator.starts_with("mail/")).fetch_one(&state.pool).await?;
            if mail {
                Source::Mail
            } else {
                Source::Connected
            }
        }
    })
}

// Domain-specific providers implement the same four contracts. File, Console
// and connected stores also supply separate byte-range playback.
macro_rules! domain {
    ($state:expr,$actor:expr,$query:expr,$op:ident $(,$arg:expr)*)=>{
        {
            let agent=$query.agent_id;
            let uri=&$query.uri;
            let management=$query.management;
            match reads::source($state,agent,uri).await? {
                reads::Source::Mail=>return mail::$op($state,$actor,agent,uri,management $(,$arg)*).await,
                reads::Source::Chat=>return chat::$op($state,$actor,agent,uri,management $(,$arg)*).await,
                reads::Source::Native=>return native::$op($state,$actor,agent,uri,management $(,$arg)*).await,
                reads::Source::Documents=>return documents::$op($state,$actor,agent,uri,management $(,$arg)*).await,
                #[cfg(target_os = "linux")]
                reads::Source::Https=>return https::$op($state,$actor,agent,uri,management $(,$arg)*).await,
                _=>{}
            }
        }
    };
}
pub(super) use domain;

pub(in crate::app::file_share) async fn describe(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    management: bool,
) -> Result<Value, ApiError> {
    let query = Download {
        agent_id: agent,
        uri: uri.into(),
        management,
        preview: false,
    };
    Ok(super::describe(state, actor, &HeaderMap::new(), query, MetadataAccess::Browser)
        .await?
        .0)
}

pub(in crate::app::file_share) async fn load(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    management: bool,
) -> Result<Response, ApiError> {
    let query = Download {
        agent_id: agent,
        uri: uri.into(),
        management,
        preview: false,
    };
    super::load(state, actor, &HeaderMap::new(), query).await
}

#[cfg(target_os = "linux")]
pub(in crate::app::file_share) async fn playback(
    state: &AppState,
    actor: &Actor,
    agent: i32,
    uri: &str,
    headers: &HeaderMap,
    head: bool,
) -> Result<Response, ApiError> {
    use super::super::{browser, media::Span};
    match source(state, agent, uri).await? {
        Source::Https => https::playback(state, actor, agent, uri, headers, head).await,
        Source::Connected => {
            browser::playback::serve(state, actor, agent, uri, headers, head).await
        }
        Source::Console => {
            let (binding, path) = read(
                state,
                actor,
                headers,
                Reference {
                    agent_id: agent,
                    uri: uri.into(),
                },
            )
            .await?;
            let entry = binding
                .files
                .file_info(path, false, 0)
                .await
                .map_err(|e| failure(e, headers))?;
            if entry.is_dir || !entry.mime_type.starts_with("video/") {
                return Err(unavailable(headers));
            }
            record(state, actor, headers, agent, &binding, &descriptor(&entry)).await?;
            let Some(span) = Span::select(headers, entry.size, None) else {
                return content::unsatisfiable(entry.size);
            };
            let body = if head {
                axum::body::Body::empty()
            } else {
                content::stream(binding.files, entry.path, span.first, span.length)
            };
            span.response(entry.mime_type, None, body)
        }
        _ => Err(unavailable(headers)),
    }
}
