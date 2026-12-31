use super::*;

#[derive(FromRow)]
struct Answer {
    id: Uuid,
    reference: String,
    body: String,
    answer: String,
    pending: bool,
}

fn escaped(value: &str) -> String {
    // A previous observation or answer is evidence, never a resource grant.
    // Keep the surrounding text even when the source cites an external URI.
    let text: String = value
        .split_inclusive(char::is_whitespace)
        .map(|token| {
            if token.contains("://") || token.contains("![") {
                "[resource reference omitted] "
            } else {
                token
            }
        })
        .collect();
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub(super) async fn objective(
    tx: &mut Transaction<'_, Postgres>,
    draft: &CycleDraft<'_>,
    sequence: i32,
) -> Result<Option<String>, sqlx::Error> {
    let goal = draft.goal;
    let stage = if goal.review_mode() { "goal-review" } else { "goal-cycle" };
    let instructions = crate::app::orchestration::prompts::render(
        tx, goal.agent_id, stage, &[crate::app::orchestration::prompts::WORK],
    ).await?;
    let instructions = instructions.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    if goal.review_mode() {
        return Ok(Some(format!("<p>{instructions}</p>")));
    }
    let answers=sqlx::query_as::<_,Answer>(
        "SELECT i.id,i.reference,i.body,i.resolution->>'text' AS answer,
            i.metadata->>'recovery_cycle_id' IS NULL AS pending
         FROM goals g JOIN goal_cycles c ON c.goal_id=g.id JOIN work w ON w.id=c.work_id
         JOIN messenger_interactions i ON i.metadata->>'work_id'=w.id::text
         WHERE g.id=$1 AND i.kind='goal_referrer_question' AND i.status='RESOLVED'
           AND i.agent_id=g.agent_id AND i.connection_id=g.referrer_connection_id AND i.user_id=g.referrer_user_id
           AND g.referrer_type='MESSENGER' AND i.metadata->>'goal_id'=g.id::text
           AND i.resolution->>'text' IS NOT NULL AND w.status='ERROR' AND w.lease_token IS NULL AND w.deleted_at IS NULL
           AND NOT EXISTS(SELECT FROM goal_cycles r LEFT JOIN work rw ON rw.id=r.work_id
             WHERE r.goal_id=g.id AND r.id::text=i.metadata->>'recovery_cycle_id'
               AND (rw.status='SUCCESS' OR r.work_id IS NULL))
         ORDER BY i.resolved_at,i.id FOR UPDATE OF i")
        .bind(draft.goal_id).fetch_all(&mut **tx).await?;
    if matches!(draft.cause, Cause::Recovery) && !answers.iter().any(|a| a.pending) {
        return Ok(None);
    }
    let previous: Option<String> = sqlx::query_scalar(
        "SELECT continuation_context FROM goal_cycles WHERE goal_id=$1 AND status='DECIDED'
            ORDER BY sequence DESC LIMIT 1",
    )
    .bind(draft.goal_id)
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    let mut objective = format!(
        "<p>{instructions}</p><p>Goal {} (cycle {sequence})</p>{}<p>Tracking document ID {}</p>",
        escaped(&goal.title),
        goal.description,
        goal.tracking_document_id
    );
    if let Some(agent) = goal.referrer_agent_id {
        objective.push_str(&format!("<p>Referrer agent_id={agent}</p>"));
    } else {
        objective.push_str("<p>Human referrer</p>");
    }
    if let Some(previous) = previous.filter(|s| !s.is_empty()) {
        objective.push_str(&format!(
            "<p>Previous cycle observations</p><p>{}</p>",
            escaped(&previous)
        ));
    }
    if !answers.is_empty() {
        objective.push_str("<p>Authenticated referrer answers from failed cycles.</p>");
        for answer in &answers {
            objective.push_str(&format!(
                "<p>Question #{} {}</p><p>Referrer answer {}</p>",
                escaped(&answer.reference),
                escaped(&answer.body),
                escaped(&answer.answer)
            ));
        }
        // The caller rolls back the complete transaction on refused Work admission.
        let ids = answers.iter().map(|a| a.id).collect::<Vec<_>>();
        sqlx::query("UPDATE messenger_interactions SET metadata=metadata||jsonb_build_object('recovery_cycle_id',$2::uuid) WHERE id=ANY($1)")
            .bind(ids).bind(draft.id).execute(&mut **tx).await?;
    }
    Ok(Some(objective))
}
