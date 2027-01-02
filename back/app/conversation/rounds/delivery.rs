use super::*;

pub(super) use crate::app::conversation::delivery::Resolution;
pub(super) async fn resolve(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: RoundPath,
    body: Result<Json<Resolution>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, id, owner) = access(&state, &actor, &headers, path, true).await?;
    let Json(update) = body.map_err(|_| invalid(&headers))?;
    if !matches!(update.decision.as_str(), "DELIVERED" | "SKIPPED")
        || update.evidence.trim().is_empty()
        || update.evidence.contains('\0')
        || update.notification.as_ref().is_some_and(|target| target.attempt_number < 0)
    {
        return Err(invalid(&headers));
    }
    target(&mut tx, id, owner, &headers, true).await?;
    let conflict = || {
        ApiError::new(
            StatusCode::CONFLICT,
            localized(
                &headers,
                [
                    "The delivery changed or verification evidence is insufficient. Refresh the details before trying again.",
                    "La livraison a changé ou la justification est insuffisante. Actualisez le détail avant de réessayer.",
                    "交付状态已更改或验证依据不足。请刷新后重试。",
                ],
            ),
        )
    };
    if !update.record(&mut tx, id, actor.user.id).await? {
        return Err(conflict());
    }
    detail(tx, id, owner, &headers).await
}
