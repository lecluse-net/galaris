//! Administration of the installed subset only. No raw resources or arbitrary
//! handler names are accepted or exposed through the event API.
use super::{queue::{Trace, View, Window}, *};
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::Deserialize;

pub(in crate::app::dream) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/dream/events", get(catalog).put(publish))
        .route("/api/dream/events/simulate", post(simulate))
        .route("/api/dream/events/rules/{key}/suspend", post(suspend))
        .route("/api/dream/events/rules/{key}/resume", post(resume))
        .route("/api/dream/events/deliveries", get(history))
        .route("/api/dream/events/trace", get(trace))
        .route("/api/dream/events/diagnostics", get(diagnostics))
        .route("/api/dream/events/deliveries/{id}/retry", post(retry))
}

type Response = Result<Json<Value>, ApiError>;
type Db = Transaction<'static, Postgres>;

async fn authorize_admin(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    edit: bool,
) -> Result<Db, ApiError> {
    let mut tx = state.pool.begin().await?;
    let required: &[&str] = if edit {
        &["AGENT_MANAGE_ALL", "DREAM_CONFIG_ACCESS", "DREAM_EDIT"]
    } else {
        &["AGENT_MANAGE_ALL", "DREAM_CONFIG_ACCESS"]
    };
    let grants = actor
        .lock_grants(&mut tx, headers, &["DREAM_ACCESS"], required)
        .await?;
    if !required.iter().all(|code| grants.contains(*code)) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Dream administration required",
        ));
    }
    Ok(tx)
}

async fn catalog(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Extension(engine): Extension<Engine>,
) -> Response {
    authorize_admin(&state, &actor, &headers, false)
        .await?
        .commit()
        .await?;
    // The status query already checks the latest revision. Only a missed
    // notification, an expired lease or a pending acknowledgement needs a refresh.
    let mut snapshot = engine.snapshot();
    let mut propagation = propagation::status(&state.pool, snapshot.registry.revision as i32).await?;
    if propagation.state != "active" || !engine.current() {
        engine.refresh(&state.pool).await?;
        snapshot = engine.snapshot();
        propagation = propagation::status(&state.pool, snapshot.registry.revision as i32).await?;
    }
    let slot = *engine.0.slot.lock().expect("Dream slot");
    let types = event_types();
    let counts = snapshot.observed.lock().expect("event observations");
    let mut observations = vec![];
    for (index, rule) in snapshot.registry.rules().iter().enumerate() {
        if rule.enabled && rule.observe_only {
            for action in &rule.actions {
                let count = counts.get(&(index, action.clone())).copied().unwrap_or(0);
                observations.push(json!({"rule":rule.key,"action":action,"count":count}));
            }
        }
    }
    drop(counts);
    Ok(Json(json!({"registry":snapshot.registry, "propagation":propagation, "slot_available":slot,
        "types":types, "unavailable": unavailable(), "observations":observations,
        "direct":engine.direct_metrics()})))
}

// Informational inventory only. These names never participate in validation
// or routing. The HTTP probe reconciles both sets against the full catalogue.
fn unavailable() -> &'static Value {
    static INVENTORY: OnceLock<Value> = OnceLock::new();
    INVENTORY.get_or_init(|| {
        serde_json::from_str(include_str!("unavailable.json")).expect("event inventory")
    })
}

fn event_types() -> &'static [Value] {
    static TYPES: OnceLock<Vec<Value>> = OnceLock::new();
    TYPES.get_or_init(|| SOURCES
        .iter()
        .map(|(event, sources)| (*event, sources.to_vec()))
        .chain(Fact::ALL.iter().map(|fact| (fact.name(), vec![fact.source()])))
        .map(|(event, sources)| {
            let options: Vec<_> = [Level::Immediate, Level::High, Level::Normal, Level::Low]
                .into_iter()
                .filter_map(|level| {
                    let rule = Rule {
                        key: String::new(),
                        level,
                        event: event.to_string(),
                        enabled: true,
                        observe_only: false,
                        source: None,
                        connection_id: (event == MAIL).then_some(1),
                        actions: vec![],
                    };
                    let actions = [WAKE, FILES, MONITOR]
                        .into_iter()
                        .chain(pdf_insights::ACTIONS)
                        .filter(|a| compatible(&rule, a))
                        .collect::<Vec<_>>();
                    (!actions.is_empty()).then(|| json!({"level":level, "actions":actions}))
                })
                .collect();
            let mut item = json!({"event":event,"sources":sources,"options":options});
            if event == GAINED {
                item["conditions"] = json!([{"actions":pdf_insights::ACTIONS,
                    "recipient_kind":"user","media_type":"application/pdf"}]);
            }
            if event == MAIL {
                item["required_filters"] = json!(["connection_id"]);
            }
            if sources.contains(&INDEX) {
                item["optional_filters"] = json!(["connection_id"]);
            }
            item
        })
        .collect())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    revision: i32,
    rules: Vec<Rule>,
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

impl Update {
    fn validate(self) -> Result<Registry, ApiError> {
        Registry::compile(i64::from(self.revision), self.rules, compatible).map_err(invalid)
    }
}

type Publication = Result<(StatusCode, Json<Value>), ApiError>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    revision: i32,
}

async fn suspend(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Extension(engine): Extension<Engine>,
    Path(key): Path<String>,
    Json(input): Json<Revision>,
) -> Publication {
    let tx = authorize_admin(&state, &actor, &headers, true).await?;
    set_enabled(tx, &state.pool, &engine, input.revision, key, false, actor.user.id).await
}

async fn resume(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Extension(engine): Extension<Engine>,
    Path(key): Path<String>,
    Json(input): Json<Revision>,
) -> Publication {
    let tx = authorize_admin(&state, &actor, &headers, true).await?;
    set_enabled(tx, &state.pool, &engine, input.revision, key, true, actor.user.id).await
}

async fn publish(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Extension(engine): Extension<Engine>,
    Json(input): Json<Update>,
) -> Publication {
    let mut tx = authorize_admin(&state, &actor, &headers, true).await?;
    let revision = input.revision;
    let next = input.validate()?;
    check_revision(&mut tx, revision, false).await?;
    save(tx, &state.pool, &engine, next, actor.user.id).await
}

async fn check_revision(
    tx: &mut Db,
    expected: i32,
    read_rules: bool,
) -> Result<Vec<Rule>, ApiError> {
    propagation::locked_revision(tx, expected, read_rules)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "Event rules changed"))
}

async fn set_enabled(
    mut tx: Db,
    pool: &PgPool,
    engine: &Engine,
    revision: i32,
    key: String,
    enabled: bool,
    user: i32,
) -> Publication {
    let mut rules = check_revision(&mut tx, revision, true).await?;
    let rule = rules.iter_mut().find(|r| r.key == key)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Unknown event rule"))?;
    if rule.enabled == enabled {
        tx.commit().await?;
        return confirmation(pool, engine, revision).await;
    }
    rule.enabled = enabled;
    let next = Update { revision, rules }.validate()?;
    save(tx, pool, engine, next, user).await
}

async fn save(tx: Db, pool: &PgPool, engine: &Engine, next: Registry, user: i32) -> Publication {
    let id = (next.revision as i32)
        .checked_add(1)
        .ok_or_else(|| invalid("Revision exhausted"))?;
    engine.publish_rules(tx, id, next, user).await?;
    confirmation(pool, engine, id).await
}

// The write has committed. A missing acknowledgement must not invite the
// caller to repeat it or imply that the revision is active everywhere.
async fn confirmation(pool: &PgPool, engine: &Engine, revision: i32) -> Publication {
    let confirm = async {
        engine.refresh(pool).await?;
        propagation::wait(pool, revision).await
    };
    let (code, propagation) = match tokio::time::timeout(std::time::Duration::from_secs(2), confirm).await {
        Ok(Ok(result)) => {
            let code = if result.state == "active" { StatusCode::OK } else { StatusCode::ACCEPTED };
            (code, json!(result))
        }
        _ => {
            tracing::warn!(revision, "Dream rule acknowledgement unavailable after publication");
            (StatusCode::ACCEPTED, json!({"state":"unknown"}))
        }
    };
    Ok((code, Json(json!({"revision":revision,"propagation":propagation}))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Simulation {
    draft: Update,
    event: String,
    source: String,
    media_type: Option<String>,
    recipient_kind: Option<String>,
    connection_id: Option<i32>,
}

async fn simulate(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Json(input): Json<Simulation>,
) -> Response {
    authorize_admin(&state, &actor, &headers, false)
        .await?
        .commit()
        .await?;
    let registry = input.draft.validate()?;
    if input.event == MAIL || index_event(&input.event) {
        if input.connection_id.is_none_or(|id| id <= 0) {
            return Err(invalid("A positive connection is required to simulate this event"));
        }
    } else if input.connection_id.is_some() {
        return Err(invalid("This event does not use a connection"));
    }
    if !SOURCES
        .iter()
        .any(|(kind, sources)| *kind == input.event && sources.contains(&input.source.as_str()))
        && !Fact::ALL.iter().any(|f| f.name() == input.event && f.source() == input.source)
    {
        return Err(invalid("Unsupported event source"));
    }
    let user = match input.recipient_kind.as_deref() {
        Some("user") | None => true,
        Some("agent") => false,
        _ => return Err(invalid("Unsupported recipient kind")),
    };
    let pdf = input.media_type.as_deref().is_some_and(pdf_insights::is_pdf);
    let actions = registry
        .routes(&input.event, &input.source)
        .filter(|(_, rule, _)| rule.connection_id.is_none() || rule.connection_id == input.connection_id)
        .filter(|(_, _, a)| (*a != FILES || user) && (!pdf_insights::is_action(a) || user && pdf))
        .map(|(_, r, a)| json!({"rule":r.key,"action":a,"level":r.level,"observe_only":r.observe_only}))
        .collect::<Vec<_>>();
    Ok(Json(json!({"actions":actions})))
}

#[derive(Deserialize)]
struct Page {
    page: Option<i64>,
    page_size: Option<i64>,
}

impl Page {
    fn bounds(&self) -> Result<Window, ApiError> {
        let size = self.page_size.unwrap_or(50);
        let number = self.page.unwrap_or(1);
        if number < 1 || ![10, 20, 50, 100, 500].contains(&size) {
            return Err(invalid("Invalid page"));
        }
        let offset = (number - 1)
            .checked_mul(size)
            .ok_or_else(|| invalid("Invalid offset"))?;
        Ok(Window { size, offset, number })
    }
}

async fn diagnostics(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Extension(engine): Extension<Engine>,
    Query(page): Query<Page>,
) -> Response {
    let mut tx = authorize_admin(&state, &actor, &headers, false).await?;
    let mut value = View::Diagnostics.read(&mut tx, page.bounds()?).await?;
    tx.commit().await?;
    value["duplicates_local"] = json!(engine.0.duplicates.load(Ordering::Relaxed));
    Ok(Json(value))
}

impl Trace {
    fn validate(&self) -> Result<(), ApiError> {
        // A key can be reused for a different event. A diagnostic row also
        // pins the source, action and original priority across rule revisions.
        let scope = match (self.receipt_id, self.occurrence_id, &self.rule_key, &self.event_type) {
            (Some(_), None, None, None) | (None, Some(_), None, None) => true,
            (None, None, Some(_), Some(_)) => true,
            (None, None, None, None) => self.errors_only,
            _ => false,
        };
        let branch = match (&self.source, &self.action, self.level) {
            (None, None, None) => true,
            (Some(_), Some(_), Some(level)) => self.rule_key.is_some() && level.priority().is_some(),
            _ => false,
        };
        let valid_names = [&self.rule_key, &self.event_type, &self.source, &self.action]
            .into_iter().flatten().all(|field| !field.is_empty() && field.len() <= 80);
        if !scope || !branch || !valid_names {
            return Err(invalid("Invalid delivery scope"));
        }
        Ok(())
    }
}

async fn trace(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(input): Query<Trace>,
) -> Response {
    let mut tx = authorize_admin(&state, &actor, &headers, false).await?;
    input.validate()?;
    let page = Page { page: input.page, page_size: input.page_size };
    let value = View::Trace(&input).read(&mut tx, page.bounds()?).await?;
    tx.commit().await?;
    Ok(Json(value))
}

async fn history(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Response {
    let mut tx = authorize_admin(&state, &actor, &headers, false).await?;
    let value = View::History.read(&mut tx, page.bounds()?).await?;
    tx.commit().await?;
    Ok(Json(value))
}

async fn retry(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Extension(engine): Extension<Engine>,
) -> Response {
    let tx = authorize_admin(&state, &actor, &headers, true).await?;
    if !queue::retry(tx, &engine, id).await? {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Delivery is not retryable",
        ));
    }
    Ok(Json(json!({"id":id,"status":"pending"})))
}
