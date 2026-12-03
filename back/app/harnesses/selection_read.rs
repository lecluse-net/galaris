//! Read installed Harness choices without provisioning or contacting a runtime.

use galaris_database::{Error, PgConnection, Row, query, query_scalar};
use serde_json::{Value, json};

pub const CATALOGUE_ACCESS: &[&str] = &[
    "HARNESS_CONFIG_ACCESS",
    "HARNESS_CONFIG_EDIT",
    "AGENT_ACCESS",
    "AGENT_EDIT",
];

pub(super) const PROVIDERS: &str = include_str!("runtime_catalogue.json");
pub(super) const STATIC_BRIDGES: &str = "
WITH providers AS (
  SELECT * FROM jsonb_to_recordset($1::text::jsonb->'providers')
      AS p(code text, driver_code text, capabilities jsonb)
), bridge_identity(code, id, label, setting, default_enabled, parallel) AS (VALUES
  ('codex', '9762fb22-9be0-5744-ba7f-2078c3bd6c49'::uuid, 'Codex', 'harness.codex.enabled', 'true', NULL::integer),
  ('deepseek_harness', '8b214e15-34c6-5e5f-ba1c-2685a4fd3a21'::uuid, 'DeepSeek Agent', 'harness.deepseek.enabled', 'true', NULL::integer),
  ('hermes', '49fe13b9-436a-5644-aaad-dea9937f74ee'::uuid, 'Hermes Agent', 'harness.hermes.enabled', 'false', 1)
), bridges AS (
  SELECT b.*, p.driver_code, p.capabilities, config.name IS NOT NULL AS policy_present,
      lower(trim(coalesce(config.value,b.default_enabled))) IN ('1','true','yes','on') AS enabled
  FROM bridge_identity b JOIN providers p USING (code) LEFT JOIN public.params config ON config.name=b.setting
)";

/// Configured choices remain visible and keep their stored on/off settings
/// and assignment counts. Only the initial Codex preference can be saved here,
/// without installing or starting a runtime.
pub async fn catalogue(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    enabled_only: bool,
) -> Result<Vec<Value>, Error> {
    let rows = query_scalar(&format!("{STATIC_BRIDGES}, choices AS (
      SELECT id,label AS name, code AS provider_code,label AS provider_label,driver_code,enabled,
        NULL::text AS base_url,NULL::text AS model,false AS token_configured,'{{\"bridge\":true}}'::jsonb AS settings,
        1 AS revision,capabilities,true AS containerized,parallel AS max_parallel_tasks,false AS has_error,policy_present
      FROM bridges UNION ALL
      SELECT h.id,h.name,h.provider_code,'OpenAI Messages',h.driver_code,h.enabled,h.base_url,h.model,
        coalesce(h.api_token_encrypted,'')<>'',h.settings,h.revision,p.capabilities,false,1,coalesce(h.last_error,'')<>'',false
      FROM public.harnesses h JOIN providers p ON p.code=h.provider_code
      WHERE h.provider_code='openai_messages' AND h.deleted_at IS NULL
    ), counts AS (
      SELECT a.provider_code,a.harness_id,count(*) AS assigned
      FROM public.agent_harnesses a
      WHERE $3 OR EXISTS (SELECT FROM public.agents g WHERE g.id=a.agent_id AND g.deleted_at IS NULL AND g.user_id=$2)
      GROUP BY a.provider_code,a.harness_id
    )
    SELECT to_jsonb(c)-'has_error'-'policy_present' || jsonb_build_object(
        'selectable',c.provider_code='codex' AND c.enabled AND c.policy_present,'assigned_agents',coalesce(k.assigned,0),
        'last_error',CASE WHEN c.has_error THEN 'Harness reported an error' END)
    FROM choices c LEFT JOIN counts k ON k.provider_code=c.provider_code AND
      k.harness_id IS NOT DISTINCT FROM CASE WHEN c.containerized THEN NULL ELSE c.id END
    WHERE NOT $4 OR c.enabled"))
        .bind(PROVIDERS).bind(user).bind(global).bind(enabled_only).fetch_all(db).await?;
    let mut rows: Vec<Value> = rows;
    rows.sort_by_cached_key(|row| row["name"].as_str().unwrap_or_default().to_lowercase());
    Ok(rows)
}

pub enum Selection {
    Denied,
    Missing,
    Conflict(&'static str),
    Found(Value),
}

/// Match the persisted assignment projection limit of the Skill API. This
/// neither invalidates a receipt nor queries the provider or manager.
pub async fn needs_skill_projection(db: &mut PgConnection, agent: i32) -> Result<bool, Error> {
    query_scalar(&format!(
        "{STATIC_BRIDGES}
         SELECT EXISTS(SELECT FROM public.agent_harnesses a
             JOIN bridges b ON b.code=a.provider_code
             WHERE a.agent_id=$2 AND a.lifecycle_status<>'deprovisioning'
               AND b.capabilities @> '[\"skills\"]'::jsonb)"
    ))
    .bind(PROVIDERS)
    .bind(agent)
    .fetch_one(db)
    .await
}

pub async fn for_agent(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    agent_id: i64,
) -> Result<Selection, Error> {
    let missing = if global {
        Selection::Missing
    } else {
        Selection::Denied
    };
    let Ok(agent_id) = i32::try_from(agent_id) else {
        return Ok(missing);
    };
    let row = query(&format!("{STATIC_BRIDGES}
      SELECT g.agent_driver, g.task_harness_id::text AS expected_id, a.id::text AS assignment_id,
          a.harness_id::text AS stored_id,
          coalesce((a.provider_metadata->'target_internal') NOT IN
            ('false'::jsonb, 'null'::jsonb, '0'::jsonb, '\"\"'::jsonb, '{{}}'::jsonb, '[]'::jsonb),false) AS target_internal,
          a.lifecycle_status, a.revision,
          coalesce(nullif(a.runtime_base_url,''),h.base_url) AS base_url,
          coalesce(nullif(a.runtime_model,''),h.model) AS model,
          (coalesce(a.runtime_token_encrypted,'')<>'' OR coalesce(h.api_token_encrypted,'')<>'') AS token_configured,
          coalesce(a.last_error,'')<>'' AS has_error,
          coalesce(h.id,b.id)::text AS harness_id, coalesce(h.name,b.label) AS name,
          coalesce(h.provider_code,b.code) AS provider_code, coalesce(h.driver_code,b.driver_code) AS driver_code,
          (b.id IS NOT NULL) AS containerized,
          CASE WHEN a.provider_metadata->'run_scoped_llm'='true'::jsonb
            THEN CASE WHEN b.id IS NOT NULL THEN b.parallel ELSE 1 END ELSE 1 END AS max_parallel_tasks,
          coalesce(h.capabilities,b.capabilities,'[]'::jsonb) AS harness_capabilities,
          coalesce(a.capabilities,'[]'::jsonb) AS assignment_capabilities,
          coalesce(p.capabilities,'[]'::jsonb) AS capabilities
      FROM public.agents g LEFT JOIN public.agent_harnesses a ON a.agent_id=g.id
      LEFT JOIN public.harnesses h ON h.id=a.harness_id AND h.deleted_at IS NULL
      LEFT JOIN bridges b ON b.code=a.provider_code AND a.harness_id IS NULL
      LEFT JOIN providers p ON p.code=coalesce(h.provider_code,b.code)
      WHERE g.id=$2 AND g.deleted_at IS NULL AND (g.user_id=$3 OR $4)"))
        .bind(PROVIDERS).bind(agent_id).bind(user).bind(global).fetch_optional(db).await?;
    let Some(row) = row else { return Ok(missing) };
    let driver: &str = row.try_get("agent_driver")?;
    let expected: Option<&str> = row.try_get("expected_id")?;
    let stored: Option<&str> = row.try_get("stored_id")?;
    let assignment: Option<&str> = row.try_get("assignment_id")?;
    if row.try_get::<bool, _>("target_internal")? || (assignment.is_none() && expected.is_none()) {
        return Ok(match driver {
            "internal" | "claude_embedded" | "rust_task_pilot" => {
                Selection::Found(embedded(agent_id, driver))
            }
            _ => Selection::Conflict("The agent Harness selection is inconsistent."),
        });
    }
    if expected != stored {
        return Ok(Selection::Conflict(if stored.is_some() {
            "The agent Harness selection is inconsistent."
        } else {
            "The agent bridge Harness selection is inconsistent."
        }));
    }
    let Some(harness): Option<&str> = row.try_get("harness_id")? else {
        return Ok(Selection::Conflict(
            "The selected Harness no longer exists.",
        ));
    };
    let declared: Vec<String> =
        serde_json::from_value(row.try_get("capabilities")?).unwrap_or_default();
    let actual: Vec<String> =
        serde_json::from_value(row.try_get("assignment_capabilities")?).unwrap_or_default();
    let inherited: Vec<String> =
        serde_json::from_value(row.try_get("harness_capabilities")?).unwrap_or_default();
    let actual = if actual.is_empty() {
        &inherited
    } else {
        &actual
    };
    let management = [
        "status", "start", "stop", "restart", "update", "logs", "refresh",
    ];
    let capabilities: Vec<_> = declared
        .iter()
        .filter(|capability| {
            management.contains(&capability.as_str()) || actual.contains(capability)
        })
        .collect();
    Ok(Selection::Found(json!({
        "id":assignment, "harness_id":harness, "agent_id":agent_id, "internal":false,
        "name":row.try_get::<&str,_>("name")?, "provider_code":row.try_get::<&str,_>("provider_code")?,
        "driver_code":row.try_get::<&str,_>("driver_code")?, "base_url":row.try_get::<Option<&str>,_>("base_url")?,
        "model":row.try_get::<Option<&str>,_>("model")?, "token_configured":row.try_get::<bool,_>("token_configured")?,
        "lifecycle_status":row.try_get::<&str,_>("lifecycle_status")?, "revision":row.try_get::<i32,_>("revision")?,
        "capabilities":capabilities, "containerized":row.try_get::<bool,_>("containerized")?,
        "max_parallel_tasks":row.try_get::<Option<i32>,_>("max_parallel_tasks")?,
        "last_error":row.try_get::<bool,_>("has_error")?.then_some("Harness reported an error"),
    })))
}

fn embedded(agent_id: i32, driver: &str) -> Value {
    let (name, ready, parallel, capabilities): (_, _, Option<i32>, &[_]) = match driver {
        "internal" => (
            "Pydantic AI",
            true,
            None,
            &[
                "execute",
                "streaming",
                "skills",
                "runtime_files",
                "mcp",
                "memory",
            ],
        ),
        "claude_embedded" => ("agent.harnessClaudeEmbedded", false, Some(1), &[]),
        _ => ("agent.harnessRust", false, Some(1), &[]),
    };
    json!({
        "id":null,"harness_id":null,"agent_id":agent_id,"internal":true,"name":name,
        "provider_code":driver,"driver_code":driver,"base_url":null,"model":null,"token_configured":false,
        "lifecycle_status":if ready { "ready" } else { "error" },"revision":1,"capabilities":capabilities,
        "containerized":false,"max_parallel_tasks":parallel,
        "last_error":(!ready).then_some("Driver is unavailable in the standalone server"),
    })
}
