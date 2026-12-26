//! An explicit read of one current origin. A run grant never authorizes
//! inspection of the launcher's input sources.
use super::{Tx, attachments, runs, storage};
use crate::app::{
    document::canonical_data,
    file_share,
    harness::contracts::InferenceError,
    services::native_capabilities::{FILE_INFO, file_delivery_access, require_enabled},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub(crate) async fn fetch(
    tx: &mut Tx<'_>,
    agent: i32,
    run: Uuid,
    name: &str,
    metadata_only: bool,
) -> Result<Value, InferenceError> {
    if name.is_empty() || name.contains('\0') || name.chars().count() > 200 {
        return Err(InferenceError::Forbidden);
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
    .ok_or(InferenceError::Forbidden)?;
    if metadata_only {
        return Ok(json!({"name":name}));
    }
    let mut current = Value::Null;
    if let (Some(origin), Some(input)) = (origin, input)
        && let Ok(canonical) = canonical_data(&input)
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
                            .is_some_and(|s| s.len() <= 256 && !s.contains("://"))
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
                        && key.len() <= 256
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
) -> Result<Value, InferenceError> {
    let hidden = json!({"accessible":false});
    let Some(uri) = part["reference"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 2048)
    else {
        return Ok(hidden);
    };
    match allowed(tx, agent, run, uri, part).await {
        Ok(true) => Ok(json!({"accessible":true,"reference":uri})),
        Err(InferenceError::Storage) => Err(InferenceError::Storage),
        _ => Ok(hidden),
    }
}

pub(crate) async fn authorize_sources(
    tx: &mut Tx<'_>, agent: i32, run: Uuid, sources: &[String],
) -> Result<(), InferenceError> {
    for uri in sources {
        if file_share::resource_directory::handles(uri) {
            file_delivery_access(tx, agent).await?;
            file_share::resource_directory::authorize_observation(tx, agent, &[uri], false).await?;
        } else if uri.starts_with("document://") {
            let (service, connection) = file_delivery_access(tx, agent).await?;
            require_enabled(tx, service, connection, &FILE_INFO).await?;
            crate::app::document::work_files::authorize_source(tx, agent, uri).await?;
        } else if !Box::pin(allowed(tx, agent, run, uri, &Value::Null)).await? {
            return Err(InferenceError::Forbidden);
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
) -> Result<bool, InferenceError> {
    let (service, connection) = file_delivery_access(tx, agent).await?;
    if uri.starts_with("document://") {
        require_enabled(tx, service, connection, &FILE_INFO).await?;
        let info = Box::pin(crate::app::document::work_files::source_info(
            tx, agent, uri,
        ))
        .await?;
        return Ok(info["uri"] == uri
            && ["checksum", "revision", "etag"]
                .iter()
                .all(|&key| part.get(key).is_none_or(|stamp| stamp == &info[key])));
    }
    let expected = part.get("checksum");
    #[cfg(target_os = "linux")]
    if let Some(id) = file_share::managed::file_id(uri) {
        let digest = file_share::managed::owned_digest(tx, agent, id, 100_000_000)
            .await
            .map_err(storage)?;
        return Ok(digest.is_some_and(|actual| {
            expected.is_none_or(|hash| hash.as_str() == Some(actual.as_str()))
        }));
    }
    if let Some(id) = uri
        .strip_prefix(&format!("galaris://processes/runs/{run}/attachments/"))
        .and_then(|id| Uuid::parse_str(id).ok())
    {
        let (info, _) = attachments::fetch(tx, agent, run, id, false).await?;
        return Ok(info["uri"] == uri && expected.is_none_or(|hash| hash == &info["checksum"]));
    }
    if file_share::resource_directory::handles(uri) {
        let args = serde_json::Map::from_iter([("uri".into(), json!(uri))]);
        let info = Box::pin(file_share::resource_directory::read(
            tx,
            agent,
            "file_info",
            args,
        ))
        .await?;
        return Ok(info["uri"] == uri
            && info["capabilities"]
                .as_array()
                .is_some_and(|caps| caps.iter().any(|c| c == "read"))
            && expected.is_none_or(|hash| hash == &info["checksum"]));
    }
    Ok(false)
}

#[cfg(all(test, target_os = "linux"))]
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_directory_provenance_revalidates_inputs_and_sources()
-> Result<(), sqlx::Error> {
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
            .await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let mut tx = pool.begin().await?;
    let (owner, viewer, run, _) = runs::fixture(&mut tx).await?;
    sqlx::query(
        "INSERT INTO public.connections(service_id,agent_id,singleton_key,active)
        SELECT id,$1,0,true FROM public.services WHERE code='file_sharing' ON CONFLICT DO NOTHING",
    )
    .bind(owner)
    .execute(&mut *tx)
    .await?;
    let source = Uuid::new_v4();
    let file = Uuid::new_v4();
    let checksum = "ab".repeat(32);
    for id in [file, source] {
        sqlx::query(
            "WITH entry AS (
                INSERT INTO public.files(id,backend,storage_key,name,media_type,size_bytes,sha256)
                VALUES($1,'disk',$2,'synthetic.png','image/png',17,$3) RETURNING id
              ) INSERT INTO public.file_owners(id,file_id,agent_id)
                SELECT gen_random_uuid(),id,$4 FROM entry",
        )
        .bind(id)
        .bind(crate::core::storage::file_key(id))
        .bind(&checksum)
        .bind(owner)
        .execute(&mut *tx)
        .await?;
    }
    let input = json!({"type":"File","value":format!("file://{file}")});
    let digest = hex::encode(Sha256::digest(format!(
        r#"{{"type":"File","value":"file://{file}"}}"#
    )));
    let origin = json!({"kind":"human","value_sha256":digest,"reference":"https://private.invalid",
        "resource":{"reference":format!("file://{file}"),"checksum":checksum,
           "conversion":{"method":"pdf_page","page":2,"source":{"reference":format!("file://{source}")}}}});
    sqlx::query("UPDATE public.process_runs SET launch_snapshot=$2,input=$3,input_provenance=$4 WHERE id=$1")
        .bind(run).bind(json!({"definition":{"graph":{"nodes":[{"kind":"start","inputs":["scan"]},{"kind":"start","inputs":["other"]}]}}}))
        .bind(json!({"scan":input})).bind(json!({"scan":origin})).execute(&mut *tx).await?;
    assert!(runs::authorize(&mut tx, viewer, run).await.is_ok());
    for (agent, name) in [(viewer, "scan"), (owner, "other")] {
        for metadata in [true, false] {
            assert!(matches!(
                fetch(&mut tx, agent, run, name, metadata).await,
                Err(InferenceError::Forbidden)
            ));
        }
    }
    assert_eq!(
        fetch(&mut tx, owner, run, "scan", true).await.unwrap(),
        json!({"name":"scan"})
    );
    let visible = fetch(&mut tx, owner, run, "scan", false).await.unwrap();
    assert_eq!(visible["current"]["accessible"], false);
    assert!(!visible.to_string().contains("private.invalid"));
    assert_eq!(
        visible["current"]["resource"]["conversion"]["source"]["reference"],
        format!("file://{source}")
    );

    for id in [source, file] {
        sqlx::query("DELETE FROM public.file_owners WHERE file_id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        let hidden = fetch(&mut tx, owner, run, "scan", false).await.unwrap();
        let resource = &hidden["current"]["resource"];
        let redacted = if id == source {
            &resource["conversion"]["source"]
        } else {
            resource
        };
        assert_eq!(redacted, &json!({"accessible":false}));
        assert!(!hidden.to_string().contains(&id.to_string()));
    }
    for stale in [
        json!({"scan":{"type":"date","value":"2000-02-29"}}),
        json!({}),
    ] {
        sqlx::query("UPDATE public.process_runs SET input=$2 WHERE id=$1")
            .bind(run)
            .bind(stale)
            .execute(&mut *tx)
            .await?;
        assert_eq!(
            fetch(&mut tx, owner, run, "scan", false).await.unwrap(),
            json!({"name":"scan","current":null,"historical":false})
        );
    }
    verify_document(&mut tx, owner, run).await?;
    tx.rollback().await
}

#[cfg(all(test, target_os = "linux"))]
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
