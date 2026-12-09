//! Configuration-only projection; no authentication or transport is attempted.

use serde_json::Value;
use sqlx::PgConnection;

use crate::core::params;

pub(crate) async fn has_configured_messaging(
    db: &mut PgConnection,
    owner: Option<i32>,
) -> Result<bool, sqlx::Error> {
    let channels = params::stored_value_in(&mut *db, "MESSENGER_ENABLED_CHANNELS")
        .await?
        .map_or_else(
            || vec![Value::from("internal")],
            |raw| serde_json::from_str::<Vec<Value>>(&raw).unwrap_or_default(),
        );
    let configured: Vec<(Option<String>, bool)> = sqlx::query_as(
        "SELECT DISTINCT service.messenger_config->>'service',
                COALESCE(service.mail_config <> 'null'::jsonb, false)
         FROM public.services service
         WHERE (service.messenger_config IS NOT NULL OR service.mail_config IS NOT NULL)
           AND EXISTS (
               SELECT FROM public.connections connection
               JOIN public.agents agent ON agent.id = connection.agent_id
               WHERE connection.service_id = service.id AND connection.active
                 AND ($1::integer IS NULL OR (agent.user_id = $1 AND agent.deleted_at IS NULL))
           )",
    )
    .bind(owner)
    .fetch_all(db)
    .await?;
    Ok(configured
        .iter()
        .any(|(service, has_mail)| bridge_configured(service.as_deref(), *has_mail, &channels)))
}

fn bridge_configured(service: Option<&str>, has_mail: bool, channels: &[Value]) -> bool {
    // Historical Service records can use the same aliases as the canonical
    // Python resolver; the instance setting itself stores canonical names.
    let Some(service) = service.filter(|service| !service.is_empty()) else {
        return has_mail;
    };
    let kind = service.trim().to_lowercase().replace(['-', ' '], "_");
    let kind = kind.strip_prefix("messenger.").unwrap_or(&kind);
    let kind = match kind {
        "nextcloud" | "talk" => "nextcloud_talk",
        "wa" => "whatsapp",
        "onebot" => "one_bot",
        _ => kind,
    };
    kind == "mail"
        || matches!(
            kind,
            "internal" | "matrix" | "nextcloud_talk" | "one_bot" | "telegram" | "whatsapp"
        ) && channels
            .iter()
            .any(|channel| channel.as_str() == Some(kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_channels_preserve_aliases_and_the_independent_mail_protocol() {
        let channels = vec![Value::from("nextcloud_talk"), Value::from("unknown")];
        assert!(bridge_configured(
            Some("Messenger.Nextcloud-Talk"),
            false,
            &channels
        ));
        assert!(bridge_configured(Some("talk"), false, &channels));
        assert!(!bridge_configured(Some("telegram"), false, &channels));
        assert!(!bridge_configured(Some("unknown"), true, &channels));
        assert!(bridge_configured(Some("mail"), false, &[]));
        assert!(bridge_configured(None, true, &[]));
        assert!(!bridge_configured(None, false, &[]));
    }
}
