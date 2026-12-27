//! Access-controlled, version-checked saves. The definition and revision share
//! one transaction with the one-action authorization and Work receipt.
use super::*;
use crate::app::process::{
    bpmn_linear_compiler::validation::authoring,
    definition_store::{New, Save, set_archived},
};
use sha2::{Digest, Sha256};

fn title(args: &Value) -> Result<Option<&str>, InferenceError> {
    args["title"]
        .as_str()
        .map(|value| value.trim())
        .map(|value| {
            if value.is_empty() || value.contains('\0') || value.chars().count() > 255 {
                Err(INVALID)
            } else {
                Ok(value)
            }
        })
        .transpose()
}
fn code(op: Change, args: &Value) -> Result<&str, InferenceError> {
    let field = if op == Change::New {
        "code"
    } else {
        "process_code"
    };
    args[field]
        .as_str()
        .filter(|s| authoring::valid_code(s))
        .ok_or(INVALID)
}
type Source = (String, Option<Value>);

async fn content(
    tx: &mut Tx<'_>,
    op: Change,
    args: &Value,
    id: Option<i32>,
) -> Result<Source, InferenceError> {
    // Revisions own both their XML and the import map that resolved it.
    if op == Change::Restore {
        return sqlx::query_as(
            "SELECT bpmn_xml,nullif(bpmn_sources,'null'::jsonb)
            FROM public.process_definition_revisions WHERE process_id=$1 AND revision=$2 FOR SHARE",
        )
        .bind(id.ok_or(DENIED)?)
        .bind(integer(&args["revision"])?)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?
        .ok_or(DENIED);
    }
    let code = code(op, args)?;
    let mut body = args.clone();
    let mut previous = None;
    let mut namespace = None;
    if op == Change::Save {
        let (original, sources): Source = sqlx::query_as(
            "SELECT d.bpmn_xml,nullif(r.bpmn_sources,'null'::jsonb)
            FROM public.process_definitions d LEFT JOIN public.process_definition_revisions r
              ON r.process_id=d.id AND r.revision=d.revision WHERE d.id=$1",
        )
        .bind(id.ok_or(DENIED)?)
        .fetch_one(&mut **tx)
        .await
        .map_err(storage)?;
        if body["xml"] == original && body["process_ref"].is_null() && body["graph"].is_null() {
            return Ok((original, sources));
        }
        if !body["graph"].is_null() {
            if let Some(xml) =
                crate::app::process::signal_deliveries::profile::edit(&original, &body["graph"])
            {
                body["xml"] = json!(xml);
                body["graph"] = Value::Null;
            } else {
                namespace =
                    crate::app::process::definition_write::previous_namespace(&original).ok();
                previous = sources.clone();
            }
        }
        if body["graph"].is_null() {
            crate::app::process::definition_write::inherit_sources(&mut body, sources.as_ref())
                .map_err(|_| INVALID)?;
        }
    }
    let (xml, sources, _) = crate::app::process::definition_validation::prepare_in_namespace(
        code,
        &body,
        namespace.as_deref(),
    )
    .await
    .map_err(|e| {
        if e.status().is_server_error() {
            InferenceError::Storage
        } else {
            INVALID
        }
    })?;
    Ok((xml, sources.or(previous)))
}

fn digest(xml: &str, sources: Option<&Value>) -> Result<String, InferenceError> {
    let mut hash = Sha256::new();
    hash.update(xml.as_bytes());
    if let Some(sources) = sources {
        hash.update([0]);
        hash.update(serde_json::to_vec(sources).map_err(|_| INVALID)?);
    }
    Ok(hex::encode(hash.finalize()))
}

async fn administrative(
    tx: &mut Tx<'_>,
    caller: i32,
    level: &str,
) -> Result<Option<Vec<i32>>, InferenceError> {
    match level {
        "all" => Ok(None),
        "team" => Ok(Some(
            active_team_agent_ids(tx, caller).await.map_err(storage)?,
        )),
        "usage" | "personal" => Ok(Some(Vec::new())),
        _ => Err(DENIED),
    }
}

pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    caller: i32,
    level: &str,
    op: Change,
    args: &Value,
) -> Result<Value, InferenceError> {
    let code = code(op, args)?;
    title(args)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('galaris-process-code:'||$1::text,0))")
        .bind(code).execute(&mut **tx).await.map_err(storage)?;
    let service: i32 =
        crate::app::services::management_read::lock_by_code(tx, "galaris")
            .await
            .map_err(storage)?
            .ok_or(DENIED)?;
    let (label, has_avatar) = crate::app::agent::lock_presentation(tx, caller)
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    let owner = json!({"kind":"agent","id":caller,"label":label,"has_avatar":has_avatar});
    use crate::app::process::run_access::{LOCKED_NATIVE_WRITE_ACL, PRINCIPALS, SHARE_CONFIG};
    let scope = administrative(tx, caller, level).await?;
    // Wait for a concurrent saver and then read the current revision and
    // ACL in a fresh statement, including non-owner edit grants.
    sqlx::query(
        "SELECT id FROM public.process_definitions
        WHERE code=$1 AND service_id=$2 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(code)
    .bind(service)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database)?;
    let query = format!(
        "{PRINCIPALS} SELECT d.id,d.revision,
        encode(sha256(convert_to(to_jsonb(d)::text,'UTF8')),'hex'),d.agent_id,d.owner_user_id
        FROM public.process_definitions d {SHARE_CONFIG}
        WHERE d.code=$1 AND d.service_id=$7 AND d.deleted_at IS NULL AND d.bpmn_xml IS NOT NULL AND
          ($6::integer[] IS NULL OR d.agent_id=ANY($6) OR {LOCKED_NATIVE_WRITE_ACL})"
    );
    let row: Option<(i32, i32, String, Option<i32>, Option<i32>)> = sqlx::query_as(&query)
        .bind(code)
        .bind(None::<i32>)
        .bind(false)
        .bind(caller)
        .bind(false)
        .bind(scope.as_deref())
        .bind(service)
        .fetch_optional(&mut **tx)
        .await
        .map_err(database)?;
    let mut image = json!({"owner":owner,"service":service,"eligible":false});
    let id = if let Some((id, current, stamp, agent, user)) = row {
        if agent != Some(caller) {
            image["editor"] = json!(caller);
            image["owner"] = if let Some(agent) = agent {
                let mut value = json!({"kind":"agent","id":agent});
                if let Some((label, avatar)) = crate::app::agent::lock_presentation(tx, agent)
                    .await
                    .map_err(storage)?
                {
                    value["label"] = json!(label);
                    value["has_avatar"] = json!(avatar);
                }
                value
            } else {
                json!({"kind":"user","id":user})
            };
        }
        image["id"] = json!(id);
        image["stamp"] = json!(stamp);
        image["eligible"] = json!(
            op == Change::Archive
                || op != Change::New && integer(&args["expected_revision"])? == current
        );
        Some(id)
    } else if op == Change::New {
        image["eligible"]=json!(!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.process_definitions WHERE code=$1 OR (service_id=$2 AND engine_process_id=$1))")
            .bind(code).bind(service).fetch_one(&mut **tx).await.map_err(storage)?);
        None
    } else {
        return Err(DENIED);
    };
    if op != Change::Archive {
        let (xml, sources) = content(tx, op, args, id).await?;
        let model = crate::app::process::definition_detail::compiled(&xml).ok_or(INVALID)?;
        if model["declared_executable"] == false
            || crate::app::process::definition_validation::check_agent(
                tx,
                caller,
                scope.as_deref(),
                code,
                &model["graph"],
            )
            .await
            .map_err(|e| {
                if e.status().is_server_error() {
                    InferenceError::Storage
                } else {
                    INVALID
                }
            })?
            .is_some()
        {
            return Err(INVALID);
        }
        image["requested_digest"] = json!(digest(&xml, sources.as_ref())?);
    }
    Ok(image)
}
pub(super) async fn apply(
    tx: &mut Tx<'_>,
    manager: i32,
    op: Change,
    args: &Value,
    before: &Value,
) -> Result<Value, InferenceError> {
    let owner = integer(before.get("editor").unwrap_or(&before["owner"]["id"]))?;
    let code = code(op, args)?;
    let id = if op == Change::New {
        let (xml, sources) = content(tx, op, args, None).await?;
        New {
            agent: Some(owner),
            owner: None,
            service: integer(&before["service"])?,
            code,
            title: title(args)?.ok_or(INVALID)?,
            description: None,
            xml: &xml,
            sources: sources.as_ref(),
        }
        .insert(tx, manager)
        .await
        .map_err(database)?
        .ok_or(DENIED)?
    } else {
        let id = integer(&before["id"])?;
        if op == Change::Archive {
            set_archived(tx, id, args["archived"] != false, manager)
                .await
                .map_err(database)?;
        } else {
            let expected = integer(&args["expected_revision"])?;
            let (xml, sources) = content(tx, op, args, Some(id)).await?;
            Save {
                id,
                expected,
                xml: &xml,
                sources: sources.as_ref(),
                title: title(args)?,
                description: None,
                author: Some(owner),
            }
            .apply(tx, manager)
            .await
            .map_err(|error| match error {
                sqlx::Error::RowNotFound => DENIED,
                other => database(other),
            })?;
        }
        id
    };
    let (meta,xml):(Value,String)=sqlx::query_as("SELECT jsonb_build_object('id',id,'code',code,'title',label,'description',description,'archived',archived,
        'revision',revision,'lock_version',lock_version,'can_manage',true,'can_write',true),bpmn_xml FROM public.process_definitions WHERE id=$1")
        .bind(id).fetch_one(&mut **tx).await.map_err(storage)?;
    let mut value = crate::app::process::definition_detail::compiled(&xml)
        .unwrap_or_else(|| json!({"graph":null,"diagnostics":[],"signal_definitions":[]}));
    value["xml"] = json!(xml);
    value
        .as_object_mut()
        .ok_or(DENIED)?
        .extend(meta.as_object().ok_or(DENIED)?.clone());
    value["owner"] = before["owner"].clone();
    value["can_manage"] = json!(before["editor"].is_null());
    Ok(value)
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn postgres_process_definition_accepts_shared_edits_and_rechecks_call_targets()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::app::process::run_router::tests::operation_fixture;
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await?,
        "rust_test"
    );
    let (manager, _, caller, _) = operation_fixture(&pool).await;
    let (person, _, owner, _) = operation_fixture(&pool).await;
    let mut tx = pool.begin().await?;
    let service = sqlx::query_scalar::<_, i32>("SELECT id FROM services WHERE code='galaris'")
        .fetch_one(&mut *tx)
        .await?;
    let code = format!("review_{}", Uuid::new_v4().simple());
    let child = format!("child_{}", Uuid::new_v4().simple());
    let simple = json!({"graph":{"schema_version":"galaris.bpmn/v2","variables":[],
        "nodes":[{"id":"s","kind":"start"},{"id":"e","kind":"end"}],
        "flows":[{"id":"link","source":"s","target":"e"}]}});
    let target = authoring::prepare(&child, &simple).unwrap();
    let bundle = json!({"location":"source/main.bpmn","imports":{"child.bpmn":target}});
    let current = authoring::prepare(&code, &simple).unwrap();
    let mut ids = Vec::new();
    for (name, xml, sources) in [(&code, &current, Some(&bundle)), (&child, &target, None)] {
        let id = New {
            agent: Some(owner),
            owner: None,
            service,
            code: name,
            title: "Synthetic workflow",
            description: None,
            xml,
            sources,
        }
        .insert(&mut tx, person)
        .await?
        .unwrap();
        sqlx::query(
            "INSERT INTO share_grants(id,share_id,agent_id,can_write)
            SELECT gen_random_uuid(),share_id,$2,false FROM process_definitions WHERE id=$1",
        )
        .bind(id)
        .bind(caller)
        .execute(&mut *tx)
        .await?;
        ids.push(id);
    }
    let args = json!({"process_code":code,"expected_revision":1,"graph":{
        "schema_version":"galaris.bpmn/v2","variables":[],
        "nodes":[{"id":"s","kind":"start"},{"id":"call","kind":"call",
            "config":{"process_code":child,"direct_call":true}},{"id":"e","kind":"end"}],
        "flows":[{"id":"a","source":"s","target":"call"},{"id":"b","source":"call","target":"e"}]
    }});
    assert!(matches!(
        snapshot(&mut tx, caller, "usage", Change::Save, &args).await,
        Err(InferenceError::Forbidden)
    ));
    sqlx::query(
        "UPDATE share_grants g SET can_write=true FROM process_definitions d
        WHERE g.share_id=d.share_id AND d.id=$1 AND g.agent_id=$2",
    )
    .bind(ids[0])
    .bind(caller)
    .execute(&mut *tx)
    .await?;
    let before = snapshot(&mut tx, caller, "usage", Change::Save, &args).await?;
    let result = apply(&mut tx, manager, Change::Save, &args, &before).await?;
    assert_eq!(result["revision"], 2);
    assert_eq!(result["owner"]["id"], owner);
    assert_eq!(result["can_manage"], false);
    sqlx::query(
        "DELETE FROM share_grants g USING process_definitions d WHERE g.share_id=d.share_id
        AND d.id=$1 AND g.agent_id=$2",
    )
    .bind(ids[1])
    .bind(caller)
    .execute(&mut *tx)
    .await?;
    assert!(
        snapshot(&mut tx, caller, "usage", Change::Save, &args)
            .await
            .is_err()
    );
    let archive = json!({"process_code":code});
    assert_eq!(
        snapshot(&mut tx, caller, "usage", Change::Archive, &archive).await?["eligible"],
        true
    );
    let restore = json!({"process_code":code,"expected_revision":2,"revision":1});
    let before = snapshot(&mut tx, caller, "usage", Change::Restore, &restore).await?;
    let result = apply(&mut tx, manager, Change::Restore, &restore, &before).await?;
    assert_eq!(result["revision"], 3);
    let saved: (String, Value, i32) = sqlx::query_as(
        "SELECT bpmn_xml,bpmn_sources,author_agent_id
        FROM process_definition_revisions WHERE process_id=$1 AND revision=3",
    )
    .bind(ids[0])
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(saved, (current, bundle, caller));
    tx.rollback().await?;
    Ok(())
}
