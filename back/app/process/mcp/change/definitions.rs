//! Access-controlled, version-checked saves. The definition and revision share
//! one transaction with the one-action authorization and Work receipt.
use crate::app::process::persistence::mcp as statements;
use super::*;
use crate::app::process::{
    bpmn_linear_compiler::validation::authoring,
    definition_store::{New, Save, set_archived},
};
use sha2::{Digest, Sha256};

fn title(args: &Value) -> Result<Option<&str>, CapabilityError> {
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
fn code(op: Change, args: &Value) -> Result<&str, CapabilityError> {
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
) -> Result<Source, CapabilityError> {
    // Revisions own both their XML and the import map that resolved it.
    if op == Change::Restore {
        return sqlx::query_as(
            statements::CONTENT_SELECT_DEFINITION_REVISIONS,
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
            statements::CONTENT_SELECT_DEFINITIONS,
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
            CapabilityError::Storage
        } else {
            INVALID
        }
    })?;
    Ok((xml, sources.or(previous)))
}

fn digest(xml: &str, sources: Option<&Value>) -> Result<String, CapabilityError> {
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
) -> Result<Option<Vec<i32>>, CapabilityError> {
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
) -> Result<Value, CapabilityError> {
    let code = code(op, args)?;
    title(args)?;
    sqlx::query(statements::SNAPSHOT_SELECT)
        .bind(code).execute(&mut **tx).await.map_err(storage)?;
    let service: i32 =
        crate::app::process::capabilities::engines::lock_by_code(tx, "galaris")
            .await
            .map_err(storage)?
            .ok_or(DENIED)?;
    let (label, has_avatar) = crate::app::agent::lock_presentation(tx, caller)
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    let owner = json!({"kind":"agent","id":caller,"label":label,"has_avatar":has_avatar});
    let scope = administrative(tx, caller, level).await?;
    // Wait for a concurrent saver and then read the current revision and
    // ACL in a fresh statement, including non-owner edit grants.
    sqlx::query(
        statements::SNAPSHOT_SELECT_DEFINITIONS_4,
    )
    .bind(code)
    .bind(service)
    .fetch_optional(&mut **tx)
    .await
    .map_err(database)?;
    let query = statements::snapshot_select_definitions();
    let row: Option<(i32, i32, String, Option<i32>, Option<i32>)> = sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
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
        image["eligible"]=json!(!sqlx::query_scalar::<_,bool>(statements::SNAPSHOT_SELECT_DEFINITIONS_5)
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
                    CapabilityError::Storage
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
) -> Result<Value, CapabilityError> {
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
    let (meta,xml):(Value,String)=sqlx::query_as(statements::APPLY_SELECT_DEFINITIONS_2)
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

#[cfg(all(test, galaris_server))]
include!("../../tests/mcp/change/definitions/cases.rs");
