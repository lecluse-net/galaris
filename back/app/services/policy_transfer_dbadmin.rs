//! Move historical Service/tool policies and authorization evidence together.

use std::collections::{BTreeMap, BTreeSet};

use galaris_database::{Connection, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::{native_action::sql_diagnostic, native_data::Catalogue};
use serde_json::json;

const KEY: &str = "app.services.galaris_function_policies";
type Tx<'a> = Transaction<'a, Postgres>;
type Routes = BTreeMap<String, BTreeMap<String, Vec<String>>>;

const PREPARE_CONNECTIONS: &str = include_str!("policy_transfer_connections.sql");
const MOVE_SERVICE_POLICIES: &str = include_str!("policy_transfer_service.sql");
const MOVE_CONNECTION_POLICIES: &str = include_str!("policy_transfer_local.sql");

fn routes() -> Result<Routes, String> {
    let routes: Routes = serde_json::from_str(include_str!("policy_transfer_catalog.json"))
        .map_err(|error| format!("invalid compiled Service policy routes: {error}"))?;
    if routes.len() != 2 || !routes.contains_key("galaris") || !routes.contains_key("conversation") {
        return Err("invalid compiled Service policy origins".into());
    }
    for (origin, recipients) in &routes {
        let mut names = BTreeSet::new();
        for (destination, tools) in recipients {
            if origin == destination || tools.is_empty()
                || !tools.iter().all(|tool| !tool.is_empty() && names.insert(tool))
            {
                return Err("ambiguous compiled Service policy routes".into());
            }
        }
    }
    Ok(routes)
}

pub(super) async fn move_function_policies(
    tx: &mut Tx<'_>, database: &Settings, origin: i32, recipient: i32,
    description: &str, names: &[String],
) -> Result<(), String> {
    query(PREPARE_CONNECTIONS).bind(origin).bind(recipient).bind(names)
        .execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "prepare inactive policy destinations", &error))?;
    for (reference, sql) in [("service_id", MOVE_SERVICE_POLICIES), ("connection_id", MOVE_CONNECTION_POLICIES)] {
        let conflict: bool = query_scalar(sql).bind(origin).bind(recipient).bind(names)
            .fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "transfer historical tool policies", &error))?;
        if conflict {
            return Err(format!("Conflicting {reference} function policies between {description}"));
        }
    }
    Ok(())
}

pub(super) async fn rebind_action_history(
    tx: &mut Tx<'_>, database: &Settings, origin: i32, origin_connections: &[i32], targets: &BTreeMap<&str, i32>,
) -> Result<(), String> {
    if targets.is_empty() {
        return Ok(());
    }
    let names = targets.keys().copied().collect::<Vec<_>>();
    // Lock evidence until commit without loading encrypted arguments, receipts or previews.
    // An expired authorization can move as history, but an open one cannot be re-targeted.
    let open: Option<String> = query_scalar("
        WITH history AS MATERIALIZED (
            SELECT capability_name, status, expires_at FROM public.service_action_authorizations
            WHERE (service_id = $1 OR connection_id = ANY($3::int[]))
              AND capability_kind = 'tool' AND capability_name = ANY($2::text[])
            ORDER BY id FOR UPDATE
        )
        SELECT capability_name FROM history WHERE status = 'executing' OR (
            status IN ('pending', 'approved') AND (expires_at IS NULL OR expires_at > clock_timestamp())
        ) LIMIT 1")
        .bind(origin).bind(&names).bind(origin_connections).fetch_optional(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "lock historical tool authorization records", &error))?;
    if let Some(name) = open {
        return Err(format!("Cannot move {name}: an action authorization is still in progress"));
    }
    // One routing table per old Service keeps the history scans independent of the number
    // of destination Services. The original Service owns the authorization until commit.
    let routing = json!(targets);
    query("
        WITH targets AS (SELECT key AS name, value::integer AS id FROM jsonb_each_text($2))
        INSERT INTO public.connections (service_id, agent_id, active, singleton_key)
        SELECT DISTINCT target.id, old.agent_id, false, 0
        FROM public.service_action_authorizations old
        JOIN targets target ON target.name = old.capability_name
        WHERE (old.service_id = $1 OR old.connection_id = ANY($3::int[])) AND old.capability_kind = 'tool'
          AND NOT EXISTS (
            SELECT 1 FROM public.connections recipient
            WHERE recipient.service_id = target.id AND recipient.agent_id = old.agent_id AND recipient.singleton_key = 0
          )
        ORDER BY 1, 2
        ON CONFLICT (service_id, agent_id, singleton_key) DO NOTHING")
        .bind(origin).bind(&routing).bind(origin_connections).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "prepare inactive authorization history destinations", &error))?;
    query("
        WITH targets AS (SELECT key AS name, value::integer AS id FROM jsonb_each_text($2))
        UPDATE public.service_action_authorizations old
        SET service_id = target.id, connection_id = recipient.id
        FROM targets target JOIN public.connections recipient
            ON recipient.service_id = target.id AND recipient.singleton_key = 0
        WHERE (old.service_id = $1 OR old.connection_id = ANY($3::int[])) AND old.capability_kind = 'tool'
          AND old.capability_name = target.name AND recipient.agent_id = old.agent_id")
        .bind(origin).bind(&routing).bind(origin_connections).execute(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "move authorization history without changing decisions", &error))?;
    Ok(())
}

async fn transfer(tx: &mut Tx<'_>, database: &Settings) -> Result<(), String> {
    let routes = routes()?;
    let codes = routes.keys().chain(routes.values().flat_map(|destinations| destinations.keys()))
        .cloned().collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>();
    // Share the ordinary Service-write lock and take it in stable identity order.
    let services = query("SELECT id, code FROM public.services WHERE code = ANY($1::text[]) ORDER BY id FOR UPDATE")
        .bind(&codes).fetch_all(&mut **tx).await
        .map_err(|error| sql_diagnostic(database, "lock Services in historical tool policy transfers", &error))?;
    let ids: BTreeMap<String, i32> = services.iter()
        .map(|row| Ok((row.try_get("code")?, row.try_get("id")?)))
        .collect::<Result<_, _>>()
        .map_err(|error| sql_diagnostic(database, "read Service identities for tool policy transfer", &error))?;
    for source in ["galaris", "conversation"] {
        let Some(&origin) = ids.get(source) else { continue; };
        let mut targets = BTreeMap::new();
        for (destination, names) in &routes[source] {
            let Some(&recipient) = ids.get(destination) else { continue; };
            let description = format!("{source} and {destination}");
            move_function_policies(tx, database, origin, recipient, &description, names).await?;
            targets.extend(names.iter().map(|name| (name.as_str(), recipient)));
        }
        rebind_action_history(tx, database, origin, &[], &targets).await?;
    }
    Ok(())
}

pub(super) fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_reconciler("app.services.policy_transfer", KEY, &["app.services.mandatory.connections"], true, async |ctx| {
        let database = ctx.database;
        let mut connection = database.connect_for_write("galaris-dbadmin").await?;
        let mut tx = connection.begin().await
            .map_err(|error| sql_diagnostic(database, "begin historical tool policy transfer", &error))?;
        match transfer(&mut tx, database).await {
            Ok(()) => tx.commit().await.map_err(|error| sql_diagnostic(database, "commit historical tool policies", &error)),
            Err(error) => match tx.rollback().await {
                Ok(()) => Err(error),
                Err(rollback) => Err(format!("{error}\n{}", sql_diagnostic(database, "rollback historical tool policies", &rollback))),
            },
        }
    })
}
