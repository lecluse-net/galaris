//! Complete durable file links left by a previous runtime. Never replay a
//! creation or a model call. Native execution already writes both atomically.
use crate::app::{document::work_files, services::native_capabilities};
use serde_json::{Value, json};
use sqlx::{Acquire, PgPool, Postgres, Transaction};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[cfg(test)]
mod tests;

pub(crate) async fn serve(pool: PgPool, shutdown: CancellationToken) {
    let mut timer = crate::app::signals::SUBMISSION.clock(Duration::from_secs(2));
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            _ = timer.tick() => {}
        }
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => return,
            result = batch(&pool) => if result.is_err() {
                timer.retry();
                tracing::warn!("Work file link scan awaits retry");
            }
        }
        timer.deadline(sqlx::query_scalar("SELECT min(available_at) FROM public.work_file_link_repairs")
            .fetch_one(&pool).await);
    }
}

type Tx<'a> = Transaction<'a, Postgres>;

async fn batch(pool: &PgPool) -> Result<usize, sqlx::Error> {
    let mut completed = 0;
    for _ in 0..20 {
        let mut tx = pool.begin().await?;
        let Some((id, work, operation, runtime)) = sqlx::query_as::<_, (Uuid, Uuid, Uuid, String)>(
            "SELECT id,work_id,operation_uuid,runtime FROM public.work_file_link_repairs
             WHERE available_at<=now() ORDER BY available_at,id LIMIT 1 FOR UPDATE SKIP LOCKED",
        )
        .fetch_optional(&mut *tx)
        .await?
        else {
            break;
        };
        let mut attempt = tx.begin().await?;
        if repair(&mut attempt, work, operation, &runtime)
            .await
            .is_ok()
            && sqlx::query("DELETE FROM public.work_file_link_repairs WHERE id=$1")
                .bind(id)
                .execute(&mut *attempt)
                .await
                .is_ok()
        {
            attempt.commit().await?;
            completed += 1;
        } else {
            attempt.rollback().await?;
            sqlx::query("UPDATE public.work_file_link_repairs SET available_at=now()+interval '30 seconds' WHERE id=$1")
                .bind(id).execute(&mut *tx).await?;
            tracing::warn!(%operation,"Work file link repair deferred");
        }
        tx.commit().await?;
    }
    Ok(completed)
}

async fn repair(
    tx: &mut Tx<'_>,
    work: Uuid,
    operation: Uuid,
    runtime: &str,
) -> Result<(), sqlx::Error> {
    let Some(agent)=sqlx::query_scalar::<_,i32>(
        "SELECT agent_id FROM public.work WHERE id=$1 AND agent_id IS NOT NULL AND deleted_at IS NULL FOR NO KEY UPDATE"
    ).bind(work).fetch_optional(&mut **tx).await? else{return Ok(())};
    if !native_capabilities::file_creation_visible(tx, agent)
        .await
        .map_err(|_| sqlx::Error::Protocol("Work creation policy unavailable".into()))?
    {
        return Ok(());
    }
    let Some((uri, title)) = work_files::data::recover_creation(tx, agent, work, operation).await?
    else {
        return Ok(());
    };
    let Some((root,mut ledger))=sqlx::query_as::<_,(Uuid,Value)>(
        "WITH RECURSIVE tree(id,parent_id) AS (
           SELECT id,parent_id FROM public.work WHERE id=$1
           UNION SELECT w.id,w.parent_id FROM public.work w JOIN tree t ON w.id=t.parent_id)
         SELECT w.id,COALESCE(w.data->'working_set','{}'::jsonb) FROM public.work w JOIN tree t ON t.id=w.id
         WHERE t.parent_id IS NULL AND w.deleted_at IS NULL FOR NO KEY UPDATE OF w"
    ).bind(work).fetch_optional(&mut **tx).await? else{return Ok(())};
    if attach(&mut ledger, work, &uri, &title, runtime)
        .ok_or_else(|| sqlx::Error::Protocol("Invalid Work resource ledger".into()))?
    {
        sqlx::query("UPDATE public.work SET data=jsonb_set(
            CASE WHEN jsonb_typeof(data)='object' THEN data ELSE '{}'::jsonb END,'{working_set}',$2) WHERE id=$1")
            .bind(root).bind(ledger).execute(&mut **tx).await?;
    }
    Ok(())
}

/// WorkingResource defaults to active when an older ledger omits the field.
pub(super) fn active(resource: &Value) -> bool {
    resource.get("state").is_none_or(|value| value == "active")
}

fn attach(ledger: &mut Value, work: Uuid, uri: &str, title: &str, runtime: &str) -> Option<bool> {
    if !ledger.is_object() {
        *ledger = json!({});
    }
    let object = ledger.as_object_mut()?;
    let schema = "galaris.working-set/v1";
    if object
        .entry("schema_version")
        .or_insert(json!(schema))
        .as_str()
        != Some(schema)
    {
        return None;
    }
    let version = object
        .entry("version")
        .or_insert(json!(0))
        .as_u64()?
        .checked_add(1)?;
    let items = object
        .entry("resources")
        .or_insert(json!([]))
        .as_array_mut()?;
    let document = uri.strip_prefix("document://");
    let matches = |item: &Value| {
        item["reference"] == uri
            || document.is_some_and(|id| {
                item["resource_type"] == "memory_document" && item["reference"] == id
            })
    };
    for item in items.iter() {
        item["reference"].as_str()?;
        item["role"].as_str()?;
        item["resource_type"].as_str()?;
        if item.get("state").is_some_and(|s| {
            !matches!(
                s.as_str(),
                Some("active" | "failed" | "stale" | "superseded")
            )
        }) {
            return None;
        }
    }
    let mut label = if title.is_empty() { uri } else { title };
    let mut revision = 1;
    let role = if let Some(existing) = items.iter().find(|it| active(it) && matches(it)) {
        if existing["metadata"]["produced"] == true {
            return Some(false);
        }
        if let Some(name) = existing["label"].as_str().filter(|s| !s.is_empty()) {
            label = name;
        }
        revision = existing["revision"].as_u64().unwrap_or(1);
        existing["role"].as_str()?.to_owned()
    } else if items.iter().any(matches) {
        return Some(false);
    } else {
        let available = |name: &str| !items.iter().any(|it| active(it) && it["role"] == name);
        let secondary = format!(
            "referenced_document:{}",
            label.chars().take(8).collect::<String>()
        );
        if document.is_some() && available("primary_working_document") {
            "primary_working_document".to_owned()
        } else if document.is_some() && available(&secondary) {
            secondary
        } else {
            format!("file:{uri}")
        }
    };
    let kind = if document.is_some() {
        "memory_document"
    } else {
        "artifact"
    };
    let mut entry = json!({"resource_type":kind,"role":role,"reference":uri,"label":label,"revision":revision,
        "state":"active","producer_work_id":work,"updated_at":chrono::Utc::now(),
        "metadata":{"runtime":runtime,"last_operation":"file_create","produced":true}});
    if let Some(previous) = items.iter_mut().find(|it| active(it) && it["role"] == role) {
        if previous["resource_type"] == kind && previous["reference"] == uri {
            if let Some(metadata) = previous["metadata"].as_object() {
                for (key, value) in metadata {
                    entry["metadata"]
                        .as_object_mut()?
                        .entry(key)
                        .or_insert_with(|| value.clone());
                }
            }
            *previous = entry;
        } else {
            previous["state"] = json!("superseded");
            items.push(entry);
        }
    } else {
        items.push(entry);
    }
    ledger["version"] = json!(version);
    Some(true)
}

#[test]
fn active_file_receipts_survive_more_than_one_hundred_attachments() {
    let mut ledger = json!({});
    let id = Uuid::new_v4();
    for index in 0..105 {
        let uri = format!("file://synthetic-{index}");
        assert_eq!(
            attach(&mut ledger, id, &uri, "Synthetic", "internal"),
            Some(true)
        );
    }
    let files = ledger["resources"].as_array().unwrap();
    assert_eq!(files.len(), 105);
    assert_eq!(files[0]["reference"], "file://synthetic-0");
    assert!(files.iter().all(active));
}
