//! Browser schemes combine the acting agent's live connections and the
//! signed-in user's domain privileges. Never disclose account parameters.
use super::access;
use crate::{
    app::console::ConsoleFiles,
    core::{
        authorize,
        http::{ApiError, AppState},
        user::Actor,
    },
};
use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/file-share/bridges", get(bridges))
        .route("/api/file-share/browser/schemes", get(schemes))
}

pub(crate) fn bridge_protocols() -> Vec<(&'static str, &'static str)> {
    vec![
        ("affine", "AFFiNE (blobs)"),
        #[cfg(webdav)]
        (env!("WEB_DAV_PROTOCOL"), env!("WEB_DAV_LABEL")),
        ("samba", "Samba / SMB 2–3"),
    ]
}

fn protocol(service: &str, label: &str) -> Value {
    let param = |key: &str, label: &str, required: bool| json!({"key":key,"label":label,"required":required,"type":if key=="password"{"password"}else{"string"}});
    let params = match service {
        "affine" => vec![
            param("email", "AFFiNE account email", true),
            param("password", "AFFiNE password", true),
        ],
        "samba" => vec![
            param("login", r"Login (DOMAIN\user or user)", true),
            param("password", "Password", true),
            param("encrypt", "Require SMB 3 encryption (true/false)", false),
        ],
        _ => vec![
            param("login", "Login", true),
            param("password", "Password", true),
        ],
    };
    let mut modes = vec!["excluded", "known_uris"];
    if crate::modules::SHARED_FILES.contains(&service) {
        modes.push("recursive");
    }
    json!({"service":service,"label":label,"params":params,"supports_share":Some(service)==option_env!("WEB_DAV_PROTOCOL"),"indexing_modes":modes})
}

async fn bridges(
    State(state): State<AppState>,
    actor: Actor,
) -> Result<Json<Vec<Value>>, ApiError> {
    if !authorize::check_any(&state.pool, &actor, &["SERVICE_ACCESS", "SERVICE_EDIT"]).await? {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Service privilege required",
        ));
    }
    static BUILT_INS: std::sync::LazyLock<Vec<Value>> = std::sync::LazyLock::new(|| {
        bridge_protocols().into_iter().map(|(code, label)| protocol(code, label)).collect()
    });
    let mut list = BUILT_INS.clone();
    for (code, label) in crate::app::plugin::active_file_protocols(&state.pool).await? {
        list.push(json!({"service":code,"label":label,"supports_share":false,"params":[{"key":"token","type":"password","label":"Token","required":true}],"indexing_modes":["excluded"]}));
    }
    Ok(Json(list))
}

const FILE: &[&str] = &["FILE_ACCESS", "FILE_EDIT"];
const DOCUMENT: &[&str] = &[
    "DOCUMENT_ACCESS",
    "DOCUMENT_EDIT",
    "DOCUMENT_ADMIN",
    "DATASET_READ",
    "DATASET_EDIT",
    "DATASET_ADMIN",
];
const MEMORY: &[&str] = &["MEMORY_ACCESS", "MEMORY_EDIT", "MEMORY_ADMIN"];
const BUSINESS: &[&str] = &[
    "CONTACT_ACCESS",
    "CONTACT_EDIT",
    "CODE_ACCESS",
    "CALENDAR_ACCESS",
    "CALENDAR_EDIT",
    "TOPIC_ACCESS",
    "AGENT_ACCESS",
    "AGENT_EDIT",
    "PROCESS_READ",
    "PROCESS_EDIT",
    "PROCESS_ADMIN",
    "WORK_ACCESS",
    "WORK_EDIT",
    "CONVERSATION_ACCESS",
    "CONVERSATION_CONTROL",
    "VOICE_HISTORY_ACCESS",
    "VOICE_HISTORY_CONTROL",
    "GOAL_ACCESS",
    "GOAL_EDIT",
    "PROJECT_ACCESS",
    "PROJECT_EDIT",
    "SKILL_ACCESS",
    "SKILL_EDIT",
];
const MAIL: &[&str] = &["MAIL_ACCESS", "MAIL_EDIT"];
use crate::app::file_share::locator::{MUTABLE, NAMED_FILES};
const MESSENGER: &[&str] = &["copy", "info", "list", "read", "search", "write"];

fn native(code: &str, label: &str, example: &str, caps: &[&str]) -> Value {
    json!({"scheme":code,"label":label,"label_code":format!("scheme_{code}"),"example":example,"capabilities":caps,"native":true,"root_listable":true,"recommended_listing_limit":null,"file_indexing_mode":"excluded"})
}

#[derive(sqlx::FromRow)]
struct Target {
    code: String,
    label: String,
    protocol: String,
    messenger: bool,
    indexing: String,
}

impl Target {
    async fn visible(
        db: &mut sqlx::PgConnection,
        agent: i32,
        files: bool,
        mail: bool,
    ) -> Result<Vec<Self>, sqlx::Error> {
        if !files && !mail {
            return Ok(Vec::new());
        }
        static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
            super::catalogue_binding::targeted_sql() + "
            SELECT DISTINCT ON (s.code) s.code,coalesce(nullif(s.label,''),s.code) AS label,
             CASE WHEN jsonb_typeof(s.mail_config)='object' AND coalesce(s.file_share_config->>'service','mail')='mail'
                  THEN 'mail' ELSE coalesce(s.file_share_config->>'service','') END AS protocol,
             coalesce(s.messenger_config->>'service' =ANY($4::text[]),false) AS messenger,
             coalesce(b.indexing_mode,'excluded') AS indexing
            FROM public.connections c JOIN public.services s ON s.id=c.service_id
            LEFT JOIN live_bindings b ON b.connection_id=c.id
            WHERE c.active AND c.agent_id=$1 AND s.code NOT IN ('console','file','document','data','galaris','memory','https','http')
              AND CASE WHEN s.code='mail' THEN $3::bool ELSE $2::bool END
            ORDER BY s.code,c.id"
        });
        sqlx::query_as(SQL.as_str())
            .bind(agent)
            .bind(files)
            .bind(mail)
            .bind(crate::modules::MESSAGING)
            .fetch_all(db)
            .await
    }

    fn description(&self, signed_files: bool) -> Option<Value> {
        let protocol = self.protocol.as_str();
        let mut caps = match protocol {
            kind if crate::modules::SHARED_FILES.contains(&kind) => MUTABLE.to_vec(),
            "affine" => vec!["copy", "create", "info", "read", "write"],
            "mail" => NAMED_FILES.to_vec(),
            _ if signed_files => NAMED_FILES.to_vec(),
            _ => vec![],
        };
        let files = !caps.is_empty();
        if self.messenger {
            for cap in MESSENGER {
                if !caps.contains(cap) {
                    caps.push(*cap)
                }
            }
        }
        if caps.is_empty() {
            return None;
        }
        let path = match protocol {
            "affine" => "<workspace-id>/<blob-key>",
            "mail" => "attachment/<message-ref>/<part-id>/file.ext",
            _ if files => "path/file.ext",
            _ => "<room-id>/<attachment-id>",
        };
        let mode = match self.indexing.as_str() {
            "recursive" if crate::modules::SHARED_FILES.contains(&protocol) => "recursive",
            "known_uris" if files => "known_uris",
            _ => "excluded",
        };
        Some(
            json!({"scheme":self.code,"label":self.label,"label_code":null,"example":format!("{}://{path}",self.code),
 "capabilities":caps,"native":false,"root_listable":files,"file_indexing_mode":mode,
 "recommended_listing_limit":(protocol=="samba").then_some(500)}),
        )
    }
}

/// Use the same scheme descriptions as the browser. A root must resolve
/// to one account without disambiguating a mailbox or a conversation.
pub(super) async fn connected_roots(
    db: &mut sqlx::PgConnection, agent: i32,
) -> Result<Vec<Value>, sqlx::Error> {
    let mut roots = Vec::new();
    for target in Target::visible(db, agent, true, false).await? {
        let uri = format!("{}://", target.code);
        if super::connected::binding(db, agent, &uri).await?.is_some()
            && let Some(description) = target.description(target.protocol.contains('.'))
        {
            roots.push(description);
        }
    }
    Ok(roots)
}

#[derive(Deserialize)]
struct Agent {
    agent_id: i32,
}
async fn schemes(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Query(Agent { agent_id: agent }): Query<Agent>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let all = [FILE, DOCUMENT, MEMORY, BUSINESS, MAIL].concat();
    let (mut db, grants) = access::for_agent_with_grants(&state, &actor, &headers, agent, &all, &[]).await?;
    let mut list = BTreeMap::<String, Value>::new();
    if access::any(&grants, MEMORY) {
        list.insert(
            "memory".into(),
            native(
                "memory",
                "Galaris memory",
                "memory://<uuid>",
                &["copy", "info", "read", "search"],
            ),
        );
    }
    if access::any(&grants, DOCUMENT) {
        list.insert(
            "document".into(),
            native(
                "document",
                "Galaris document",
                "document://<uuid>",
                &[
                    "create", "delete", "list", "rename", "append", "copy", "edit", "info", "read",
                    "search", "write",
                ],
            ),
        );
    }
    if access::any(&grants, BUSINESS) {
        let mut caps = vec![
            "copy", "info", "list", "read", "search", "create", "delete", "edit", "write",
        ];
        let management = crate::app::file_share::providers::services::native_capabilities::has_management_scope(
            &mut db, agent, "skills",
        ).await?;
        if management {
            caps.extend(["append", "move"]);
        }
        list.insert(
            "galaris".into(),
            native(
                "galaris",
                "Galaris business resources",
                "galaris://work/<uuid>",
                &caps,
            ),
        );
    }
    let files = access::any(&grants, FILE);
    let mail = access::any(&grants, MAIL);
    if files {
        list.insert(
            "file".into(),
            native(
                "file",
                "Galaris managed file",
                "file://<uuid>",
                &["create", "info", "list", "read", "copy"],
            ),
        );
        list.insert(
            "https".into(),
            native(
                "https",
                "Public HTTPS resource",
                "https://example.org/files/report.pdf",
                &["copy", "info", "read"],
            ),
        );
        if let Some((_, _, mode)) =
            ConsoleFiles::open_for_agent(&mut db, agent, state.encryption.as_deref(), false).await?
        {
            let mut console = native(
                "console",
                "Local files (SSH console home)",
                "console://reports/result.pdf",
                MUTABLE,
            );
            if mode == "known_uris" {
                console["file_indexing_mode"] = json!(mode);
            }
            list.insert("console".into(), console);
        }
    }
    let targets = Target::visible(&mut db, agent, files, mail).await?;
    db.commit().await?;
    let plugins: Vec<String> = if targets.iter().any(|t| {
        !matches!(
            t.protocol.as_str(),
            "" | "mail"
        ) && !crate::modules::FILE_PROTOCOLS.contains(&t.protocol.as_str())
    }) {
        crate::app::plugin::active_file_protocols(&state.pool)
            .await?
            .into_iter()
            .map(|(code, _)| code)
            .collect()
    } else {
        Vec::new()
    };
    for target in targets {
        if let Some(value) = target.description(plugins.contains(&target.protocol)) {
            list.insert(target.code, value);
        }
    }
    Ok(Json(list.into_values().collect()))
}

#[cfg(test)]
#[path = "tests/discovery/mod.rs"]
mod tests;
