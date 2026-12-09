//! Register the built-in Console account definition on fresh databases.
//! Existing definitions, defaults and encrypted credentials are left intact.

use serde_json::{Map, Value, json};
use sqlx::PgConnection;

use crate::core::dbadmin::DbAdminError;

pub(super) async fn synchronize(db: &mut PgConnection) -> Result<(), DbAdminError> {
    let fields = [
        (
            "code_runtime_port",
            "integer",
            false,
            "",
            "Prepared external IDE broker loopback port (SSH PermitOpen required)",
        ),
        (
            "code_runtime_token",
            "password",
            false,
            "",
            "Prepared external IDE broker credential; never sent to the browser",
        ),
        (
            "host",
            "string",
            true,
            "",
            "SSH server DNS name or IP address",
        ),
        ("port", "integer", true, "22", "SSH server port"),
        ("username", "string", true, "", "Dedicated Unix user"),
        ("private_key", "password", true, "", "OpenSSH private key"),
        (
            "private_key_passphrase",
            "password",
            false,
            "",
            "Optional private-key passphrase",
        ),
        (
            "known_host_key",
            "password",
            true,
            "",
            "Pinned SSH host public key or known_hosts entry",
        ),
        (
            "connect_timeout_s",
            "integer",
            false,
            "10",
            "SSH connection timeout in seconds",
        ),
        (
            "command_timeout_s",
            "integer",
            false,
            "300",
            "Default command timeout in seconds",
        ),
    ];
    let parameters = fields.into_iter().enumerate().map(
        |(order, (name, kind, required, default, description))| (name.to_owned(), json!({
            "type":kind, "required":required, "default":default, "description":description,
            "label":format!("services.connectionParamLabels.{name}"), "order":order, "options":[], "builtin":true,
        }))
    ).collect::<Map<String, Value>>();
    sqlx::query(
        "INSERT INTO public.services (code,label,description,connection_schema,global_params)
         SELECT 'console','Console SSH','Manage a configured SSH account with pinned host verification.',$1,$2
         WHERE NOT EXISTS (SELECT FROM public.services WHERE code='console')
         ON CONFLICT (code) DO NOTHING",
    ).bind(json!({"params":parameters})).bind(json!({
        "port":{"value":"22","forced":false},
        "connect_timeout_s":{"value":"10","forced":false},
        "command_timeout_s":{"value":"300","forced":false},
    })).execute(db).await?;
    Ok(())
}
