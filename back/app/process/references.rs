//! Title-only Process references for Documents. Sharing policy belongs to
//! Process and a stored URI grants no access to the definition or its runs.
use std::collections::HashMap;

use sqlx::PgConnection;
use uuid::Uuid;

use super::run_access::{NATIVE_ACL, PRINCIPALS, SHARE_CONFIG};

#[derive(Clone, PartialEq)]
pub enum ProcessReference {
    Definition(String),
    Run(Uuid),
}

impl ProcessReference {
    pub fn parse(uri: &str) -> Option<Self> {
        if let Some(id) = uri.strip_prefix("galaris://processes/runs/") {
            let uuid = Uuid::parse_str(id).ok()?;
            return (uuid.to_string() == id).then_some(Self::Run(uuid));
        }
        let code = uri.strip_prefix("galaris://processes/")
            .or_else(|| uri.strip_prefix("galaris://process/"))?;
        let mut bytes = code.bytes();
        let start = bytes.next()?;
        if code.len() > 255 || !(start.is_ascii_alphabetic() || start == b'_')
            || !bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b,b'_'|b'-'|b'.'))
        {
            return None;
        }
        Some(Self::Definition(code.to_owned()))
    }

    pub fn uri(&self) -> String {
        match self {
            Self::Definition(code) => format!("galaris://processes/{code}"),
            Self::Run(id) => format!("galaris://processes/runs/{id}"),
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Definition(_) => "process",
            Self::Run(_) => "process_run",
        }
    }
}

/// Caller has checked authority to use the exact Agent, if one is selected.
/// Delegation concerns the definition owner or, for a run, its launcher.
pub async fn reference_titles(
    db: &mut PgConnection,
    references: &[ProcessReference],
    user: i32,
    global: bool,
    agent: Option<i32>,
    process_admin: bool,
) -> Result<HashMap<String,String>,sqlx::Error> {
    if references.is_empty() {
        return Ok(HashMap::new());
    }
    let (mut codes,mut runs) = (Vec::new(),Vec::new());
    for reference in references {
        match reference {
            ProcessReference::Definition(code) => codes.push(code.as_str()),
            ProcessReference::Run(id) => runs.push(*id),
        }
    }
    let access = crate::app::process::capabilities::visibility(db, agent).await?;
    if access.ambiguous { return Ok(HashMap::new()); }
    let sql = format!(
        "{PRINCIPALS}
         SELECT 'galaris://processes/' || d.code,d.label
         FROM public.process_definitions d
         {SHARE_CONFIG}
         CROSS JOIN LATERAL (SELECT d.agent_id AS launcher_agent_id) r

         WHERE d.code=ANY($1::text[]) AND d.deleted_at IS NULL AND d.bpmn_xml IS NOT NULL
           AND (($7::integer[] IS NULL OR r.launcher_agent_id=ANY($7)) OR {NATIVE_ACL})
         UNION ALL
         SELECT 'galaris://processes/runs/' || r.id,COALESCE(NULLIF(r.launch_snapshot->>'process_label',''),d.label)
         FROM public.process_runs r JOIN public.process_definitions d ON d.id=r.process_id
         {SHARE_CONFIG}

         WHERE r.id=ANY($6::uuid[]) AND r.deleted_at IS NULL AND r.engine_code='galaris'
           AND d.deleted_at IS NULL AND d.code IS NOT NULL AND d.bpmn_xml IS NOT NULL
           AND (r.launch_snapshot#>'{{definition,graph}}') IS DISTINCT FROM 'null'::jsonb
           AND r.launch_snapshot#>'{{definition,graph}}' IS NOT NULL
           AND (($7::integer[] IS NULL OR r.launcher_agent_id=ANY($7)) OR {NATIVE_ACL})"
    );
    let rows: Vec<(String,String)> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(codes).bind(user).bind(global).bind(agent).bind(process_admin).bind(runs).bind(access.launchers)
        .fetch_all(db).await?;
    Ok(rows.into_iter().collect())
}

/// Documents authorizes the source and passes its canonical URI and aliases.
/// The definition ACL and optional run search share that same snapshot.
pub async fn data_usages(
    db: &mut PgConnection,
    uris: &[String],
    user: i32,
    global: bool,
    admin: bool,
    runs: bool,
    size: i64,
    offset: i64,
) -> Result<(i64, serde_json::Value), sqlx::Error> {
    static USAGES: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        include_str!("data_usages.sql")
            .replace("/* visible definitions */", &super::definition_read_sql())
    });
    sqlx::query_as(USAGES.as_str())
        .bind(uris)
        .bind(user)
        .bind(global)
        .bind(None::<i32>)
        .bind(admin)
        .bind(runs)
        .bind(size)
        .bind(offset)
        .fetch_one(db)
        .await
}
