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
        ("nextcloud", "Nextcloud (WebDAV + sharing)"),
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
    if matches!(service, "samba" | "nextcloud") {
        modes.push("recursive");
    }
    json!({"service":service,"label":label,"params":params,"supports_share":service=="nextcloud","indexing_modes":modes})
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
use crate::bridge::file_locator::{MUTABLE, NAMED_FILES};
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
             coalesce(s.messenger_config->>'service' IN ('internal','matrix','nextcloud_talk','telegram','one_bot','whatsapp'),false) AS messenger,
             coalesce(b.indexing_mode,'excluded') AS indexing
            FROM public.connections c JOIN public.services s ON s.id=c.service_id
            LEFT JOIN live_bindings b ON b.connection_id=c.id
            WHERE c.active AND c.agent_id=$1 AND s.code NOT IN ('console','file','document','data','galaris','memory','https','http')
              AND CASE WHEN s.code='mail' THEN $3::bool ELSE $2::bool END
            ORDER BY s.code,c.id"
        });
        sqlx::query_as(&SQL)
            .bind(agent)
            .bind(files)
            .bind(mail)
            .fetch_all(db)
            .await
    }

    fn description(&self, signed_files: bool) -> Option<Value> {
        let protocol = self.protocol.as_str();
        let mut caps = match protocol {
            "nextcloud" | "samba" => MUTABLE.to_vec(),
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
            "recursive" if matches!(protocol, "nextcloud" | "samba") => "recursive",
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
        let management = crate::app::services::native_capabilities::has_management_scope(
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
            "" | "affine" | "nextcloud" | "samba" | "mail"
        )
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
mod tests {
    use super::*;
    #[test]
    fn mixed_protocols_publish_only_supported_capabilities() {
        let mut target = Target {
            code: "fixture".into(),
            label: "Example".into(),
            protocol: "samba".into(),
            messenger: true,
            indexing: "recursive".into(),
        };
        let value = target.description(false).unwrap();
        assert_eq!(value["recommended_listing_limit"], 500);
        assert_eq!(value["file_indexing_mode"], "recursive");
        assert_eq!(value["capabilities"], json!(MUTABLE));
        target.protocol.clear();
        let journal = target.description(false).unwrap();
        assert_eq!(journal["file_indexing_mode"], "excluded");
        assert_eq!(journal["root_listable"], false);
        assert_eq!(journal["capabilities"], json!(MESSENGER));
        target.messenger = false;
        assert!(target.description(false).is_none());
    }

    #[tokio::test]
    #[ignore = "requires synchronized disposable PostgreSQL"]
    async fn postgres_file_discovery_separates_service_configuration_from_scoped_browser_access() {
        use crate::app::file_share::test_support::{agent, user};
        use crate::app::llm::rig::provider_transport;
        let pool =
            sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
                .await
                .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT current_database()")
                .fetch_one(&pool)
                .await
                .unwrap(),
            "rust_test"
        );
        let (owner, reader) = user(&pool, &["FILE_ACCESS"]).await;
        let (_, admin) = user(&pool, &["SERVICE_ACCESS", "AGENT_MANAGE_ALL"]).await;
        let (_, outside) = user(&pool, &["FILE_ACCESS"]).await;
        let agent = agent(&pool, owner).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/file-share", listener.local_addr().unwrap());
        let app = crate::app::file_share::routes().with_state(AppState {
            pool: pool.clone(),
            encryption: None,
            secure_cookies: false,
            shutdown: tokio_util::sync::CancellationToken::new(),
        });
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let transport = provider_transport().unwrap();
        let client = transport.inner().unwrap();
        let schemes = format!("{base}/browser/schemes?agent_id={agent}");
        let bridges = format!("{base}/bridges");
        let get = |url: &str, token: &str| client.get(url).bearer_auth(token).send();
        assert_eq!(
            get(&bridges, &reader).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            get(&schemes, &outside).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(&schemes, &admin).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let rows: Vec<Value> =
            serde_json::from_slice(&get(&schemes, &reader).await.unwrap().bytes().await.unwrap())
                .unwrap();
        assert!(rows.iter().any(|r| r["scheme"] == "file"));
        assert!(
            !rows
                .iter()
                .any(|r| r["scheme"] == "document" || r["scheme"] == "memory")
        );
        let protocols: Vec<Value> =
            serde_json::from_slice(&get(&bridges, &admin).await.unwrap().bytes().await.unwrap())
                .unwrap();
        let samba = protocols.iter().find(|r| r["service"] == "samba").unwrap();
        assert_eq!(samba["params"][1]["type"], "password");
        assert_eq!(samba["params"][2]["required"], false);
        let url = format!("{base}/browser/entry?agent_id={agent}&uri=storage%3A%2F%2Fexample.txt");
        assert_eq!(
            client
                .patch(&url)
                .bearer_auth(&reader)
                .header("content-type", "application/json")
                .body(r#"{"name":"new.txt"}"#)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            client
                .delete(&url)
                .bearer_auth(&reader)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        // Keep the assignment live so only the grant changes when the
        // exact same actor reopens the browser.
        sqlx::query(
            "DELETE FROM public.role_privileges p USING public.assignments a
             WHERE p.role_id=a.role_id AND a.user_id=$1",
        )
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            get(&schemes, &reader).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        task.abort();
    }
}
