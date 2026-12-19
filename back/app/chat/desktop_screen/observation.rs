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
    pub(crate) async fn receive(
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
                if self.tabs.len() >= 16 { return Err(denied()); }
                let mut tx = state.pool.begin().await?;
                check_grant(&mut tx, actor).await?;
                let added = sqlx::query("INSERT INTO chat_desktop_screen_sessions
                    (id,user_id,web_family,expires_at) VALUES($1,$2,$3,clock_timestamp()+interval '18 seconds')
                    ON CONFLICT DO NOTHING")
                    .bind(tab).bind(actor.user.id).bind(&actor.session_family).execute(&mut *tx).await?;
                if added.rows_affected() != 1 { return Err(denied()); }
                tx.commit().await?;
                self.tabs.insert(tab, key.clone());
                return Ok(Some(json!({"watching":key})));
            }
            Command::Forget { .. } => {
                if self.tabs.remove(&tab).is_some() {
                    remove(state, &[tab]).await?;
                }
            }
            Command::Capture { request, jpeg, .. } => {
                if !self.tabs.contains_key(&tab) || jpeg.len() > 500_000 { return Err(denied()); }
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

    pub(crate) async fn renew(&self, state: &AppState, actor: &Actor) -> Result<(), ApiError> {
        if self.tabs.is_empty() { return Ok(()); }
        let mut tx = state.pool.begin().await?;
        check_grant(&mut tx, actor).await?;
        let renewed = sqlx::query("UPDATE chat_desktop_screen_sessions
            SET expires_at=clock_timestamp()+interval '18 seconds'
            WHERE id=ANY($1) AND user_id=$2 AND web_family=$3
            AND control_binding IS NULL AND expires_at>clock_timestamp()")
            .bind(self.ids()).bind(actor.user.id).bind(&actor.session_family).execute(&mut *tx).await?;
        if renewed.rows_affected() != self.tabs.len() as u64 { return Err(denied()); }
        tx.commit().await?;
        Ok(())
    }

    pub(crate) async fn next(&self, state: &AppState, actor: &Actor) -> Result<Option<Value>, ApiError> {
        if self.tabs.is_empty() { return Ok(None); }
        Ok(claim(&state.pool, actor, &self.ids()).await?.map(|request|
            json!({"capture":request.id,"key":self.tabs[&request.session_id]})))
    }

    fn ids(&self) -> Vec<Uuid> {
        self.tabs.keys().copied().collect()
    }

    pub(crate) async fn release(&self, state: &AppState) -> Result<(), ApiError> {
        if !self.tabs.is_empty() { remove(state, &self.ids()).await?; }
        Ok(())
    }
}

async fn remove(state: &AppState, tabs: &[Uuid]) -> Result<(), ApiError> {
    sqlx::query("DELETE FROM chat_desktop_screen_sessions WHERE id=ANY($1) AND control_binding IS NULL")
        .bind(tabs).execute(&state.pool).await?;
    Ok(())
}
