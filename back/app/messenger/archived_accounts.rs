//! Locally constructed providers and remote accounts verified for this request.
//! Credentials never enter the browse statement.
use crate::{app::connection::messenger_account, core::params::crypto::Encryption};
use sqlx::PgConnection;

/// Resolve account settings inside the same read snapshot as the journal
/// decision. A new snapshot after provider I/O needs a new proof.
pub(crate) async fn archived_accounts(
    db: &mut PgConnection,
    agent: i32,
    encryption: Option<&Encryption>,
    verified: &[VerifiedArchive],
) -> Result<Vec<i32>, sqlx::Error> {
    let accounts = sqlx::query_as::<_, (i32, i32, String, Option<String>, Option<String>)>(
        "SELECT c.id, s.id, s.messenger_config->>'service',
            CASE WHEN s.messenger_config->>'service'='one_bot' THEN s.messenger_config#>>'{settings,platform}'
                 ELSE s.messenger_config#>>'{settings,base_url}' END,
            CASE WHEN s.messenger_config->>'service'='one_bot' THEN listener.protocol_cursors->>'one_bot_archive'
                 ELSE listener.protocol_cursors#>>'{talk_live,account}' END
         FROM public.connections c JOIN public.services s ON s.id=c.service_id
         LEFT JOIN public.messenger_listener_state listener ON listener.connection_id=c.id
         JOIN public.params channels ON channels.name='MESSENGER_ENABLED_CHANNELS'
         WHERE c.agent_id=$1 AND c.active
           AND CASE WHEN pg_input_is_valid(channels.value, 'jsonb')
                    THEN channels.value::jsonb @> jsonb_build_array(s.messenger_config->>'service')
                    ELSE false END
           AND nullif(s.mail_config, 'null'::jsonb) IS NULL
           AND nullif(s.file_share_config, 'null'::jsonb) IS NULL
           AND NOT EXISTS (SELECT FROM public.connections other
               WHERE other.agent_id=$1 AND other.service_id=s.id AND other.active AND other.id<>c.id)
           AND EXISTS(SELECT FROM public.messenger_files f
                      WHERE f.connection_id=c.id AND f.deleted_at IS NULL)
           AND CASE s.messenger_config->>'service'
             WHEN 'one_bot' THEN nullif(s.messenger_config #>> '{settings,platform}','') IS NOT NULL
                  AND jsonb_typeof(s.messenger_config #> '{settings,platform}')='string'
                  AND nullif(s.messenger_config #>> '{param_map,user_id}','') IS NOT NULL
                  AND nullif(s.messenger_config #>> '{param_map,token}','') IS NOT NULL
             WHEN 'nextcloud_talk' THEN rtrim(btrim(s.messenger_config #>> '{settings,base_url}'),'/') <> ''
                  AND jsonb_typeof(s.messenger_config #> '{settings,base_url}')='string'
                  AND nullif(s.messenger_config #>> '{param_map,login}','') IS NOT NULL
                  AND nullif(s.messenger_config #>> '{param_map,password}','') IS NOT NULL
                  AND s.connection_schema->'params'->(s.messenger_config #>> '{param_map,password}')
                      ->>'type'='password'
             ELSE false END",
    )
    .bind(agent)
    .fetch_all(&mut *db)
    .await?;
    let mut admitted = Vec::new();
    for (id, service, protocol, base, receiving_account) in accounts {
        let roles = if protocol == "one_bot" {
            ["user_id", "token"]
        } else {
            ["login", "password"]
        };
        let Some(values) =
            messenger_account::messenger_values_in(db, id, service, agent, &protocol, &roles).await?
        else {
            continue;
        };
        if protocol == "one_bot" && let Some(received) = &receiving_account {
            let (Some(platform), Ok(Some(user))) = (base.as_deref(), values.value("user_id", encryption)) else {
                continue;
            };
            let scope = super::external_ingress::Scope {
                connection_id: id, service_id: service, agent_id: agent, protocol: "one_bot",
            };
            if crate::bridge::one_bot::archive_identity(scope, platform, &user) != *received {
                continue;
            }
        }
        if protocol == "nextcloud_talk" {
            let (Some(base), Ok(Some(login))) = (base, values.value("login", encryption)) else {
                continue;
            };
            if !crate::bridge::nextcloud::talk::archive_matches(
                receiving_account.as_deref(), &base, &login,
            ) {
                continue;
            }
        }
        if roles.iter().all(|role| {
            values
                .value(role, encryption)
                .is_ok_and(|value| value.is_some_and(|text| !text.trim().is_empty()))
        }) {
            admitted.push(id);
        }
    }
    if let Some(key) = encryption {
        for account in verified {
            admitted.extend(match account {
                VerifiedArchive::Telegram(proof) => proof.current(db, agent, key).await?,
                VerifiedArchive::WhatsApp(proof) => proof.current(db, agent, key).await?,
            });
        }
    }
    Ok(admitted)
}

/// Default to no attested accounts for callers outside the library.
pub(crate) fn with_archive_accounts(statement: &str, parameter: &str) -> String {
    statement.replace("/* local archive accounts */ '[]'::jsonb", parameter)
}

/// Only exact single-account Messenger bindings may need a remote identity.
pub(crate) async fn remote_archives(db: &mut PgConnection, agent: i32) -> Result<Vec<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT c.id FROM public.connections c
         JOIN public.services s ON s.id=c.service_id
         JOIN public.params channels ON channels.name='MESSENGER_ENABLED_CHANNELS'
         WHERE c.agent_id=$1 AND c.active AND s.messenger_config->>'service' IN ('telegram','whatsapp')
           AND CASE WHEN pg_input_is_valid(channels.value, 'jsonb')
                    THEN channels.value::jsonb @> jsonb_build_array(s.messenger_config->>'service') ELSE false END
           AND nullif(s.mail_config,'null'::jsonb) IS NULL
           AND nullif(s.file_share_config,'null'::jsonb) IS NULL
           AND NOT EXISTS (SELECT FROM public.connections other
               WHERE other.agent_id=$1 AND other.service_id=s.id AND other.active AND other.id<>c.id)
           AND EXISTS(SELECT FROM public.messenger_files f
                      WHERE f.connection_id=c.id AND f.deleted_at IS NULL)"
    ).bind(agent).fetch_all(db).await
}

pub(crate) enum VerifiedArchive {
    Telegram(crate::bridge::telegram::live::archive::VerifiedArchive),
    WhatsApp(crate::bridge::whatsapp::archive::VerifiedArchive),
}

pub(crate) async fn verify_archive(
    state: &crate::core::http::AppState,
    agent_id: i32,
    connection_id: i32,
    service_id: i32,
    protocol: &str,
) -> Option<VerifiedArchive> {
    let scope = |protocol| super::external_ingress::Scope {
        connection_id,
        service_id,
        agent_id,
        protocol,
    };
    match protocol {
        "telegram" => crate::bridge::telegram::live::archive::verify_archive(state, scope("telegram"))
            .await
            .map(VerifiedArchive::Telegram),
        "whatsapp" => crate::bridge::whatsapp::archive::verify_archive(state, scope("whatsapp"))
            .await
            .map(VerifiedArchive::WhatsApp),
        _ => None,
    }
}
