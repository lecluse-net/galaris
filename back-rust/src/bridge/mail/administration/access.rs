//! Browser reads and connectivity probes use a saved account. Resolve again
//! after each remote operation so a revoked reader cannot receive a late body.
use super::super::{indexed, smtp};
use super::*;
use axum::{
    extract::{Query, rejection::QueryRejection},
    routing::post,
};
use serde::Deserialize;
use serde_json::json;

pub(super) fn routes(transport: Transport) -> Router<AppState> {
    Router::new()
        .route("/api/mail/browser/message", get(message))
        .route(
            "/api/mail/connections/{connection_id}/test",
            post(
                move |State(state): State<AppState>,
                      actor: Actor,
                      headers: HeaderMap,
                      Path(id): Path<i32>| async move {
                    probe(&state, &actor, &headers, id, transport).await
                },
            ),
        )
}

#[derive(Deserialize)]
struct Message {
    agent_id: i32,
    connection_id: Option<i32>,
    message_ref: String,
    body_offset: Option<i64>,
    body_limit: Option<i64>,
}

#[derive(Clone, Copy)]
enum Target<'a> {
    Probe(i32),
    Browser(&'a Message),
}

#[derive(PartialEq, Eq)]
struct Selection {
    id: i32,
    agent: i32,
    service: i32,
    active: bool,
    imap: Settings,
    smtp: Settings,
    email: String,
    allowed: Vec<String>,
    body: Option<imap::search::Body>,
}

fn invalid(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Invalid Mail resource or inactive connection",
                "Ressource mail invalide ou connexion inactive",
                "邮件资源无效或连接未启用",
            ],
        ),
    )
}

fn missing(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        localized(
            headers,
            [
                "Mail resource unavailable",
                "Ressource mail indisponible",
                "邮件资源不可用",
            ],
        ),
    )
}

async fn select(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    target: Target<'_>,
) -> Result<Selection, ApiError> {
    let mut tx = state.pool.begin().await?;
    let rights = match target {
        Target::Probe(_) => &["CONNECTION_ACCESS", "CONNECTION_EDIT"],
        Target::Browser(_) => &["MAIL_ACCESS", "MAIL_EDIT"],
    };
    actor.lock_grant(&mut tx, headers, rights).await?;
    let global = authorize::lock_any(&mut tx, actor.user.id, actor.role_id, GLOBAL).await?;
    let id =
        match target {
            Target::Probe(id) => id,
            Target::Browser(query) => {
                let managed: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM public.agents
                 WHERE id=$1 AND deleted_at IS NULL AND ($2 OR user_id=$3))",
                )
                .bind(query.agent_id)
                .bind(global)
                .bind(actor.user.id)
                .fetch_one(&mut *tx)
                .await?;
                if !managed {
                    return Err(missing(headers));
                }
                let candidates: Vec<i32> = sqlx::query_scalar(
                "SELECT c.id FROM public.connections c JOIN public.services s ON s.id=c.service_id
                 WHERE c.agent_id=$1 AND c.active AND jsonb_typeof(s.mail_config)='object'
                 AND ($2::int IS NULL OR c.id=$2) LIMIT 2",
            )
            .bind(query.agent_id).bind(query.connection_id)
            .fetch_all(&mut *tx).await?;
                let [id] = candidates.as_slice() else {
                    return Err(invalid(headers));
                };
                *id
            }
        };
    let bad_config = || match target {
        Target::Browser(_) => invalid(headers),
        Target::Probe(_) => provider_error(headers, Failure::Configuration),
    };
    let account = runtime::managed_mail_account(&mut tx, id, actor, global, headers)
        .await?
        .ok_or_else(bad_config)?;
    let key = state.encryption.as_deref().ok_or_else(ApiError::internal)?;
    let values = &account.values;
    let protocol = &account.protocol;
    let params = values.consent_parameters(key).ok_or_else(bad_config)?;
    if !indexed::valid_account(&params, protocol, values) {
        return Err(bad_config());
    }
    let bindings = &protocol["param_map"];
    if let Some(raw) = params[bindings["approver_user_id"]
        .as_str()
        .unwrap_or("approver_user_id")]
    .as_str()
    .filter(|s| !s.trim().is_empty())
    {
        let approver = raw.trim().parse::<i32>().map_err(|_| bad_config())?;
        if !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM public.users WHERE id=$1 AND is_active)",
        )
        .bind(approver)
        .fetch_one(&mut *tx)
        .await?
        {
            return Err(bad_config());
        }
    }
    let imap = configuration(protocol, values, Some(key)).map_err(|_| bad_config())?;
    let smtp = smtp_configuration(protocol, values, key).map_err(|_| bad_config())?;
    let email = required(
        params[bindings["email_address"]
            .as_str()
            .unwrap_or("email_address")]
        .as_str()
        .map(str::to_owned),
    )
    .map_err(|_| bad_config())?;
    let allowed = indexed::allowed_mailboxes(&params, protocol).ok_or_else(bad_config)?;
    let body = if let Target::Browser(query) = target {
        if !account.active || account.agent_id != query.agent_id {
            return Err(invalid(headers));
        }
        let (code, multiple): (String, bool) = sqlx::query_as(
            "SELECT code, coalesce(file_share_config->>'service' <> 'mail', false)
             FROM public.services WHERE id=$1",
        )
        .bind(account.service_id)
        .fetch_one(&mut *tx)
        .await?;
        let root = if multiple { "mail/" } else { "" };
        let settings = protocol["settings"]
            .as_object()
            .filter(|s| !s.is_empty())
            .map(|_| &protocol["settings"])
            .unwrap_or(&params);
        let body = imap::search::Body::browser(
            json!({"message_ref":query.message_ref,"body_offset":query.body_offset,
                   "body_limit":query.body_limit}),
            settings,
            format!("{code}://{root}account/{id}/"),
        )
        .map_err(|_| invalid(headers))?;
        if !body.allowed(&allowed) {
            return Err(missing(headers));
        }
        Some(body)
    } else {
        None
    };
    tx.commit().await?;
    Ok(Selection {
        id,
        agent: account.agent_id,
        service: account.service_id,
        active: account.active,
        imap,
        smtp,
        email,
        allowed,
        body,
    })
}

async fn recheck(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    target: Target<'_>,
    initial: &Selection,
) -> Result<(), ApiError> {
    if &select(state, actor, headers, target).await? != initial {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            localized(
                headers,
                [
                    "Mail connection changed",
                    "La connexion mail a changé",
                    "邮件连接已更改",
                ],
            ),
        ));
    }
    Ok(())
}

pub(super) async fn probe(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
    transport: Transport,
) -> Result<Json<Value>, ApiError> {
    let target = Target::Probe(id);
    let account = select(state, actor, headers, target).await?;
    let result = match transport {
        Transport::System => imap::discover(account.imap.clone()).await,
        #[cfg(test)]
        Transport::Fixture(trust) => imap::discover_with_trust(account.imap.clone(), trust).await,
    };
    recheck(state, actor, headers, target, &account).await?;
    let unavailable = |_| provider_error(headers, Failure::Unavailable);
    let mut folders = result.map_err(unavailable)?;
    let smtp = smtp::check(account.smtp.clone()).await;
    recheck(state, actor, headers, target, &account).await?;
    smtp.map_err(unavailable)?;
    folders.retain(|f| {
        account.allowed.is_empty()
            || account.allowed.iter().any(|name| {
                name == &f.name
                    || name.eq_ignore_ascii_case("INBOX") && f.name.eq_ignore_ascii_case("INBOX")
            })
    });
    let mailbox = |role: &str| {
        folders
            .iter()
            .find(|f| f.role == Some(role))
            .map(|f| &f.name)
    };
    Ok(Json(json!({"connection_id":id,"status":{
        "connection_id":id, "email_address":account.email, "imap_ok":true, "smtp_ok":true,
        "mailboxes":folders.len(), "sent_mailbox":mailbox("sent"), "trash_mailbox":mailbox("trash"),
    }})))
}

async fn message(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    query: Result<Query<Message>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(query) = query.map_err(|_| invalid(&headers))?;
    if query.agent_id <= 0
        || query.connection_id.is_some_and(|id| id <= 0)
        || query.body_offset.is_some_and(|offset| offset < 0)
        || query
            .body_limit
            .is_some_and(|limit| !(1..=50_000).contains(&limit))
        || query.message_ref.len() > 2048
    {
        return Err(invalid(&headers));
    }
    let target = Target::Browser(&query);
    let account = select(&state, &actor, &headers, target).await?;
    let body = account.body.clone().ok_or_else(ApiError::internal)?;
    let result = imap::search::read(account.imap.clone(), body).await;
    recheck(&state, &actor, &headers, target, &account).await?;
    result.map(Json).map_err(|error| match error {
        Failure::Configuration => invalid(&headers),
        other => provider_error(&headers, other),
    })
}
