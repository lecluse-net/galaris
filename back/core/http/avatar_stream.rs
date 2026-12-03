//! Compose the first native Socket.IO producer with the initialized account key.

use axum::{
    Router,
    http::{HeaderValue, Uri},
};
use galaris_database::Settings;
use galaris_params::ParameterEncryption;
use galaris_socket::{ChatCallEvents, ChatEventProjections, DocumentEventProjection, GoalEventProjection, MountedAvatarStream, TaskEventProjections};
use galaris_user::access::AccessAuthenticator;
use std::{sync::Arc, time::Duration};

const KEY_DEADLINE: Duration = Duration::from_secs(5);

pub(crate) async fn router(
    database: &Settings,
    document_events: Option<DocumentEventProjection>,
    task_events: Option<TaskEventProjections>,
    goal_events: Option<GoalEventProjection>,
    chat_events: Option<ChatEventProjections>,
    call_events: Option<ChatCallEvents>,
) -> Result<(Router, MountedAvatarStream), String> {
    let app_host = match std::env::var("APP_HOST") {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => "http://localhost:8484".to_owned(),
        Err(_) => return Err("APP_HOST must be an HTTP origin".into()),
    };
    let origin = app_origin(&app_host)?;
    let master = std::env::var("ENCRYPTION_MASTER_KEY")
        .map_err(|_| "ENCRYPTION_MASTER_KEY is required for native Socket.IO")?;
    if std::env::var("APP_ENV").as_deref() != Ok("dev") && master.trim().chars().count() < 32 {
        return Err("ENCRYPTION_MASTER_KEY must contain at least 32 characters".to_owned());
    }
    let encryption = ParameterEncryption::new(&master).map_err(|error| error.to_string())?;
    let signing_key = tokio::time::timeout(KEY_DEADLINE, async {
        let mut connection = database
            .connect_read_only("galaris-socket-bootstrap")
            .await?;
        encryption
            .auth_signing_key(&mut connection)
            .await
            .map_err(|_| "native Socket.IO could not load its existing signing key".to_owned())
    })
    .await
    .map_err(|_| "native Socket.IO signing key lookup timed out".to_owned())??;
    let verifier = Arc::new(AccessAuthenticator::new(&signing_key)?);
    galaris_socket::mount_avatar_stream_with_calls(
        Router::new(),
        origin,
        database.clone(),
        verifier,
        document_events,
        task_events,
        goal_events,
        chat_events,
        call_events,
    )
}

fn app_origin(raw: &str) -> Result<HeaderValue, String> {
    let invalid = || "APP_HOST must be an HTTP origin".to_owned();
    let uri: Uri = raw.trim().parse().map_err(|_| invalid())?;
    let scheme = uri
        .scheme_str()
        .filter(|value| matches!(*value, "https" | "http"))
        .ok_or_else(invalid)?;
    let authority = uri
        .authority()
        .filter(|authority| !authority.as_str().contains('@'))
        .ok_or_else(invalid)?;
    if uri
        .path_and_query()
        .is_some_and(|path| path.as_str() != "/")
    {
        return Err(invalid());
    }
    HeaderValue::from_str(&format!("{scheme}://{authority}")).map_err(|_| invalid())
}
