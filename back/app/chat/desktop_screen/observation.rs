//! Chat tabs using a locally approved, capture-only Desktop stream.
use super::*;
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Observation {
    tabs: HashMap<Uuid, String>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Command {
    Watch { key: String },
    Forget { key: String },
    Capture { key: String, request: Uuid, jpeg: String },
}

impl Observation {
    fn ids(&self) -> Vec<Uuid> {
        self.tabs.keys().copied().collect()
    }
}

impl crate::app::services::desktop_session::Observation for Observation {
    async fn receive(
        &mut self, state: &AppState, actor: &Actor, data: Value,
    ) -> Result<Option<Value>, ApiError> {
        let command = serde_json::from_value(data).map_err(|_| denied())?;
        let key = match &command {
            Command::Watch { key } | Command::Forget { key } | Command::Capture { key, .. } => key,
        };
        let tab = source(actor.user.id, actor.session_family.as_deref().ok_or_else(denied)?, key)
            .ok_or_else(denied)?;
        match command {
            Command::Watch { key } => {
                let mut tx = state.pool.begin().await?;
                check_grant(&mut tx, actor).await?;
                session::register(&mut tx, actor, tab, session::Open::Observation).await?;
                tx.commit().await?;
                self.tabs.insert(tab, key.clone());
                return Ok(Some(json!({"watching":key})));
            }
            Command::Forget { .. } => {
                if self.tabs.remove(&tab).is_some() {
                    session::release(&state.pool, &[tab], session::Owner::Observation).await?;
                }
            }
            Command::Capture { request, jpeg, .. } => {
                if !self.tabs.contains_key(&tab) {
                    return Err(denied());
                }
                let data = STANDARD.decode(jpeg).map_err(|_| denied())?;
                let mut headers = HeaderMap::new();
                headers.insert(header::CONTENT_TYPE, axum::http::HeaderValue::from_static("image/jpeg"));
                match submit(state, actor, &headers, tab, request, data.into()).await {
                    // A round can be cancelled while the desktop is encoding its image.
                    Err(e) if e.status() == StatusCode::NOT_FOUND => (),
                    result => { result?; }
                }
            }
        }
        Ok(None)
    }

    async fn renew(&self, state: &AppState, actor: &Actor) -> Result<(), ApiError> {
        if self.tabs.is_empty() { return Ok(()); }
        let mut tx = state.pool.begin().await?;
        check_grant(&mut tx, actor).await?;
        session::renew(&mut tx, actor, &self.ids(), false).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn next(&self, state: &AppState, actor: &Actor) -> Result<Option<Value>, ApiError> {
        if self.tabs.is_empty() { return Ok(None); }
        Ok(session::claim(&state.pool, actor, &self.ids()).await?.map(|request|
            json!({"capture":request.id,"key":self.tabs[&request.session_id]})))
    }

    async fn release(&self, state: &AppState) -> Result<(), ApiError> {
        if !self.tabs.is_empty() {
            session::release(&state.pool, &self.ids(), session::Owner::Observation).await?;
        }
        Ok(())
    }
}
