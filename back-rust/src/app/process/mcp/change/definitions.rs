//! Owner-issued, version-checked saves. The definition and revision share
//! one transaction with the one-action authorization and Work receipt.
use super::*;
use crate::app::process::bpmn_linear_compiler::validation::authoring;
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
    if result.len() > 524288 || authoring::inspect(&result).is_none() {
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
        sqlx::query_scalar("SELECT id FROM public.services WHERE code='galaris' FOR SHARE")
            .fetch_optional(&mut **tx)
            .await
            .map_err(storage)?
            .ok_or(DENIED)?;
    let owner:Value=sqlx::query_scalar("SELECT jsonb_build_object('kind','agent','id',id,'label',coalesce(nullif(trim(first_name||' '||last_name),''),code),'has_avatar',avatar IS NOT NULL)
        FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE").bind(caller).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    let row:Option<(i32,i32,String,String)>=sqlx::query_as("SELECT id,revision,bpmn_xml,encode(sha256(convert_to(to_jsonb(d)::text,'UTF8')),'hex')
        FROM public.process_definitions d WHERE code=$1 AND agent_id=$2 AND service_id=$3 AND deleted_at IS NULL
          AND octet_length(bpmn_xml)<=524288 FOR UPDATE NOWAIT").bind(code).bind(caller).bind(service).fetch_optional(&mut **tx).await.map_err(database)?;
    let mut image = json!({"owner":owner,"service":service,"eligible":false});
    let id = if let Some((id, current, xml, stamp)) = row {
        if revision(tx, id, current).await? != xml || authoring::inspect(&xml).is_none() {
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
    let mut save = false;
    let mut discard = false;
    let id: i32 = if op == Change::New {
        let xml = content(tx, op, args, None).await?;
        save = true;
        sqlx::query_scalar("WITH cfg AS(INSERT INTO public.share_configs(id,resource_kind) VALUES(gen_random_uuid(),'process') RETURNING id)
          INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,code,label,bpmn_xml,share_id,share_kind,created_by)
          SELECT $1,$2,$3,$3,$4,$5,cfg.id,'process',$6 FROM cfg RETURNING id")
          .bind(owner).bind(integer(&before["service"])?).bind(code).bind(title(args)?.ok_or(INVALID)?).bind(xml).bind(manager)
          .fetch_one(&mut **tx).await.map_err(database)?
    } else {
        let id = integer(&before["id"])?;
        if op == Change::Archive {
            discard = args["archived"] != false;
            sqlx::query("UPDATE public.process_definitions SET archived=$2,updated_at=clock_timestamp(),updated_by=$3 WHERE id=$1 AND archived<>$2")
                .bind(id).bind(discard).bind(manager).execute(&mut **tx).await.map_err(database)?;
        } else {
            let expected = integer(&args["expected_revision"])?;
            let xml = content(tx, op, args, Some(id)).await?;
            let next:i32=sqlx::query_scalar("UPDATE public.process_definitions SET bpmn_xml=$2,revision=revision+(bpmn_xml<>$2)::int,
                lock_version=lock_version+1,label=coalesce($3,label),updated_at=clock_timestamp(),updated_by=$4 WHERE id=$1 AND revision=$5 RETURNING revision")
                .bind(id).bind(xml).bind(title(args)?).bind(manager).bind(expected).fetch_optional(&mut **tx).await.map_err(database)?.ok_or(DENIED)?;
            save = next != expected;
            discard = save;
        }
        id
    };
    if discard {
        sqlx::query("DELETE FROM public.process_parallel_start_groups WHERE process_id=$1")
            .bind(id)
            .execute(&mut **tx)
            .await
            .map_err(database)?;
    }
    if save {
        sqlx::query("INSERT INTO public.process_definition_revisions(id,process_id,revision,bpmn_xml,author_agent_id)
            SELECT gen_random_uuid(),id,revision,bpmn_xml,$2 FROM public.process_definitions WHERE id=$1").bind(id).bind(owner).execute(&mut **tx).await.map_err(database)?;
    }
    let (meta,xml):(Value,String)=sqlx::query_as("SELECT jsonb_build_object('id',id,'code',code,'title',label,'description',description,'archived',archived,
        'revision',revision,'lock_version',lock_version,'can_manage',true,'can_write',true),bpmn_xml FROM public.process_definitions WHERE id=$1")
        .bind(id).fetch_one(&mut **tx).await.map_err(storage)?;
    let mut value = authoring::inspect(&xml).ok_or(INVALID)?;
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
