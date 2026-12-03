//! Retire the historical Conversation Service without changing Chat identities.

use std::collections::{BTreeMap, BTreeSet};

use galaris_database::{Connection, Error, Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::{native_action::sql_diagnostic, native_data::Catalogue};

use crate::policy_transfer_dbadmin::{move_function_policies, rebind_action_history};
use crate::retirement_guard::{ReferenceGuards, require_plain};
use crate::tool_rename_dbadmin::{ConversationMergeNames, conversation_merge_names};

const KEY: &str = "app.services.merge_conversation_into_chat";
type Tx<'a> = Transaction<'a, Postgres>;

pub(super) fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register_reconciler(
        "app.services.conversation_merge", KEY,
        &["app.services.galaris_function_policies", "app.services.merge_builtin_services"], true,
        async |ctx| {
            let names = conversation_merge_names()?;
            let db = ctx.database;
            let mut connection = db.connect_for_write("galaris-dbadmin").await?;
            let mut tx = connection.begin().await
                .map_err(|error| sql_diagnostic(db, "begin Conversation merge", &error))?;
            match merge(&mut tx, db, names).await {
                Ok(()) => tx.commit().await.map_err(|error| sql_diagnostic(db, "commit Conversation merge", &error)),
                Err(error) => match tx.rollback().await {
                    Ok(()) => Err(error),
                    Err(rollback) => Err(format!("{error}\n{}", sql_diagnostic(db, "rollback Conversation merge", &rollback))),
                },
            }
        },
    )
}

#[derive(Clone, Copy)]
struct Account {
    id: i32,
    active: bool,
}

async fn merge(tx: &mut Tx<'_>, db: &Settings, names: &ConversationMergeNames) -> Result<(), String> {
    let diagnostic = |stage, error: Error| sql_diagnostic(db, stage, &error);
    let services: BTreeMap<String, i32> = query("SELECT id, code FROM public.services
        WHERE code IN ('chat', 'conversation', 'platform_admin', 'voice') ORDER BY id FOR UPDATE")
        .fetch_all(&mut **tx).await.and_then(|rows| rows.into_iter()
            .map(|row| Ok((row.try_get("code")?, row.try_get("id")?))).collect())
        .map_err(|error| diagnostic("lock Conversation Service identities", error))?;
    let Some(&source) = services.get("conversation") else { return Ok(()); };
    if services.contains_key("platform_admin") || services.contains_key("voice") {
        return Err("Cannot merge Conversation before the Administration and Voice transfers have completed".into());
    }
    let &chat = services.get("chat").ok_or("Cannot merge Conversation without the Chat Service")?;
    require_plain(tx, db, source, "conversation").await?;

    let connections = query("SELECT id, agent_id, service_id, active, singleton_key FROM public.connections
        WHERE service_id IN ($1, $2) ORDER BY id FOR UPDATE")
        .bind(source).bind(chat).fetch_all(&mut **tx).await
        .map_err(|error| diagnostic("lock Conversation and Chat connections", error))?;
    let mut targets = BTreeMap::new();
    let mut origins = BTreeMap::new();
    let mut origins_by_id = BTreeMap::<i32, (i32, Account)>::new();
    for row in connections {
        let decode = |error| diagnostic("read Conversation and Chat connection identities", error);
        if row.try_get::<Option<i32>, _>("singleton_key").map_err(decode)? != Some(0) {
            return Err("Cannot merge Conversation: more than one connection slot may apply to an agent".into());
        }
        let agent: i32 = row.try_get("agent_id").map_err(decode)?;
        let account = Account { id: row.try_get("id").map_err(decode)?, active: row.try_get("active").map_err(decode)? };
        if row.try_get::<i32, _>("service_id").map_err(decode)? == source {
            origins_by_id.insert(account.id, (agent, account));
            origins.insert(agent, account);
        } else {
            targets.insert(agent, account);
        }
    }
    let origin_ids = origins_by_id.keys().copied().collect::<Vec<_>>();
    // The locked parents prevent new foreign key references during retirement.
    ReferenceGuards::load(tx, db).await?.require_no_dependents(tx, db, "conversation", source, &origin_ids).await?;

    let agents = targets.keys().chain(origins.keys()).copied().collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>();
    let live: BTreeSet<i32> = query_scalar("SELECT id FROM public.agents WHERE id = ANY($1::int[]) AND deleted_at IS NULL")
        .bind(&agents).fetch_all(&mut **tx).await
        .map_err(|error| diagnostic("identify non-archived Conversation and Chat agents", error))?
        .into_iter().collect();
    let previously_disabled: BTreeSet<i32> = targets.iter().filter(|(_, row)| !row.active).map(|(&agent, _)| agent)
        .chain(origins.keys().filter(|agent| !targets.contains_key(*agent)).copied()).collect();
    for (&agent, origin) in &origins {
        if let std::collections::btree_map::Entry::Vacant(slot) = targets.entry(agent) {
            let active = origin.active && live.contains(&agent);
            let id = query_scalar("INSERT INTO public.connections (service_id, agent_id, active, singleton_key)
                VALUES ($1, $2, $3, 0) RETURNING id")
                .bind(chat).bind(agent).bind(active).fetch_one(&mut **tx).await
                .map_err(|error| diagnostic("create missing Chat connection", error))?;
            slot.insert(Account { id, active });
        }
    }

    let ids = origin_ids.iter().copied().chain(targets.values().map(|row| row.id)).collect::<Vec<_>>();
    let parameters = query("SELECT id, connection_id, param_name, param_value FROM public.connection_params
        WHERE connection_id = ANY($1::int[]) ORDER BY id FOR UPDATE")
        .bind(&ids).fetch_all(&mut **tx).await
        .map_err(|error| diagnostic("lock historical connection parameters", error))?;
    let params: BTreeMap<(i32, String), (i32, Option<String>)> = parameters.into_iter()
        .map(|row| Ok(((row.try_get("connection_id")?, row.try_get("param_name")?),
            (row.try_get("id")?, row.try_get("param_value")?))))
        .collect::<Result<_, Error>>().map_err(|error| diagnostic("read historical connection parameters", error))?;
    for ((connection, name), (param, stored)) in &params {
        let Some((agent, origin)) = origins_by_id.get(connection) else { continue; };
        if name != &names.voice_auto_answer_param {
            return Err("Cannot merge Conversation: a connection parameter requires an explicit destination".into());
        }
        let target = targets[agent].id;
        let value = if origin.active || !live.contains(agent) { stored.as_deref() } else { Some("false") };
        if let Some((_, current)) = params.get(&(target, name.clone())) {
            if current.as_deref() != value {
                return Err("Cannot merge Conversation: conflicting automatic voice answer settings".into());
            }
        } else {
            query("UPDATE public.connection_params SET connection_id = $1, param_value = $2 WHERE id = $3")
                .bind(target).bind(value).bind(param).execute(&mut **tx).await
                .map_err(|error| diagnostic("move automatic voice answer setting", error))?;
        }
    }

    let seed = previously_disabled.iter().map(|agent| targets[agent].id).collect::<Vec<_>>();
    query("INSERT INTO public.connection_params (connection_id, param_name, param_value)
        SELECT id, $2, 'false' FROM unnest($1::int[]) AS candidate(id)
        ON CONFLICT (connection_id, param_name) DO NOTHING")
        .bind(&seed).bind(&names.chat_channel_param).execute(&mut **tx).await
        .map_err(|error| diagnostic("preserve explicit Chat transport settings", error))?;
    let enable = targets.iter().filter(|(agent, row)| !row.active && live.contains(*agent))
        .map(|(_, row)| row.id).collect::<Vec<_>>();
    query("UPDATE public.connections SET active = true WHERE id = ANY($1::int[])")
        .bind(&enable).execute(&mut **tx).await
        .map_err(|error| diagnostic("activate Chat connections for non-archived agents", error))?;

    let tools = &names.legacy_tools;
    move_function_policies(tx, db, source, chat, "Conversation and Chat", tools).await?;
    rebind_action_history(tx, db, source, &origin_ids, &tools.iter().map(|name| (name.as_str(), chat)).collect()).await?;
    let blocked = targets.iter().filter(|(agent, _)| live.contains(*agent)
            && origins.get(*agent).is_none_or(|origin| !origin.active))
        .map(|(_, row)| row.id).collect::<Vec<_>>();
    query("DELETE FROM public.connection_function_state WHERE connection_id = ANY($1::int[])
        AND capability_kind = 'tool' AND function_name = ANY($2::text[])")
        .bind(&blocked).bind(tools).execute(&mut **tx).await
        .map_err(|error| diagnostic("clear transferred tool policies for previously unreachable agents", error))?;
    query("INSERT INTO public.connection_function_state (connection_id, function_name, enabled, state, capability_kind)
        SELECT id, name, false, 'disabled', 'tool' FROM unnest($1::int[]) AS account(id)
        CROSS JOIN unnest($2::text[]) AS tool(name)")
        .bind(&blocked).bind(tools).execute(&mut **tx).await
        .map_err(|error| diagnostic("keep previously unreachable Conversation tools disabled", error))?;

    let unknown: Option<String> = query_scalar("SELECT CASE
        WHEN EXISTS (SELECT 1 FROM public.service_function_state WHERE service_id = $1) THEN 'global function policy'
        WHEN EXISTS (SELECT 1 FROM public.connection_function_state WHERE connection_id = ANY($2::int[])) THEN 'local function policy'
        WHEN EXISTS (SELECT 1 FROM public.service_action_authorizations WHERE service_id = $1 OR connection_id = ANY($2::int[]))
            THEN 'action authorization' END")
        .bind(source).bind(&origin_ids).fetch_one(&mut **tx).await
        .map_err(|error| diagnostic("verify no unrecognized Conversation policy or authorization would be lost", error))?;
    if let Some(kind) = unknown {
        return Err(format!("Cannot merge Conversation: an unknown {kind} would be lost"));
    }
    query("DELETE FROM public.connections WHERE id = ANY($1::int[])")
        .bind(&origin_ids).execute(&mut **tx).await
        .map_err(|error| diagnostic("retire migrated Conversation connections", error))?;
    query("DELETE FROM public.services WHERE id = $1").bind(source).execute(&mut **tx).await
        .map_err(|error| diagnostic("retire migrated Conversation Service", error))?;
    Ok(())
}
