use super::*;
use crate::app::messenger::native_history::summary::Source;

pub(crate) async fn subjects(
    db: &mut PgConnection,
    agent: i32,
    text: &str,
) -> Result<Vec<(Uuid, String)>, InferenceError> {
    sqlx::query("SELECT pg_advisory_xact_lock(38172,$1)")
        .bind(agent)
        .execute(&mut *db)
        .await
        .map_err(|_| InferenceError::Storage)?;
    let names=sqlx::query_as::<_,(Uuid,String)>("SELECT id,coalesce(nullif(metadata->>'display_name_override',''),nullif(metadata->>'display_name',''),regexp_replace(title,'^Contact — ','')) AS name
        FROM public.memory_items WHERE owner_agent_id=$1 AND source_managed AND managed_source_kind='messenger_contact'
          AND deleted_at IS NULL ORDER BY name,id LIMIT 500 FOR SHARE")
        .bind(agent).fetch_all(&mut *db).await.map_err(|_|InferenceError::Storage)?;
    let lower = text.to_lowercase();
    Ok(names
        .into_iter()
        .filter(|(_, name)| {
            !name.trim().is_empty() && name.len() <= 500 && lower.contains(&name.to_lowercase())
        })
        .take(50)
        .collect())
}

/// Only facts that survived the same checks as memory_remember can become
/// durable. A rejected or malformed model answer never falls back to text.
pub(crate) async fn apply(
    db: &mut PgConnection,
    agent: i32,
    work: Uuid,
    source: &Source,
    french: bool,
    subjects: &[(Uuid, String)],
    answer: &Value,
) -> Result<Value, InferenceError> {
    let facts = answer["facts"]
        .as_array()
        .filter(|list| list.len() <= 12)
        .ok_or(INVALID)?;
    let mut results = Vec::new();
    let mut ids = Vec::new();
    for fact in facts {
        let draft = Draft::parse(&json!({"fact":fact}), agent)?;
        if !draft.documents.is_empty()
            || draft
                .contacts
                .iter()
                .any(|(_, id)| !subjects.iter().any(|(known, _)| id == known))
        {
            return Err(INVALID);
        }
        validate_contacts(db, agent, &draft).await?;
        if contact::acquisition::contains_coordinates(db, &draft.fields())
            .await
            .map_err(|_| InferenceError::Storage)?
        {
            results.push(json!({"status":"rejected","memory_id":null,"created":false,"rejection_reason":"contact_coordinates"}));
            continue;
        }
        let result = store(db, agent, work, draft, french, Some(source))
            .await
            .map_err(|_| InferenceError::Storage)?;
        if let Some(item) = result["memory_id"].as_str() {
            let id = Uuid::parse_str(item).map_err(|_| InferenceError::Storage)?;
            sqlx::query("INSERT INTO public.memory_sources(id,item_id,work_id,source_kind,source_ref,excerpt,metadata)
                VALUES(gen_random_uuid(),$1,$2,'work',$3,'','{\"projection_deferred_until_topic\":true}')
                ON CONFLICT(item_id,source_kind,source_ref) DO NOTHING")
                .bind(id).bind(work).bind(format!("work:{work}")).execute(&mut *db).await.map_err(|_|InferenceError::Storage)?;
            ids.push(id);
        }
        results.push(result);
    }
    let linked = !ids.is_empty();
    Ok(
        json!({"acquisition_id":results.first().map(|r|&r["acquisition_id"]),"created":results.iter().any(|r|r["created"]==true),
        "status":if linked{"stored"}else if results.is_empty(){"ignored"}else{"rejected"},
        "memory_id":ids.first(),"memory_ids":ids,"facts":results,"source_associated":linked,"source_kind":linked.then_some("work"),
        "work_associated":linked,"links_created":0,"topic_projection_pending":linked}),
    )
}
