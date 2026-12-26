//! Single-action changes on native Text and Data documents. A Work can only amend
//! its own creations. Detached principals also need live human access.
use super::{
    data_lifecycle as data,
    mcp_reads::{DENIED, Tx, storage},
    work_files,
};
use crate::{
    app::{harness::contracts::InferenceError, services::native_capabilities::FileChange as Op},
    core::websocket,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid document change.");

pub(crate) fn schema(op: Op) -> Value {
    let mut schema = json!({"type":"object","additionalProperties":false,
       "required":["uri","content","expected_revision"],"properties":{
       "uri":{"type":"string","pattern":"^(data|document)://[0-9a-f-]{36}$"},
       "expected_revision":{"type":"integer","minimum":1},"content":{"type":"string"},
       "expected_etag":{"type":"null"} }});
    match op {
        Op::Copy => {
            return json!({"type":"object","additionalProperties":false,
          "required":["source","destination"],"properties":{
          "source":schema["properties"]["uri"],"destination":{"enum":["data://","document://"]},
          "overwrite":{"const":false,"default":false}}});
        }
        Op::Rename => {
            schema["required"] = json!(["uri", "name", "expected_lock_version"]);
            schema["properties"] = json!({"uri":schema["properties"]["uri"],"name":{"type":"string","minLength":1,"maxLength":500},
                "expected_lock_version":{"type":"integer","minimum":1}});
        }
        Op::Write => schema["properties"]["encoding"] = json!({"enum":["base64","utf-8"]}),
        Op::Edit => {
            schema["required"] = json!([
                "uri",
                "content",
                "expected_revision",
                "start_line",
                "end_line"
            ]);
            for key in ["start_line", "end_line"] {
                schema["properties"][key] = json!({"type":"integer","minimum":1});
            }
        }
        Op::Append => {}
    }
    schema
}

#[derive(sqlx::FromRow)]
struct Current {
    editorial: bool,
    id: Uuid,
    title: String,
    revision: i32,
    lock_version: i32,
    content: String,
    content_hash: String,
    share_id: Uuid,
}

async fn lock(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    work: Option<Uuid>,
    args: &Value,
) -> Result<Current, InferenceError> {
    let (kind, path) = match args
        .get("uri")
        .unwrap_or(&args["source"])
        .as_str()
        .and_then(|u| u.split_once("://"))
    {
        Some(("data", path)) => ("data", path),
        Some(("document", path)) => ("text", path),
        _ => return Err(INVALID),
    };
    let id = work_files::uuid(path)?;
    let row:Current=sqlx::query_as("SELECT d.document_format='text' AS editorial,d.id,d.title,d.revision,d.lock_version,d.content,d.content_hash,d.share_id
         FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
         WHERE d.id=$1 AND d.owner_agent_id=$2 AND d.owner_user_id IS NULL AND d.deleted_at IS NULL
           AND s.deleted_at IS NULL AND s.resource_kind='document' AND d.document_format=$4
           AND NOT d.read_only AND NOT d.deletion_protected AND d.storage_kind='text' AND d.provider_code='native'
           AND d.format_version=1 AND ((d.document_format='data' AND d.media_type='application/json') OR (d.document_format='text' AND d.media_type='text/html' AND d.content_profile_version=1 AND NOT (d.metadata ? 'goal_document_kind'))) AND octet_length(d.content)<=8000000
           AND ($3::text IS NULL OR starts_with(d.creation_key,$3))
         FOR UPDATE OF d FOR SHARE OF s").bind(id).bind(agent)
         .bind(work.map(|w|format!("work-file-create:v1:{agent}:{w}:"))).bind(kind)
         .fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    if work.is_none() {
        let sql=format!("SELECT acl.allowed FROM (SELECT d.*,s.global_access,s.group_access,false AS orphan_process
            FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id WHERE d.id=$1) candidate
            CROSS JOIN LATERAL ({}) acl",super::live_acl::work_write_subquery());
        if !sqlx::query_scalar::<_, bool>(&sql)
            .bind(id)
            .bind(user)
            .bind(agent)
            .fetch_one(&mut **tx)
            .await
            .map_err(storage)?
        {
            return Err(DENIED);
        }
    }
    if hex::encode(Sha256::digest(&row.content)) != row.content_hash {
        return Err(DENIED);
    }
    Ok(row)
}

pub(crate) fn edit(source: &str, args: &Value, text: &str) -> Result<String, InferenceError> {
    let first = args["start_line"].as_u64().ok_or(INVALID)?;
    let last = args["end_line"].as_u64().ok_or(INVALID)?;
    if first == 0 || first > last {
        return Err(INVALID);
    }
    let mut ends = work_files::data::line_ends(source).map(|(byte, _)| byte);
    let start = if first == 1 {
        0
    } else {
        ends.nth((first - 2) as usize).ok_or(INVALID)?
    };
    let end = ends.nth((last - first) as usize).ok_or(INVALID)?;
    let eol = if text.is_empty() || text.ends_with(['\r', '\n']) {
        ""
    } else {
        ["\r\n", "\r", "\n"]
            .into_iter()
            .find(|eol| source[start..end].ends_with(eol))
            .unwrap_or("")
    };
    Ok(format!("{}{text}{eol}{}", &source[..start], &source[end..]))
}

fn replacement(row: &Current, op: Op, args: &Value) -> Result<String, InferenceError> {
    if op == Op::Rename {
        if !crate::core::editorial::safe_text(args["name"].as_str().ok_or(INVALID)?) {
            return Err(INVALID);
        }
        return data::validated_title(args["name"].as_str().ok_or(INVALID)?)
            .map(str::to_owned)
            .map_err(|_| INVALID);
    }
    let text = args["content"].as_str().ok_or(INVALID)?;
    let content = match op {
        Op::Edit if row.editorial => {
            use crate::core::editorial::fragment::{Profile, parse_fragment};
            let blocks = parse_fragment(&row.content, Profile::Document, true)
                .map_err(|_| INVALID)?
                .blocks()
                .collect::<Vec<_>>();
            let first = args["start_line"].as_u64().ok_or(INVALID)? as usize;
            let last = args["end_line"].as_u64().ok_or(INVALID)? as usize;
            if first == 0 || first > last || last > blocks.len() {
                return Err(INVALID);
            }
            parse_fragment(text, Profile::Document, true).map_err(|_| INVALID)?;
            format!(
                "{}{text}{}",
                blocks[..first - 1].concat(),
                blocks[last..].concat()
            )
        }
        Op::Append => format!("{}{text}", row.content),
        Op::Edit => edit(&row.content, args, text)?,
        Op::Write if args["encoding"] == "base64" => {
            String::from_utf8(STANDARD.decode(text).map_err(|_| INVALID)?).map_err(|_| INVALID)?
        }
        Op::Write => text.to_owned(),
        Op::Rename | Op::Copy => return Err(INVALID),
    };
    if work_files::data::omitted(&content) || !crate::core::editorial::safe_text(&content) {
        return Err(INVALID);
    }
    Ok(content)
}

fn version(row: &Current, op: Op, args: &Value) -> bool {
    if op == Op::Rename {
        args["expected_lock_version"] == row.lock_version
    } else {
        args["expected_revision"] == row.revision
    }
}
fn invalid(err: crate::core::http::ApiError) -> InferenceError {
    if err.status().is_client_error() {
        INVALID
    } else {
        InferenceError::Storage
    }
}

fn copy_key(agent: i32, work: Option<Uuid>, operation: Uuid) -> String {
    match work {
        Some(id) => format!("work-file-create:v1:{agent}:{id}:copy:{operation}"),
        None => format!("agent-file-copy:v1:{agent}:{operation}"),
    }
}

fn copy_input(row: &Current, args: &Value) -> Result<Value, InferenceError> {
    if row.editorial && args["destination"] != "document://" {
        return Err(INVALID);
    }
    Ok(
        json!({"path":if row.editorial{"document://"}else{"data://"},"name":row.title,"content":row.content}),
    )
}

pub(crate) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    work: Option<Uuid>,
    op: Op,
    args: &Value,
    operation: Uuid,
) -> Result<Value, InferenceError> {
    let row = lock(tx, agent, user, work, args).await?;
    if op == Op::Copy {
        let key = copy_key(agent, work, operation);
        let target:Option<Value>=sqlx::query_scalar("SELECT jsonb_build_array(id,revision,lock_version,content_hash,owner_agent_id,deleted_at,share_id)
            FROM public.documents WHERE creation_key=$1 FOR SHARE").bind(key).fetch_optional(&mut **tx).await.map_err(storage)?;
        if target.is_none() {
            work_files::data::validate_creation(tx, copy_input(&row, args)?).await?;
        }
        return Ok(
            json!({"eligible":target.is_none(),"source":row.id,"revision":row.revision,"lock":row.lock_version,
            "hash":row.content_hash,"title":row.title,"share":row.share_id,"work":work,"target":target}),
        );
    }
    let eligible = version(&row, op, args);
    if eligible {
        let change = replacement(&row, op, args)?;
        if op != Op::Rename && row.editorial {
            crate::core::editorial::fragment::parse_fragment(
                &change,
                crate::core::editorial::fragment::Profile::Document,
                true,
            )
            .map_err(|_| INVALID)?;
        } else if op != Op::Rename {
            data::validate_source(tx, &change).await.map_err(invalid)?;
        }
    }
    Ok(
        json!({"eligible":eligible,"id":row.id,"revision":row.revision,"lock":row.lock_version,
      "hash":row.content_hash,"title":row.title,"share":row.share_id,"work":work}),
    )
}

/// A later authorized edit can advance the document again. Preserve the
/// original file, owner, share and Work identities on the sealed effect.
/// The full version and hash are still required before every new write.
pub(crate) fn receipt_scope(snapshot: &mut Value) -> Result<(), InferenceError> {
    let fields = snapshot.as_object_mut().ok_or(DENIED)?;
    for key in ["revision", "lock", "hash", "title"] {
        fields.remove(key);
    }
    if let Some(target) = fields.get_mut("target") {
        // Copy binds its destination as well as the original source.
        let row = target.as_array_mut().filter(|row| row.len() == 7).ok_or(DENIED)?;
        row[1..4].fill(Value::Null);
    }
    Ok(())
}

pub(crate) async fn apply(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    work: Option<Uuid>,
    op: Op,
    args: &Value,
    operation: Uuid,
) -> Result<Value, InferenceError> {
    let row = lock(tx, agent, user, work, args).await?;
    if op == Op::Copy {
        let (created, _) = work_files::data::create_as(
            tx,
            agent,
            work,
            copy_key(agent, work, operation),
            copy_input(&row, args)?,
        )
        .await?;
        return Ok(
            json!({"indexing_status":"excluded","source_uri":args["source"],"uri":created["uri"],"size":created["size"],"moved":false}),
        );
    }
    if !version(&row, op, args) {
        return Err(DENIED);
    }
    let change = replacement(&row, op, args)?;
    let rename = op == Op::Rename;
    if row.editorial {
        let edit = data::native_edit::Edit {
            expected_revision: Some(row.revision),
            expected_lock_version: Some(row.lock_version),
            title: rename.then(|| change.clone()),
            keywords: None,
            payload: None,
            content_type: None,
            media_type: None,
        };
        let editor = data::native_edit::Editor {
            user,
            selected: Some(agent),
            global: false,
        };
        super::text_edit::publish_tool(
            tx,
            &editor,
            row.id,
            edit,
            (!rename).then(|| change.clone()),
            work,
            op == Op::Append,
        )
        .await
        .map_err(invalid)?;
        let (revision, lock_version, size): (i32, i32, i64) = sqlx::query_as(
            "SELECT revision,lock_version,size_bytes FROM public.documents WHERE id=$1",
        )
        .bind(row.id)
        .fetch_one(&mut **tx)
        .await
        .map_err(storage)?;
        return Ok(
            json!({"uri":args["uri"],"operation":op.tool().name.trim_start_matches("file_"),
          "indexing_status":"excluded","state":if rename{"renamed"}else{"written"},
          "size":size,"revision":revision,"lock_version":rename.then_some(lock_version),
          "name":rename.then_some(change),"source_uri":rename.then_some(&args["uri"])}),
        );
    }
    let (revision, lock_version) = if rename {
        sqlx::query_as::<_,(i32,i32)>("UPDATE public.documents SET title=$2,lock_version=lock_version+1,updated_by=NULL,updated_at=clock_timestamp()
            WHERE id=$1 RETURNING revision,lock_version").bind(row.id).bind(&change).fetch_one(&mut **tx).await.map_err(storage)?
    } else if change == row.content {
        (row.revision, row.lock_version)
    } else {
        let normalized = data::validate_source(tx, &change).await.map_err(invalid)?;
        data::reserve_budget(
            tx,
            user,
            row.id,
            i32::try_from(change.len()).map_err(|_| INVALID)?,
        )
        .await
        .map_err(invalid)?;
        let large =
            normalized.chars().count() > data::summary_min_chars(tx).await.map_err(invalid)?;
        let versions=sqlx::query_as::<_,(i32,i32)>("UPDATE public.documents SET content=$2,resource_id=$3,content_hash=$4,size_bytes=$5,
             revision=revision+1, lock_version=lock_version+1, search_text=$2,thumbnail_id=NULL,
             summary_pending=$6 AND (summary_pending OR btrim(coalesce(summary_content,''))=''),updated_by=NULL,updated_at=clock_timestamp()
             WHERE id=$1 RETURNING revision,lock_version").bind(row.id).bind(&change).bind(Uuid::new_v4().to_string())
            .bind(hex::encode(Sha256::digest(&change))).bind(change.len() as i64).bind(large).fetch_one(&mut **tx).await.map_err(storage)?;
        data::revisions::stage_attributed(
            tx,
            row.id,
            versions.0,
            None,
            Some(agent),
            work,
            op == Op::Append,
        )
        .await
        .map_err(storage)?;
        versions
    };
    if lock_version != row.lock_version {
        websocket::notify(
            tx,
            "document.update",
            None,
            json!({"id":row.id,"node_kind":"document","owner_agent_id":agent,
            "owner_user_id":null,"revision":revision,"lock_version":lock_version}),
        )
        .await
        .map_err(|_| InferenceError::Storage)?;
    }
    Ok(
        json!({"uri":args["uri"],"operation":op.tool().name.trim_start_matches("file_"),
      "indexing_status":"excluded","state":if rename{"renamed"}else{"written"},
      "size":if rename{row.content.len()}else{change.len()},"revision":revision,
      "lock_version":rename.then_some(lock_version),"name":rename.then_some(change),"source_uri":rename.then_some(&args["uri"])}),
    )
}

pub(crate) async fn artifact(
    tx: &mut Tx<'_>,
    agent: i32,
    work: Uuid,
    uri: &str,
) -> Result<(String, i32), InferenceError> {
    let id = work_files::uuid(uri.split_once("://").ok_or(INVALID)?.1)?;
    sqlx::query_as("SELECT title,revision FROM public.documents WHERE id=$1 AND owner_agent_id=$2 AND starts_with(creation_key,$3) AND deleted_at IS NULL FOR SHARE")
        .bind(id).bind(agent).bind(format!("work-file-create:v1:{agent}:{work}:"))
        .fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)
}
