//! Single-action changes on native Text and Data documents. Existing documents
//! require live grants for both principals. A Work retains its own creations.
use super::{
    data_lifecycle as data,
    mcp_reads::{DENIED, Tx, storage},
    mindmap_summary::selections,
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
          "source":schema["properties"]["uri"],"destination":{"enum":["data://","document://","file://"]},
          "overwrite":{"type":"boolean","default":false},"name":{"type":"string","minLength":1}}});
        }
        Op::Rename => {
            schema["required"] = json!(["uri", "name", "expected_lock_version"]);
            schema["properties"] = json!({"uri":schema["properties"]["uri"],"name":{"type":"string","minLength":1,"maxLength":500},
                "expected_lock_version":{"type":"integer","minimum":1}});
        }
        Op::Write => schema["properties"]["encoding"] = json!({"enum":["base64","utf-8"]}),
        Op::Edit => {
            schema["anyOf"] = json!([
                {"required":["start_line","end_line"]},
                {"required":["selector"],"properties":{"selector":{"const":"/nodes"}}}
            ]);
            for key in ["start_line", "end_line"] {
                schema["properties"][key] = json!({"type":"integer","minimum":1});
            }
        }
        Op::Append => {}
    }
    if matches!(op, Op::Write | Op::Edit) {
        schema["properties"]["selector"] = json!({"type":["string","null"]});
        schema["if"] = json!({"required":["selector"],"properties":{"selector":{"type":"string"}}});
        schema["then"] = json!({"properties":{"uri":{"pattern":"^document://"}}});
    }
    schema
}

#[derive(sqlx::FromRow)]
struct Current {
    editorial: bool,
    mindmap: bool,
    metadata: Value,
    media_type: String,
    created_here: bool,
    owner_agent_id: Option<i32>,
    owner_user_id: Option<i32>,
    deletion_protected: bool,
    goal_managed: bool,
    id: Uuid,
    title: String,
    revision: i32,
    lock_version: i32,
    content: String,
    content_hash: String,
    share_id: Uuid,
}

impl Current {
    fn profile(&self) -> crate::core::editorial::fragment::Profile {
        use crate::core::editorial::fragment::Profile;
        if self.deletion_protected {
            Profile::RichText
        } else {
            Profile::Document
        }
    }

    fn bind_owner(&self, agent: i32, mut proof: Value) -> Value {
        // Keep receipts for the original agent-owned case byte-compatible.
        if self.owner_agent_id != Some(agent) || self.owner_user_id.is_some() {
            proof["owner"] = json!([self.owner_agent_id, self.owner_user_id]);
        }
        proof
    }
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
    let copy = args.get("source").is_some();
    if args["selector"].is_string() {
        selections::scope(tx, agent, id).await?;
    }
    let row: Current = sqlx::query_as(
        "SELECT d.document_format='text' AS editorial,d.document_format='mindmap' AS mindmap,d.metadata,d.media_type,
           d.id,d.title,d.revision,d.lock_version,
           d.content,d.content_hash,d.share_id,d.owner_agent_id,d.owner_user_id,d.deletion_protected,
           d.metadata ? 'goal_document_kind' AS goal_managed,
           coalesce(d.owner_agent_id=$2 AND d.owner_user_id IS NULL AND $3::text IS NOT NULL
                      AND starts_with(d.creation_key,$3),false) AS created_here
         FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
         WHERE d.id=$1 AND d.deleted_at IS NULL
           AND s.deleted_at IS NULL AND s.resource_kind='document'
           AND (d.document_format=$4 OR ($4='text' AND d.document_format='mindmap'))
           AND ($5 OR NOT d.read_only) AND d.storage_kind='text' AND d.provider_code='native'
           AND d.format_version=1 AND ((d.document_format='data' AND d.media_type='application/json')
             OR (d.document_format='mindmap' AND d.media_type='application/vnd.galaris.mindmap+json')
             OR (d.document_format='text' AND d.media_type='text/html' AND d.content_profile_version=1))
         FOR UPDATE OF d FOR SHARE OF s")
         .bind(id).bind(agent).bind(work.map(|w|format!("work-file-create:v1:{agent}:{w}:")))
         .bind(kind).bind(copy).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    if !row.created_here {
        let grants = if copy {
            super::live_acl::work_read_subquery()
        } else {
            super::live_acl::work_write_subquery()
        };
        let sql=format!("SELECT acl.allowed FROM (SELECT d.*,s.global_access,s.group_access,false AS orphan_process
            FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id WHERE d.id=$1) candidate
            CROSS JOIN LATERAL ({grants}) acl");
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
        if (row.deletion_protected || row.goal_managed) && args["name"] != row.title {
            return Err(DENIED);
        }
        if !crate::core::editorial::safe_text(args["name"].as_str().ok_or(INVALID)?) {
            return Err(INVALID);
        }
        return data::validated_title(args["name"].as_str().ok_or(INVALID)?)
            .map(str::to_owned)
            .map_err(|_| INVALID);
    }
    let text = args["content"].as_str().ok_or(INVALID)?;
    let content = match op {
        Op::Edit if args["selector"].is_string() => text.to_owned(),
        Op::Edit if row.editorial => {
            use crate::core::editorial::fragment::parse_fragment;
            let blocks = parse_fragment(&row.content, row.profile())
                .map_err(|_| INVALID)?
                .blocks()
                .collect::<Vec<_>>();
            let first = args["start_line"].as_u64().ok_or(INVALID)? as usize;
            let last = args["end_line"].as_u64().ok_or(INVALID)? as usize;
            if first == 0 || first > last || last > blocks.len() {
                return Err(INVALID);
            }
            parse_fragment(text, row.profile()).map_err(|_| INVALID)?;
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
    let content = if let Some(selector) = args["selector"].as_str() {
        if !row.mindmap || !matches!(op, Op::Write | Op::Edit) {
            return Err(INVALID);
        }
        selections::replace(&row.content, selector, &content, op == Op::Edit)?
    } else {
        content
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
    if (row.editorial || row.mindmap) && args["destination"] != "document://" {
        return Err(INVALID);
    }
    Ok(
        json!({"path":if row.editorial || row.mindmap {"document://"}else{"data://"},
            "name":args["name"].as_str().unwrap_or(&row.title),"content":row.content,
            "document_format":row.mindmap.then_some("mindmap")}),
    )
}

#[cfg(target_os = "linux")]
async fn managed_target(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    work: Option<Uuid>,
    operation: Uuid,
) -> Result<(Uuid, std::path::PathBuf), InferenceError> {
    if !crate::app::file_share::managed::allowed(tx, agent, user, true).await? {
        return Err(DENIED);
    }
    let id = Uuid::new_v5(&operation, copy_key(agent, work, operation).as_bytes());
    let root = crate::core::storage::configured_file_root().ok_or(DENIED)?;
    Ok((id, root))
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
        #[cfg(target_os = "linux")]
        if args["destination"] == "file://" {
            use crate::app::file_share::managed;
            let (id, root) = managed_target(tx, agent, user, work, operation).await?;
            let target = if managed::owned_digest(tx, agent, id)
                .await
                .map_err(storage)?
                .is_some()
            {
                let (size, digest, media) = managed::verified_owned(tx, &root, agent, id)
                    .await
                    .map_err(|_| DENIED)?;
                Some(json!([id, agent, size, digest, media]))
            } else {
                crate::core::storage::display_name(args["name"].as_str().unwrap_or(&row.title))
                    .ok_or(INVALID)?;
                None
            };
            return Ok(row.bind_owner(agent,json!({
                "eligible":target.is_none(),"source":row.id,"revision":row.revision,"lock":row.lock_version,
                "hash":row.content_hash,"title":row.title,"share":row.share_id,"work":work,"managed_target":target
            })));
        }
        let key = copy_key(agent, work, operation);
        let target:Option<Value>=sqlx::query_scalar("SELECT jsonb_build_array(id,revision,lock_version,content_hash,owner_agent_id,deleted_at,share_id)
            FROM public.documents WHERE creation_key=$1 FOR SHARE").bind(key).fetch_optional(&mut **tx).await.map_err(storage)?;
        if target.is_none() {
            work_files::data::validate_creation(tx, copy_input(&row, args)?).await?;
        }
        return Ok(row.bind_owner(agent,
            json!({"eligible":target.is_none(),"source":row.id,"revision":row.revision,"lock":row.lock_version,
            "hash":row.content_hash,"title":row.title,"share":row.share_id,"work":work,"target":target}),
        ));
    }
    let eligible = version(&row, op, args);
    if eligible {
        let change = replacement(&row, op, args)?;
        if op != Op::Rename && row.editorial {
            crate::core::editorial::fragment::parse_fragment(
                &change,
                row.profile(),
            )
            .map_err(|_| INVALID)?;
        } else if op != Op::Rename && row.mindmap {
            selections::prepare(tx, change, Some((row.id, &row.metadata))).await?;
        } else if op != Op::Rename {
            data::validate_source(tx, &change).await.map_err(invalid)?;
        }
    }
    Ok(row.bind_owner(
        agent,
        json!({"eligible":eligible,"id":row.id,"revision":row.revision,"lock":row.lock_version,
      "hash":row.content_hash,"title":row.title,"share":row.share_id,"work":work}),
    ))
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
        #[cfg(target_os = "linux")]
        if args["destination"] == "file://" {
            use crate::app::file_share::managed;
            let (id, root) = managed_target(tx, agent, user, work, operation).await?;
            let size = row.content.len();
            let uri = managed::create(
                tx,
                &root,
                managed::Create {
                    id,
                    agent_id: agent,
                    name: args["name"].as_str().unwrap_or(&row.title),
                    media_type: &row.media_type,
                    content: row.content.into_bytes(),
                },
            )
            .await
            .map_err(|error| match error {
                managed::ManagedError::Invalid => INVALID,
                managed::ManagedError::Unavailable => DENIED,
                _ => InferenceError::Storage,
            })?;
            return Ok(
                json!({"indexing_status":"excluded","source_uri":args["source"],
                             "uri":uri,"size":size,"moved":false}),
            );
        }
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
            ..Default::default()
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
    let (change, map_text) = if row.mindmap && !rename {
        let (source, search) =
            selections::prepare(tx, change, Some((row.id, &row.metadata))).await?;
        (source, Some(search))
    } else {
        (change, None)
    };
    let (revision, lock_version) = if rename {
        sqlx::query_as::<_,(i32,i32)>("UPDATE public.documents SET title=$2,lock_version=lock_version+1,updated_by=NULL,updated_at=clock_timestamp()
            WHERE id=$1 RETURNING revision,lock_version").bind(row.id).bind(&change).fetch_one(&mut **tx).await.map_err(storage)?
    } else if change == row.content {
        (row.revision, row.lock_version)
    } else {
        let normalized = if let Some(search) = map_text {
            search
        } else {
            let normalized = data::validate_source(tx, &change).await.map_err(invalid)?;
            data::record_write(
                tx,
                user,
                row.id,
                i32::try_from(change.len()).map_err(|_| INVALID)?,
            )
            .await
            .map_err(invalid)?;
            normalized
        };
        let large =
            normalized.chars().count() > data::summary_min_chars(tx).await.map_err(invalid)?;
        let versions=sqlx::query_as::<_,(i32,i32)>("UPDATE public.documents SET content=$2,resource_id=$3,content_hash=$4,size_bytes=$5,
             revision=revision+1, lock_version=lock_version+1, search_text=$7,thumbnail_id=NULL,
             summary_pending=$6 AND (summary_pending OR btrim(coalesce(summary_content,''))=''),updated_by=NULL,updated_at=clock_timestamp()
             WHERE id=$1 RETURNING revision,lock_version").bind(row.id).bind(&change).bind(Uuid::new_v4().to_string())
            .bind(hex::encode(Sha256::digest(&change))).bind(change.len() as i64).bind(large).bind(if row.mindmap { &normalized } else { &change }).fetch_one(&mut **tx).await.map_err(storage)?;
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
            json!({"id":row.id,"node_kind":"document","owner_agent_id":row.owner_agent_id,
                "owner_user_id":row.owner_user_id,"revision":revision,"lock_version":lock_version}),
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
) -> Result<Option<(String, i32)>, InferenceError> {
    let (scheme, path) = uri.split_once("://").ok_or(INVALID)?;
    if !matches!(scheme, "document" | "data") {
        return Ok(None);
    }
    let id = work_files::uuid(path)?;
    sqlx::query_as("SELECT title,revision FROM public.documents WHERE id=$1 AND owner_agent_id=$2 AND starts_with(creation_key,$3) AND deleted_at IS NULL FOR SHARE")
        .bind(id).bind(agent).bind(format!("work-file-create:v1:{agent}:{work}:"))
        .fetch_optional(&mut **tx).await.map_err(storage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::document::agent_library::tests::{agent, user};

    #[tokio::test]
    #[ignore = "requires synchronized disposable PostgreSQL"]
    async fn postgres_work_amends_shared_documents_only_under_both_current_grants()
    -> Result<(), Box<dyn std::error::Error>> {
        let pool =
            sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL")?).await?;
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT current_database()")
                .fetch_one(&pool)
                .await?,
            "rust_test"
        );
        let mut tx = pool.begin().await?;
        let (human, _) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
        let (observer, _) = user(&mut tx, &["DOCUMENT_EDIT"]).await;
        let actor = agent(&mut tx, human, "Shared editor", false).await;
        let work = Uuid::new_v4();
        let id = Uuid::new_v4();
        let share: Uuid = sqlx::query_scalar(
            "WITH cfg AS (
               INSERT INTO public.share_configs(id,resource_kind)
                 VALUES(gen_random_uuid(),'document') RETURNING id
             )
             INSERT INTO public.documents(id,share_id,share_kind,title,owner_user_id,provider_code,
                 resource_id,content,content_hash,content_profile_version,search_text,deletion_protected)
             SELECT $1,id,'document','Managed title',$2,'native',$1::uuid::text,$3,
                 encode(sha256(convert_to($3,'UTF8')),'hex'),1,'Before',true FROM cfg RETURNING share_id",
        ).bind(id).bind(human).bind("<p>Before</p>").fetch_one(&mut *tx).await?;
        let uri = format!("document://{id}");
        let args = json!({"uri":uri,"expected_revision":1,"content":"<p>After</p>"});
        assert!(
            lock(&mut tx, actor, human, Some(work), &args)
                .await
                .is_err()
        );
        let grant = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO public.share_grants(id,share_id,agent_id,can_write)
                     VALUES($1,$2,$3,true)",
        )
        .bind(grant)
        .bind(share)
        .bind(actor)
        .execute(&mut *tx)
        .await?;
        assert!(
            lock(&mut tx, actor, observer, Some(work), &args)
                .await
                .is_err()
        );
        let operation = Uuid::new_v4();
        let proof = snapshot(
            &mut tx,
            actor,
            human,
            Some(work),
            Op::Write,
            &args,
            operation,
        )
        .await
        .unwrap();
        assert_eq!(proof["owner"], json!([null, human]));
        let result = apply(
            &mut tx,
            actor,
            human,
            Some(work),
            Op::Write,
            &args,
            operation,
        )
        .await
        .unwrap();
        assert_eq!(result["revision"], 2);
        assert!(
            artifact(&mut tx, actor, work, &uri)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            apply(
                &mut tx,
                actor,
                human,
                Some(work),
                Op::Write,
                &args,
                operation
            )
            .await
            .is_err()
        );
        let rename = json!({"uri":uri,"expected_lock_version":2,"name":"Forbidden"});
        assert!(
            snapshot(
                &mut tx,
                actor,
                human,
                Some(work),
                Op::Rename,
                &rename,
                operation
            )
            .await
            .is_err()
        );
        sqlx::query("UPDATE public.share_grants SET can_write=false WHERE id=$1")
            .bind(grant)
            .execute(&mut *tx)
            .await?;
        assert!(
            lock(&mut tx, actor, human, Some(work), &args)
                .await
                .is_err()
        );
        let denied_destination = json!({"source":uri,"destination":"file://"});
        assert!(
            snapshot(
                &mut tx,
                actor,
                human,
                Some(work),
                Op::Copy,
                &denied_destination,
                operation
            )
            .await
            .is_err()
        );
        let copy = json!({"source":uri,"destination":"document://","overwrite":true});
        assert!(lock(&mut tx, actor, human, Some(work), &copy).await.is_ok());
        sqlx::query("DELETE FROM public.share_grants WHERE id=$1")
            .bind(grant)
            .execute(&mut *tx)
            .await?;
        assert!(
            lock(&mut tx, actor, human, Some(work), &copy)
                .await
                .is_err()
        );
        tx.rollback().await?;
        Ok(())
    }
}
