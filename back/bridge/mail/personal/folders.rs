//! Folder changes require the web account owner or its agent manager.
//! A message write grant never confers mailbox administration.
use super::*;
use crate::{
    app::connection::resources,
    bridge::mail::{browser::failure, imap::folders::{Edit, Plan, inside}},
};

fn relocate(plan: &Plan, kind: &str, locator: &str) -> Result<Option<String>, ApiError> {
    let message = kind == "mail_message";
    let name = if message {
        // Unknown legacy references cannot resolve through the current IMAP adapter.
        let Ok(name) = search::mailbox(locator) else { return Ok(Some(locator.to_owned())) };
        name
    } else {
        locator.to_owned()
    };
    let sep = plan.delimiter.as_deref();
    if plan.target.as_deref().is_some_and(|to| inside(&name, to, sep)) {
        return Err(ApiError::new(StatusCode::CONFLICT, "Destination already has a mail policy"));
    }
    let Some(from) = plan.source.as_deref().filter(|from| inside(&name, from, sep)) else {
        return Ok(Some(locator.to_owned()));
    };
    let Some(to) = &plan.target else { return Ok(None) };
    let new = format!("{to}{}", &name[from.len()..]);
    if message {
        Ok(Some(search::relocated(locator, &new).map_err(failure)?))
    } else {
        Ok(Some(new))
    }
}

pub(super) async fn change(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(id): Path<i32>,
    Json(input): Json<Edit>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, account, _) = Access::writer(&state, &actor, &headers, id).await?;
    if let Edit::Empty { source, role } = input {
        if !account.allowed.is_empty() && !account.allowed.contains(&source) {
            return Err(unavailable());
        }
        resources::lock_mail_tree(&mut tx, id).await?;
        let emptied = search::empty_special(account.settings, source, role).await.map_err(failure)?;
        resources::remap_mail_shares(&mut tx, id, |kind, locator| {
            let removed = kind == "mail_message" && emptied.contains(locator);
            Ok((!removed).then(|| locator.to_owned()))
        }).await?;
        cache::invalidate(&mut tx, id, false).await?;
        tx.commit().await?;
        return Ok(Json(json!({ "name": emptied.mailbox })));
    }
    if !account.allowed.is_empty() {
        // An exact allowlist is not a namespace: a subtree may include hidden children.
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Restricted mailbox hierarchy"));
    }
    resources::lock_mail_tree(&mut tx, id).await?;
    let folders = account.folders().await?;
    let plan = input.plan(&folders).map_err(failure)?;
    resources::remap_mail_shares(&mut tx, id, |kind, locator| relocate(&plan, kind, locator)).await?;
    let target = plan.target.clone();
    plan.execute(account.settings).await.map_err(failure)?;
    cache::invalidate(&mut tx, id, true).await?;
    tx.commit().await?;
    Ok(Json(json!({ "name": target })))
}
