//! Owner-issued, version-checked saves. The definition and revision share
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
            if value.is_empty() || value.chars().count() > 255 {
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
async fn revision(tx: &mut Tx<'_>, id: i32, revision: i32) -> Result<String, InferenceError> {
    sqlx::query_scalar("SELECT bpmn_xml FROM public.process_definition_revisions WHERE process_id=$1 AND revision=$2
        AND coalesce(bpmn_sources,'null'::jsonb)='null'::jsonb AND octet_length(bpmn_xml)<=524288 FOR SHARE")
        .bind(id).bind(revision).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)
}
// The standalone agent mutation does not carry an editor's authorization
// for referenced definitions. Keep that boundary when reading old diagrams.
fn standalone(xml: &str) -> Option<Value> {
    let model = authoring::inspect(xml)?;
    (!crate::app::process::definition_validation::has_calls(&model["graph"])).then_some(model)
}

async fn content(
    tx: &mut Tx<'_>,
    op: Change,
    args: &Value,
    id: Option<i32>,
) -> Result<String, InferenceError> {
    let result = match op {
        Change::New | Change::Save => authoring::prepare(code(op, args)?, args).ok_or(INVALID)?,
        Change::Restore => revision(tx, id.ok_or(DENIED)?, integer(&args["revision"])?).await?,
        _ => return Err(INVALID),
    };
    if result.len() > 524288 || standalone(&result).is_none() {
        return Err(INVALID);
    }
    Ok(result)
}
pub(super) async fn snapshot(
    tx: &mut Tx<'_>,
    caller: i32,
    op: Change,
    args: &Value,
) -> Result<Value, InferenceError> {
    let code = code(op, args)?;
    title(args)?;
    if !sqlx::query_scalar::<_, bool>(
        "SELECT pg_try_advisory_xact_lock(hashtextextended('galaris-process-code:'||$1::text,0))",
    )
    .bind(code)
    .fetch_one(&mut **tx)
    .await
    .map_err(storage)?
    {
        return Err(DENIED);
    }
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
    let row:Option<(i32,i32,String,String)>=sqlx::query_as("SELECT id,revision,bpmn_xml,encode(sha256(convert_to(to_jsonb(d)::text,'UTF8')),'hex')
        FROM public.process_definitions d WHERE code=$1 AND agent_id=$2 AND service_id=$3 AND deleted_at IS NULL
          AND octet_length(bpmn_xml)<=524288 FOR UPDATE NOWAIT").bind(code).bind(caller).bind(service).fetch_optional(&mut **tx).await.map_err(database)?;
    let mut image = json!({"owner":owner,"service":service,"eligible":false});
    let id = if let Some((id, current, xml, stamp)) = row {
        if revision(tx, id, current).await? != xml || standalone(&xml).is_none() {
            return Err(DENIED);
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
        image["requested_digest"] = json!(hex::encode(Sha256::digest(
            content(tx, op, args, id).await?.as_bytes()
        )));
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
    let owner = integer(&before["owner"]["id"])?;
    let code = code(op, args)?;
    let id = if op == Change::New {
        let xml = content(tx, op, args, None).await?;
        New {
            agent: Some(owner),
            owner: None,
            service: integer(&before["service"])?,
            code,
            title: title(args)?.ok_or(INVALID)?,
            description: None,
            xml: &xml,
            sources: None,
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
            let xml = content(tx, op, args, Some(id)).await?;
            Save {
                id,
                expected,
                xml: &xml,
                sources: None,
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
    let mut value = standalone(&xml).ok_or(INVALID)?;
    value
        .as_object_mut()
        .ok_or(DENIED)?
        .extend(meta.as_object().ok_or(DENIED)?.clone());
    value["owner"] = before["owner"].clone();
    if value.to_string().len() > 900_000 {
        return Err(INVALID);
    }
    Ok(value)
}
