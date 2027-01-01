//! An explicit read of one current origin. A run grant never authorizes
//! inspection of the launcher's input sources.
use super::{Tx, attachments, runs, storage};
use crate::app::{
    process::capabilities::canonical_data,
    process::capabilities::files::CHECK,
    process::capabilities::CapabilityError,
    process::capabilities::files::delivery,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::core::events::{Request, Reply};
type Source<T> = Request<
    for<'a, 't> fn((&'a mut Tx<'t>, i32, &'a str)) -> Reply<'a, Result<T, CapabilityError>>,
>;
pub static AUTHORIZE: Source<()> = Request::new("process.document_access_requested");
pub static INFO: Source<Value> = Request::new("process.document_info_requested");

pub async fn fetch(
    tx: &mut Tx<'_>,
    agent: i32,
    run: Uuid,
    name: &str,
    metadata_only: bool,
) -> Result<Value, CapabilityError> {
    if name.is_empty() || name.contains('\0') {
        return Err(CapabilityError::Forbidden);
    }
    runs::authorize(tx, agent, run).await?;
    // Only the first start node declares launch inputs. Keep the two JSON
    // columns out of the result altogether for file_info.
    let (origin, input): (Option<Value>, Option<String>) = sqlx::query_as(
        "SELECT CASE WHEN NOT $4 THEN input_provenance->$3::text END,
                CASE WHEN NOT $4 THEN (input->$3::text)::text END
         FROM public.process_runs
         WHERE id=$1 AND launcher_agent_id=$2 AND engine_code='galaris' AND deleted_at IS NULL
           AND (SELECT node->'inputs' FROM jsonb_array_elements(
               CASE WHEN jsonb_typeof(launch_snapshot#>'{definition,graph,nodes}')='array'
               THEN launch_snapshot#>'{definition,graph,nodes}' ELSE '[]'::jsonb END
             ) AS nodes(node) WHERE node->>'kind'='start' LIMIT 1) @> jsonb_build_array($3::text)
         FOR SHARE",
    )
    .bind(run)
    .bind(agent)
    .bind(name)
    .bind(metadata_only)
    .fetch_optional(&mut **tx)
    .await
    .map_err(storage)?
    .ok_or(CapabilityError::Forbidden)?;
    if metadata_only {
        return Ok(json!({"name":name}));
    }
    let mut current = Value::Null;
    if let (Some(origin), Some(input)) = (origin, input)
        && let Ok(canonical) = canonical_data(&input).await
        && origin["value_sha256"] == hex::encode(Sha256::digest(canonical.as_bytes()))
        && matches!(
            origin["kind"].as_str(),
            Some("human" | "agent" | "default" | "conversation")
        )
    {
        current = json!({"kind":origin["kind"],"value_sha256":origin["value_sha256"]});
        for key in ["actor_user_id", "definition_revision"] {
            if origin[key].is_i64() {
                current[key] = origin[key].clone();
            }
        }
        if let Some(at) = origin["recorded_at"].as_str()
            && chrono::DateTime::parse_from_rfc3339(at).is_ok()
        {
            current["recorded_at"] = json!(at);
        }
        if let Some(hash) = origin["reference_sha256"].as_str()
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            current["reference_sha256"] = json!(hash);
        }
        if origin.get("reference").is_some() {
            let source = reference(tx, agent, run, &origin).await?;
            current["accessible"] = source["accessible"].clone();
            if source["accessible"] == true {
                current["reference"] = source["reference"].clone();
            }
        }
        if let Some(resource) = origin.get("resource") {
            let mut item = match serde_json::from_str::<Value>(&input) {
                Ok(typed)
                    if matches!(typed["type"].as_str(), Some("File" | "Document"))
                        && typed["value"].is_string()
                        && typed["value"] == resource["reference"] =>
                {
                    reference(tx, agent, run, resource).await?
                }
                _ => json!({"accessible":false}),
            };
            if item["accessible"] == true {
                for key in ["checksum", "etag", "revision"] {
                    if resource[key].is_i64()
                        || resource[key]
                            .as_str()
                            .is_some_and(|s| !s.contains("://"))
                    {
                        item[key] = resource[key].clone();
                    }
                }
                let conversion = &resource["conversion"];
                if matches!(
                    conversion["method"].as_str(),
                    Some("pdf_page" | "pdf_export")
                ) {
                    let source = reference(tx, agent, run, &conversion["source"]).await?;
                    let mut visible = json!({"method":conversion["method"],"source":source});
                    if conversion["page"].is_u64() {
                        visible["page"] = conversion["page"].clone();
                    }
                    if let Some(key) = conversion["operation_key"].as_str()

                        && !key.contains("://")
                    {
                        visible["operation_key"] = json!(key);
                    }
                    item["conversion"] = visible;
                }
            }
            current["resource"] = item;
        }
    }
    Ok(json!({"name":name,"current":current,"historical":false}))
}

// Only use transaction-local providers with live authority. Never fetch
// external URLs from audit entries or treat a stored checksum as permission.
async fn reference(
    tx: &mut Tx<'_>,
    agent: i32,
    run: Uuid,
    part: &Value,
) -> Result<Value, CapabilityError> {
    let hidden = json!({"accessible":false});
    let Some(uri) = part["reference"]
        .as_str()
        .filter(|s| !s.is_empty())
    else {
        return Ok(hidden);
    };
    match allowed(tx, agent, run, uri, part, false).await {
        Ok(true) => Ok(json!({"accessible":true,"reference":uri})),
        Err(CapabilityError::Storage) => Err(CapabilityError::Storage),
        _ => Ok(hidden),
    }
}

pub async fn authorize_sources(
    tx: &mut Tx<'_>, agent: i32, run: Uuid, sources: &[String],
) -> Result<(), CapabilityError> {
    for uri in sources {
        if uri.starts_with("document://") {
            AUTHORIZE.emit((&mut *tx, agent, uri.as_str())).await.map_err(|_| CapabilityError::Storage)??;
        } else if !Box::pin(allowed(tx, agent, run, uri, &Value::Null, true)).await? {
            return Err(CapabilityError::Forbidden);
        }
    }
    Ok(())
}

async fn allowed(
    tx: &mut Tx<'_>,
    agent: i32,
    run: Uuid,
    uri: &str,
    part: &Value,
    observation: bool,
) -> Result<bool, CapabilityError> {
    if uri.starts_with("document://") {
        let info = INFO.emit((&mut *tx, agent, uri)).await.map_err(|_| CapabilityError::Storage)??;
        return Ok(info["uri"] == uri
            && ["checksum", "revision", "etag"]
                .iter()
                .all(|&key| part.get(key).is_none_or(|stamp| stamp == &info[key])));
    }
    let expected = part.get("checksum");
    if let Some(id) = uri
        .strip_prefix(&format!("galaris://processes/runs/{run}/attachments/"))
        .and_then(|id| Uuid::parse_str(id).ok())
    {
        delivery(tx, agent).await?;
        let (info, _) = attachments::fetch(tx, agent, run, id, false).await?;
        return Ok(info["uri"] == uri && expected.is_none_or(|hash| hash == &info["checksum"]));
    }
    CHECK.emit((tx, agent, uri, expected, observation)).await.map_err(|_| CapabilityError::Storage)?
}

#[cfg(all(test, galaris_server))]
include!("../tests/resources/provenance/cases.rs");

#[cfg(all(test, galaris_server, target_os = "linux"))]
async fn verify_document(tx: &mut Tx<'_>, agent: i32, run: Uuid) -> Result<(), sqlx::Error> {
    let doc = Uuid::new_v4();
    let uri = format!("document://{doc}");
    let checksum = hex::encode(Sha256::digest(b"Synthetic"));
    let revision: i32 = sqlx::query_scalar(
        "WITH config AS (
            INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'document') RETURNING id
         ), assigned AS (
            INSERT INTO public.roles(code) VALUES($3) RETURNING id
         ), permissions AS (
            INSERT INTO public.role_privileges(role_id,privilege_id)
            SELECT assigned.id,p.id FROM assigned,public.privileges p WHERE p.code='DOCUMENT_ACCESS'
         ), membership AS (
            INSERT INTO public.assignments(user_id,role_id,is_default)
            SELECT user_id,assigned.id,true FROM public.agents,assigned WHERE agents.id=$2
         )
         INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,provider_code,
             resource_id,content,content_hash)
         SELECT $1,config.id,'document','Synthetic',a.user_id,'native',$1::uuid::text,'Synthetic',$4
         FROM config,public.agents a WHERE a.id=$2 RETURNING revision",
    )
    .bind(doc)
    .bind(agent)
    .bind(format!("provenance-{}", doc.simple()))
    .bind(&checksum)
    .fetch_one(&mut **tx)
    .await?;
    let input = json!({"type":"Document","value":uri});
    let digest = hex::encode(Sha256::digest(input.to_string()));
    let origin = json!({"kind":"agent","value_sha256":digest,"resource":{
        "reference":uri,"revision":revision,"checksum":checksum}});
    sqlx::query("UPDATE public.process_runs SET input=$2,input_provenance=$3 WHERE id=$1")
        .bind(run)
        .bind(json!({"scan":input}))
        .bind(json!({"scan":origin}))
        .execute(&mut **tx)
        .await?;
    let hidden = json!({"accessible":false});
    assert_eq!(
        fetch(tx, agent, run, "scan", false).await.unwrap()["current"]["resource"],
        hidden
    );
    sqlx::query(
        "INSERT INTO public.share_grants(id,share_id,agent_id) VALUES(gen_random_uuid(),$1,$2)",
    )
    .bind(doc)
    .bind(agent)
    .execute(&mut **tx)
    .await?;
    let visible = fetch(tx, agent, run, "scan", false).await.unwrap();
    assert_eq!(visible["current"]["resource"]["reference"], uri);
    assert_eq!(visible["current"]["resource"]["checksum"], checksum);
    let connection: i32 = sqlx::query_scalar(
        "INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
         SELECT c.id,'file_info',false,'disabled' FROM public.connections c
         JOIN public.services s ON s.id=c.service_id WHERE c.agent_id=$1 AND s.code='file_sharing'
         RETURNING connection_id",
    )
    .bind(agent)
    .fetch_one(&mut **tx)
    .await?;
    assert_eq!(
        fetch(tx, agent, run, "scan", false).await.unwrap()["current"]["resource"],
        hidden
    );
    sqlx::query("DELETE FROM public.connection_function_state WHERE connection_id=$1 AND function_name='file_info'")
        .bind(connection).execute(&mut **tx).await?;
    sqlx::query("UPDATE public.documents SET revision=revision+1 WHERE id=$1")
        .bind(doc)
        .execute(&mut **tx)
        .await?;
    assert_eq!(
        fetch(tx, agent, run, "scan", false).await.unwrap()["current"]["resource"],
        hidden
    );
    sqlx::query("UPDATE public.documents SET revision=$2 WHERE id=$1")
        .bind(doc)
        .bind(revision)
        .execute(&mut **tx)
        .await?;
    assert_eq!(fetch(tx, agent, run, "scan", false).await.unwrap(), visible);
    sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1")
        .bind(doc)
        .execute(&mut **tx)
        .await?;
    assert_eq!(
        fetch(tx, agent, run, "scan", false).await.unwrap()["current"]["resource"],
        hidden
    );
    Ok(())
}
