//! Agent-facing Process catalogue. Only the canonical definition can grant a
//! read. A workflow ID, catalogue hit or previous receipt is never authority.
use super::run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG};
use crate::{
    app::{harness::contracts::InferenceError, services::native_capabilities::resource_owners},
    core::editorial::redact_secrets,
};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::fmt::Write;

pub(crate) mod attachments;
pub(crate) mod provenance;
pub(crate) mod runs;

type Tx<'a> = Transaction<'a, Postgres>;

fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

/// Personal access is already handled by the ownership and sharing predicates.
/// Keep the distinction between no delegation and a one-person team.
async fn delegation(tx: &mut Tx<'_>, agent: i32) -> Result<Option<Vec<i32>>, InferenceError> {
    let scope = resource_owners(tx, agent, "process").await?;
    if scope.as_deref() != Some(&[agent][..]) {
        return Ok(scope);
    }
    let team:bool=sqlx::query_scalar(
        "SELECT count(*)=1 AND coalesce(bool_and(p.param_value='team'),false)
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         LEFT JOIN public.connection_params p ON p.connection_id=c.id AND p.param_name='services.management_scope'
         WHERE c.agent_id=$1 AND c.active AND s.code='process'"
    ).bind(agent).fetch_one(&mut **tx).await.map_err(storage)?;
    Ok(if team { scope } else { Some(Vec::new()) })
}

/// Lock both sides of any live group access and the exact grants before
/// rechecking visibility. Revocation then waits for this read to finish.
async fn lock_sharing(
    tx: &mut Tx<'_>,
    agent: i32,
    definitions: &[i32],
) -> Result<(), InferenceError> {
    if definitions.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "WITH selected AS MATERIALIZED (
            SELECT d.agent_id,d.owner_user_id,d.share_id FROM public.process_definitions d
            WHERE d.id=ANY($1) ORDER BY d.id FOR SHARE OF d
         ), configs AS MATERIALIZED (
            SELECT id FROM public.share_configs WHERE id IN (SELECT share_id FROM selected)
            ORDER BY id FOR SHARE
         ), groups AS MATERIALIZED (
            SELECT t.id FROM public.agent_groups t JOIN public.agent_teams a ON a.team_id=t.id
            WHERE a.agent_id=$2 AND t.deleted_at IS NULL ORDER BY t.id FOR SHARE OF t,a
         )
         SELECT
           (SELECT count(*) FROM (SELECT id FROM public.agents WHERE id IN (SELECT agent_id FROM selected) FOR SHARE) owners),
           (SELECT count(*) FROM (SELECT id FROM public.users WHERE id IN (SELECT owner_user_id FROM selected) FOR SHARE) owners),
           (SELECT count(*) FROM (SELECT id FROM public.share_grants WHERE share_id IN (SELECT id FROM configs)
               AND (agent_id=$2 OR team_id IN (SELECT id FROM groups)) FOR SHARE) grants),
           (SELECT count(*) FROM (SELECT team_id FROM public.agent_teams WHERE team_id IN (SELECT id FROM groups)
               AND agent_id IN (SELECT agent_id FROM selected) FOR SHARE) peers),
           (SELECT count(*) FROM (SELECT team_id FROM public.team_users WHERE team_id IN (SELECT id FROM groups)
               AND user_id IN (SELECT owner_user_id FROM selected) FOR SHARE) peers),
           (SELECT count(*) FROM configs)"
    ).bind(definitions).bind(agent).execute(&mut **tx).await.map_err(storage)?;
    Ok(())
}

pub(crate) async fn fetch(
    tx: &mut Tx<'_>,
    agent: i32,
    key: &str,
    native: bool,
) -> Result<Value, InferenceError> {
    let mut rows = definitions(tx, agent, Some(key), native, "", 0, 2).await?;
    if rows.len() != 1 {
        return Err(InferenceError::Forbidden);
    }
    let mut definition = rows.pop().ok_or(InferenceError::Forbidden)?;
    if let Some(xml) = definition.xml.take() {
        let compiled =
            tokio::task::spawn_blocking(move || super::definition_detail::compiled(&xml))
                .await
                .map_err(|_| InferenceError::Storage)?;
        if let Some(detail) = compiled {
            launch_schema(&mut definition.metadata, &detail["graph"]);
        }
    }
    Ok(definition.metadata)
}

pub(crate) async fn matching(
    tx: &mut Tx<'_>,
    agent: i32,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Value>, InferenceError> {
    let rows = definitions(
        tx,
        agent,
        None,
        false,
        query.trim(),
        offset.max(0),
        limit.clamp(1, 501),
    )
    .await?;
    Ok(rows.into_iter().map(|d| d.metadata).collect())
}

#[derive(sqlx::FromRow)]
struct Definition {
    id: i32,
    xml: Option<String>,
    metadata: Value,
}

async fn definitions(
    tx: &mut Tx<'_>,
    agent: i32,
    key: Option<&str>,
    native: bool,
    query: &str,
    offset: i64,
    limit: i64,
) -> Result<Vec<Definition>, InferenceError> {
    let delegated = delegation(tx, agent).await?;
    // Resolving an engine ID always requires assignment or ordinary read
    // permission. Only a native code or catalogue can use administration.
    let sql=format!("{PRINCIPALS}
        SELECT d.id,CASE WHEN $1::text IS NOT NULL AND d.code IS NOT NULL THEN d.bpmn_xml END AS xml,
            jsonb_build_object('workflow_id',d.engine_process_id,'definition_id',d.id,'native_code',d.code,
                'label',d.label,'description',d.description,'service_id',d.service_id,
                'service_code',CASE WHEN s.code IN ('galaris','fake','n8n') THEN s.code ELSE '' END,
                'created_at',d.created_at,'updated_at',d.updated_at)
            || CASE WHEN d.code IS NOT NULL AND $1 IS NOT NULL THEN
                jsonb_build_object('id',d.id,'code',d.code,'title',d.label,'revision',d.revision,'archived',d.archived)
               ELSE '{{}}'::jsonb END AS metadata
        FROM public.process_definitions d JOIN public.services s ON s.id=d.service_id {SHARE_CONFIG}
        WHERE d.deleted_at IS NULL AND (NOT d.archived OR $6)
            AND NOT starts_with(d.engine_process_id,'agent_admin:')
            AND ((d.code IS NULL AND d.agent_id=$4) OR
                (d.code IS NOT NULL AND d.bpmn_xml IS NOT NULL AND ({NATIVE_ACL}
                 OR (($6 OR $1 IS NULL) AND ($7::int[] IS NULL OR d.agent_id=ANY($7))))))
            AND ($1 IS NULL OR CASE WHEN $6 THEN d.code ELSE d.engine_process_id END=$1)
            AND ($8::text='' OR strpos(lower(d.engine_process_id),lower($8))>0
                OR strpos(lower(d.label),lower($8))>0 OR strpos(lower(d.description),lower($8))>0)
        ORDER BY d.label,d.engine_process_id,d.id OFFSET $9 LIMIT $10 FOR SHARE OF d,s");
    let select = || {
        sqlx::query_as::<_, Definition>(&sql)
            .bind(key)
            .bind(None::<i32>)
            .bind(false)
            .bind(agent)
            .bind(false)
            .bind(native)
            .bind(delegated.as_deref())
            .bind(query)
            .bind(offset)
            .bind(limit)
    };
    let mut rows = select().fetch_all(&mut **tx).await.map_err(storage)?;
    if rows.iter().any(|d| d.metadata["native_code"].is_string()) {
        let ids: Vec<_> = rows.iter().map(|d| d.id).collect();
        lock_sharing(tx, agent, &ids).await?;
        rows = select().fetch_all(&mut **tx).await.map_err(storage)?;
        if rows.iter().map(|d| d.id).ne(ids) {
            return Err(InferenceError::Forbidden);
        }
    }
    for d in &mut rows {
        let code = d.metadata["native_code"].as_str();
        let name = code
            .or_else(|| d.metadata["workflow_id"].as_str())
            .ok_or(InferenceError::Storage)?;
        d.metadata["resource_uri"] = json!(uri(name, code.is_some()));
        for field in ["title", "label", "description"] {
            if let Some(value) = d.metadata[field].as_str() {
                d.metadata[field] = json!(safe(value));
            }
        }
    }
    Ok(rows)
}

fn uri(key: &str, native: bool) -> String {
    let mut uri = String::from(if native {
        "galaris://processes/"
    } else {
        "galaris://process/"
    });
    for b in key.bytes() {
        if b.is_ascii_alphanumeric()
            || b"-._~".contains(&b)
            || (!native && b"!$&'()*+,;=@:".contains(&b))
        {
            uri.push(char::from(b));
        } else {
            write!(uri, "%{b:02X}").expect("writing to a String");
        }
    }
    uri
}

fn safe(text: &str) -> String {
    redact_secrets(text).unwrap_or_else(|| "[REDACTED]".into())
}

/// Only expose launch-facing structure. Compiled configuration, variable
/// defaults, fixed identities, source XML and imports stay in Process.
fn launch_schema(metadata: &mut Value, graph: &Value) {
    let Some(nodes) = graph["nodes"].as_array() else {
        return;
    };
    let mut activities = Vec::new();
    let mut starts = Vec::new();
    let mut inputs = Vec::<Value>::new();
    let mut outputs = Vec::<Value>::new();
    let mut roles = Vec::new();
    for node in nodes {
        let title = safe(node["title"].as_str().unwrap_or_default());
        let ports = match node["kind"].as_str() {
            Some("start") => {
                if node["start_event"].is_null() {
                    starts.push(json!({"id":node["id"],"title":title,"inputs":node["inputs"]}));
                }
                Some((&mut inputs, "inputs"))
            }
            Some("end") => Some((&mut outputs, "outputs")),
            _ => {
                activities.push(json!({"id":node["id"],"kind":node["kind"],"title":title,
                    "inputs":node["inputs"],"outputs":node["outputs"]}));
                None
            }
        };
        if let Some((names, port)) = ports {
            for name in node[port].as_array().into_iter().flatten() {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
    }
    for role in graph["actors"].as_array().into_iter().flatten() {
        if role["user_id"].is_null()
            && role["agent_id"].is_null()
            && nodes.iter().any(|node| {
                node["config"]["actor"] == role["id"]
                    && !matches!(
                        node["kind"].as_str(),
                        Some("tool_call" | "rest" | "program")
                    )
                    && !(node["kind"] == "if" && node["config"]["mode"] == "code")
            })
        {
            roles.push(json!({"id":role["id"],"name":safe(role["name"].as_str().unwrap_or_default()),"kind":role["kind"]}));
        }
    }
    metadata["schema_version"] = graph["schema_version"].clone();
    metadata["activities"] = Value::Array(activities);
    metadata["start_events"] = Value::Array(starts);
    metadata["roles_to_assign"] = Value::Array(roles);
    if graph["schema_version"] == "galaris.bpmn/v2" {
        let variables = graph["variables"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|field| {
                let mut variable =
                    json!({"name":field["name"],"type":field["type"],"nullable":field["nullable"]});
                for attr in ["label", "description", "mime_type"] {
                    if let Some(s) = field[attr].as_str() {
                        variable[attr] = json!(safe(s));
                    }
                }
                variable
            })
            .collect();
        metadata["variables"] = Value::Array(variables);
        metadata["inputs"] = Value::Array(inputs);
        metadata["outputs"] = Value::Array(outputs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{database, settings::Settings};
    use uuid::Uuid;

    #[test]
    fn process_directory_summary_omits_configuration_and_hidden_values() {
        let mut metadata = json!({});
        launch_schema(
            &mut metadata,
            &json!({
                "schema_version":"galaris.bpmn/v2",
                "variables":[{"name":"amount","type":"int","nullable":false,"default":{"value":"private-marker"}}],
                "nodes":[
                    {"id":"in","kind":"start","inputs":["amount"]},
                    {"id":"validate","kind":"human","title":"Review","inputs":["amount"],"outputs":[],
                        "config":{"actor":"reviewer","instructions":"private-marker"}},
                    {"id":"out","kind":"end","outputs":["amount"]}],
                "actors":[{"id":"reviewer","kind":"human","name":"Reviewer"}]
            }),
        );
        assert_eq!(metadata["inputs"], json!(["amount"]));
        assert_eq!(metadata["outputs"], json!(["amount"]));
        assert_eq!(metadata["roles_to_assign"][0]["id"], "reviewer");
        assert_eq!(metadata["activities"][0]["title"], "Review");
        assert!(!metadata.to_string().contains("private-marker"));
    }

    #[tokio::test]
    #[ignore = "requires synchronized disposable PostgreSQL"]
    async fn postgres_process_directory_definitions_recheck_grants_and_assignment()
    -> Result<(), Box<dyn std::error::Error>> {
        let settings = Settings::from_env()?;
        assert_eq!(settings.app_env, "test");
        assert_eq!(settings.database.name, "rust_test");
        let pool = database::pool(&settings.database);
        let mut tx = pool.begin().await?;
        let (owner, viewer, _, share) = runs::fixture(&mut tx).await?;
        let xml = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:private-marker">
           <process id="example" isExecutable="true">
            <startEvent id="start"/><endEvent id="end"/>
            <sequenceFlow id="link" sourceRef="start" targetRef="end"/>
           </process></definitions>"#;
        let code:String=sqlx::query_scalar(
            "UPDATE public.process_definitions SET bpmn_xml=$2,description='Token=private-marker',global_access=2
             WHERE share_id=$1 RETURNING code",
        ).bind(share).bind(xml).fetch_one(&mut *tx).await?;
        let granted = fetch(&mut tx, viewer, &code, true).await.unwrap();
        assert_eq!(
            granted["resource_uri"],
            format!("galaris://processes/{code}")
        );
        assert_eq!(granted["start_events"][0]["id"], "start");
        assert!(!granted.to_string().contains("private-marker"));
        let items = matching(&mut tx, viewer, &code, 0, 1).await.unwrap();
        assert_eq!(items[0]["native_code"], code);
        assert!(items[0].get("activities").is_none());
        sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1")
            .bind(share)
            .execute(&mut *tx)
            .await?;
        assert_eq!(
            fetch(&mut tx, viewer, &code, true).await,
            Err(InferenceError::Forbidden)
        );
        assert!(
            matching(&mut tx, viewer, &code, 0, 1)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(fetch(&mut tx, owner, &code, true).await.unwrap(), granted);

        let key = format!("external:50% {}", Uuid::new_v4());
        let inserted=sqlx::query(
            "WITH config AS (INSERT INTO public.share_configs(id,resource_kind)
                 VALUES(gen_random_uuid(),'process') RETURNING id)
             INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,share_id,share_kind)
             SELECT $1,d.service_id,$2,'Synthetic workflow',config.id,'process'
             FROM public.process_definitions d,config WHERE d.share_id=$3"
        ).bind(owner).bind(&key).bind(share).execute(&mut *tx).await?;
        assert_eq!(inserted.rows_affected(), 1);
        assert_eq!(
            fetch(&mut tx, viewer, &key, false).await,
            Err(InferenceError::Forbidden)
        );
        let external = fetch(&mut tx, owner, &key, false).await.unwrap();
        assert!(
            external["resource_uri"]
                .as_str()
                .unwrap()
                .starts_with("galaris://process/external:50%25%20")
        );
        assert_eq!(
            matching(&mut tx, owner, &key, 0, 1).await.unwrap(),
            vec![external]
        );
        tx.rollback().await?;
        Ok(())
    }
}
