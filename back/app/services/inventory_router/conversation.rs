use crate::core::authorize::ActorGrants as _;
use super::*;
use futures_util::{StreamExt, stream};
use sqlx::Row;

const EDIT: &[&str] = &["SERVICE_EDIT"];
const ACCOUNT: &[&str] = &[
    "CONNECTION_ACCESS",
    "CONNECTION_EDIT",
    "PERMISSION_ACCESS",
    "PERMISSION_DECIDE",
    "PERMISSION_REVOKE",
];
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

async fn load(db: &mut PgConnection, id: i32, edit: bool) -> Result<Service, ApiError> {
    let lock = if edit {
        capabilities::lock_service_policy_write(db, id).await?;
        " FOR UPDATE"
    } else {
        ""
    };
    sqlx::query_as::<_, Service>(sqlx::AssertSqlSafe(format!("SELECT {SUMMARY}, {FLAGS} FROM public.services WHERE id=$1{lock}")))
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or_else(missing)
}
fn names(policy: &Value, source: &str) -> BTreeSet<String> {
    policy[source]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}
fn render(
    service: &Service,
    channels: &[String],
    mut discovered: BTreeSet<String>,
    incomplete: bool,
    cursor: Option<i32>,
) -> Json<Value> {
    let editable = service.editable();
    let mut native = if editable {
        names(&service.conversation_tools, "native")
    } else {
        BTreeSet::new()
    };
    let external = if editable {
        names(&service.conversation_tools, "external")
    } else {
        BTreeSet::new()
    };
    let mut offered = native.clone();
    for (name, def) in service.native(channels) {
        if !editable || def.conversation {
            offered.insert(name.to_owned());
        }
        if !editable && service.default_enabled(def) {
            native.insert(name.to_owned());
        }
    }
    discovered.extend(external.iter().cloned());
    let mut tools = Vec::new();
    for (source, all, enabled) in [
        ("native", offered, native),
        ("external", discovered, external),
    ] {
        for name in all {
            tools.push(json!({"source":source,"name":name,"enabled":enabled.contains(&name)}));
        }
    }
    Json(json!({"tools":tools,"discovery_incomplete":incomplete,"next_connection_id":cursor}))
}

pub(super) async fn read_catalog(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    authorize::require_any(&state.pool, &actor, &headers, read::READ_PRIVILEGES).await?;
    let channels = read::current_channels(&state.pool).await?;
    let mut db = state.pool.acquire().await?;
    let service = load(&mut db, id, false).await?;
    Ok(render(
        &service,
        &channels,
        BTreeSet::new(),
        false,
        None,
    ))
}

#[derive(Deserialize)]
pub(super) struct Change {
    name: String,
    source: String,
    enabled: bool,
}
pub(super) async fn update(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(change): Json<Change>,
) -> Result<Json<Value>, ApiError> {
    actor.require_web_session(&headers)?;
    let mut tx = state.pool.begin().await?;
    actor.lock_grant(&mut tx, &headers, EDIT).await?;
    let enabled = change.enabled;
    if change.apply(&mut tx, id).await? {
        crate::core::store::commit(tx, &state.pool, &["services"]).await?;
    } else {
        tx.commit().await?;
    }
    Ok(Json(json!({"enabled":enabled})))
}

impl Change {
    async fn apply(self, db: &mut PgConnection, id: i32) -> Result<bool, ApiError> {
        let mut service = load(db, id, true).await?;
        let source = self.source.as_str();
        let supported = match source {
            "native" => service
                .native(&read::configured_channels(db).await?)
                .get(self.name.as_str())
                .is_some_and(|d| d.conversation),
            "external" => service.external,
            _ => {
                return Err(ApiError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Invalid tool source",
                ));
            }
        };
        if !service.editable()
            || self.name.is_empty()
            || self.name.contains('\0')
            || (self.enabled && !supported)
        {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid conversation tool",
            ));
        }
        let mut selected = names(&service.conversation_tools, source);
        if self.enabled {
            selected.insert(self.name);
        } else {
            selected.remove(&self.name);
        }
        let policy = service
            .conversation_tools
            .as_object_mut()
            .ok_or_else(ApiError::internal)?;
        let desired = (!selected.is_empty()).then(|| json!(selected));
        if policy.get(source) == desired.as_ref() {
            return Ok(false);
        }
        if let Some(value) = desired {
            policy.insert(source.into(), value);
        } else {
            policy.remove(source);
        }
        let changed = sqlx::query("UPDATE public.services SET conversation_tools=$2,updated_at=now() WHERE id=$1 AND conversation_tools IS DISTINCT FROM $2")
            .bind(id).bind(&service.conversation_tools).execute(db).await?;
        Ok(changed.rows_affected() != 0)
    }
}

#[derive(Deserialize)]
pub(super) struct Page {
    after_connection_id: Option<i32>,
}

#[derive(PartialEq, Eq)]
struct Sources {
    stamp: String,
    page: Vec<(Option<i32>, Option<Inventory>)>,
    cursor: Option<i32>,
}

async fn sources(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
    id: i32,
    after: Option<i32>,
) -> Result<(Service, Vec<String>, Sources), ApiError> {
    let mut tx = state.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ").await?;
    actor.lock_identity(&mut tx, headers).await?;
    let codes = [EDIT, ACCOUNT, &["AGENT_MANAGE_ALL"]].concat();
    let granted = authorize::granted_codes_in(&mut *tx, actor, &codes).await?;
    if !EDIT.iter().any(|code| granted.contains(*code)) {
        return Err(denied());
    }
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {SUMMARY}, {FLAGS}, md5(jsonb_build_array(mcp_config,connection_schema,global_params)::text) AS stamp
         FROM public.services WHERE id=$1"
    )))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(missing)?;
    let service = Service::from_row(&row)?;
    if !service.editable() {
        return Err(denied());
    }
    let channels = read::configured_channels(&mut tx).await?;
    let stamp = row.try_get("stamp")?;
    let mut page = Vec::new();
    let mut cursor = None;
    if service.external {
        if after.is_none() {
            page.push((
                None,
                diagnostics::prepare(&mut tx, state, id, None, Default::default()).await?,
            ));
        }
        if ACCOUNT.iter().any(|code| granted.contains(*code)) {
            let global = granted.contains("AGENT_MANAGE_ALL");
            let rows = sqlx::query_as::<_, (i32, i32)>(
                "SELECT c.id,c.agent_id FROM public.connections c
                JOIN public.agents a ON c.agent_id=a.id AND a.deleted_at IS NULL
                WHERE c.service_id=$1 AND c.active AND c.id>$2 AND (a.user_id=$3 OR $4)
                ORDER BY c.id LIMIT 5",
            )
            .bind(id)
            .bind(after.unwrap_or_default())
            .bind(actor.user.id)
            .bind(global)
            .fetch_all(&mut *tx)
            .await?;
            if rows.len() > 4 {
                cursor = Some(rows[3].0)
            }
            let accounts = rows.into_iter().take(4).map(|(connection, agent_id)| Metadata {
                    id: connection,
                    agent_id,
                    active: true,
                    managed: true,
                    service_id: id,
                }).collect::<Vec<_>>();
            let mut inventories = diagnostics::saved_many(&mut tx, state, &accounts).await?;
            for account in accounts {
                page.push((Some(account.id), inventories.remove(&account.id)));
            }
        }
    }
    tx.commit().await?;
    Ok((
        service,
        channels,
        Sources {
            stamp,
            page,
            cursor,
        },
    ))
}

async fn collect(pool: &sqlx::PgPool, target: &Option<Inventory>) -> (BTreeSet<String>, bool) {
    let Some(target) = target else {
        return (BTreeSet::new(), true);
    };
    let Ok(_slot) = SLOTS.acquire().await else {
        return (BTreeSet::new(), true);
    };
    let Some(rows) = target.list(pool, false).await else {
        return (BTreeSet::new(), true);
    };
    let mut names = BTreeSet::new();
    let mut incomplete = false;
    for (_, name, _) in rows {
        if !target.safe_metadata(&name) {
            incomplete = true;
        } else {
            names.insert(name);
        }
    }
    (names, incomplete)
}

pub(super) async fn discover(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Query(page): Query<Page>,
) -> Result<Json<Value>, ApiError> {
    actor.require_web_session(&headers)?;
    let after = page.after_connection_id;
    if after.is_some_and(|id| id < 1) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid cursor",
        ));
    }
    let (_, _, before) = sources(&state, &actor, &headers, id, after).await?;
    let requests = before
        .page
        .iter()
        .map(|(_, target)| collect(&state.pool, target))
        .collect::<Vec<_>>();
    let results = stream::iter(requests).buffered(4).collect::<Vec<_>>().await;
    let (service, channels, current) = sources(&state, &actor, &headers, id, after).await?;
    if before.stamp != current.stamp {
        return Ok(render(&service, &channels, BTreeSet::new(), true, None));
    }
    let mut all = BTreeSet::new();
    let mut incomplete = before != current;
    for (i, (names, partial)) in results.into_iter().enumerate() {
        if !current.page.contains(&before.page[i]) {
            continue;
        }
        if i == 0 && after.is_none() && before.page.len() > 1 && names.is_empty() {
            continue;
        }
        all.extend(names);
        incomplete |= partial;
    }
    Ok(render(&service, &channels, all, incomplete, current.cursor))
}
