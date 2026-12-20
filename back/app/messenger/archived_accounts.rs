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
    for (protocol, roles) in [
        ("one_bot", ["user_id", "token"]),
        ("nextcloud_talk", ["login", "password"]),
    ] {
        let bindings: Vec<_> = accounts.iter()
            .filter(|(_, _, configured, _, _)| configured == protocol)
            .map(|(id, service, ..)| (*id, *service, agent))
            .collect();
        if bindings.is_empty() {
            continue;
        }
        let settings = messenger_account::messenger_values_many_in(db, &bindings, protocol, &roles).await?;
        for (id, service, configured, base, received) in &accounts {
            if configured != protocol {
                continue;
            }
            let Some(values) = settings.get(id) else { continue };
            let (Ok(Some(user)), Ok(Some(secret))) = (
                values.value(roles[0], encryption),
                values.value(roles[1], encryption),
            ) else {
                continue;
            };
            if user.trim().is_empty() || secret.trim().is_empty() {
                continue;
            }
            let bound = match protocol {
                "one_bot" => {
                    let scope = super::external_ingress::Scope {
                        connection_id: *id, service_id: *service, agent_id: agent, protocol,
                    };
                    received.as_ref().is_none_or(|identity| base.as_deref().is_some_and(|platform|
                        crate::bridge::one_bot::archive_identity(scope, platform, &user) == *identity
                    ))
                }
                _ => base.as_deref().is_some_and(|base| {
                    crate::bridge::nextcloud::talk::archive_matches(received.as_deref(), base, &user)
                }),
            };
            if bound {
                admitted.push(*id);
            }
        }
    }
    admitted.extend(verified_archives(db, agent, encryption, verified).await?);
    Ok(admitted)
}

/// Resolve remote proofs against the caller's current account snapshot.
/// Reuse local IDs only when they were resolved in this same snapshot.
pub(crate) async fn verified_archives(
    db: &mut PgConnection,
    agent: i32,
    encryption: Option<&Encryption>,
    verified: &[VerifiedArchive],
) -> Result<Vec<i32>, sqlx::Error> {
    let mut admitted = Vec::new();
    if let Some(key) = encryption {
        let mut telegram = Vec::new();
        let mut whatsapp = Vec::new();
        for account in verified {
            match account {
                VerifiedArchive::Telegram(proof) => telegram.push(proof),
                VerifiedArchive::WhatsApp(proof) => whatsapp.push(proof),
            }
        }
        admitted.extend(crate::bridge::telegram::live::archive::VerifiedArchive::current_many(
            db, agent, key, &telegram,
        ).await?);
        admitted.extend(crate::bridge::whatsapp::archive::VerifiedArchive::current_many(
            db, agent, key, &whatsapp,
        ).await?);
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
