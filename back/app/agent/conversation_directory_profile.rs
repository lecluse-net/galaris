//! Full localized agent_get profile for the qualified internal Harness.

use galaris_database::{Row, query, query_scalar};
use galaris_i18n::{Language, default_language, render_prompt, t};
use serde::Serialize;
use serde_json::Value;

use super::{AgentGet, ReadFault, Tx, whitespace};

struct Locale {
    chosen: Language,
    default: Language,
}

impl Locale {
    fn message(&self, key: &str, values: &[(&str, Option<&str>)]) -> String {
        render_prompt(&format_key(key, self.chosen, self.default), &[], values)
    }

    fn value(&self, key: &str, value: &str) -> String {
        self.message(key, &[("value", Some(value))])
    }

    fn flag(&self, key: &str, value: bool) -> String {
        self.value(key, &self.message(if value { "yes" } else { "no" }, &[]))
    }
}

// Keep lookup and fallback with the compiled i18n owner. An unknown
// translation key is a legitimate fallback for partially translated locales.
fn format_key(key: &str, chosen: Language, default: Language) -> String {
    t(&format!("agent_directory.{key}"), chosen, default).to_owned()
}

#[derive(Serialize)]
struct AgentProfile {
    agent_id: i32,
    profile: String,
}

/// Return the legacy structured profile JSON string or the localized missing
/// text. Never resolve a manager credential, avatar body, or live provider.
/// A managed/unknown Harness is unsupported until its capability projection
/// is available from the Harness owner.
pub async fn agent_get(
    tx: &mut Tx<'_>,
    args: AgentGet,
    request_language: Option<&str>,
) -> Result<String, ReadFault> {
    let default: Option<String> = query_scalar(
        "SELECT value FROM public.params WHERE name='DEFAULT_LANGUAGE' AND value IS NOT NULL",
    )
    .fetch_optional(&mut **tx)
    .await?;
    let default = default_language(default.as_deref());
    let language = Locale {
        chosen: request_language
            .and_then(Language::from_code)
            .unwrap_or(default),
        default,
    };
    let row = query(
        "SELECT a.id,a.code,a.first_name,a.last_name,a.job_title,a.job_description,a.personality,
                a.avatar IS NOT NULL AS has_avatar,a.agent_driver,a.profile_id,
                title.label AS title_label,title.gender::text AS title_gender,
                h.id IS NULL OR coalesce(h.provider_metadata->'target_internal'='true'::jsonb,false) AS internal,
                cfg.policy
         FROM public.agents a
         JOIN public.titles title ON title.id=a.title_id
         LEFT JOIN public.agent_harnesses h ON h.agent_id=a.id
         LEFT JOIN public.harness_execution_configurations cfg ON cfg.provider_code='internal'
         WHERE a.id=$1 AND a.deleted_at IS NULL",
    ).bind(args.agent_id).fetch_optional(&mut **tx).await?;
    let Some(row) = row else {
        return Ok(language.message(
            "not_found",
            &[("agent_id", Some(&args.agent_id.to_string()))],
        ));
    };
    if !row
        .try_get::<&str, _>("agent_driver")?
        .trim_matches(whitespace)
        .eq_ignore_ascii_case("internal")
        || !row.try_get::<bool, _>("internal")?
    {
        return Err(ReadFault::UnsupportedProfile);
    }
    let policy: Option<Value> = row.try_get("policy")?;
    let disabled = disabled_capabilities(policy.as_ref())?;
    let executable = !disabled.contains(&"execute");
    let id: i32 = row.try_get("id")?;
    let mut lines = vec![
        language.message("profile_heading", &[("agent_id", Some(&id.to_string()))]),
        String::new(),
    ];
    let code: &str = row.try_get("code")?;
    if !code.is_empty() {
        lines.push(language.value("code", code));
    }
    lines.push(language.value("profile_uri", &format!("galaris://agent/{id}")));
    if row.try_get("has_avatar")? {
        lines.push(language.value("avatar_uri", &format!("galaris://agent/{id}/avatar")));
    }
    let first = row.try_get::<&str, _>("first_name")?;
    let last = row.try_get::<&str, _>("last_name")?;
    lines.push(language.value("name", &format!("{first} {last}")));
    let gender = language.message(
        if row.try_get::<&str, _>("title_gender")? == "M" {
            "male"
        } else {
            "female"
        },
        &[],
    );
    let title: &str = row.try_get("title_label")?;
    lines.push(language.message(
        "title",
        &[("value", Some(title)), ("gender", Some(&gender))],
    ));
    for (column, key, flatten) in [
        ("job_title", "job_title", false),
        ("job_description", "description", true),
        ("personality", "personality", true),
    ] {
        if let Some(value) = row
            .try_get::<Option<&str>, _>(column)?
            .filter(|text| !text.is_empty())
        {
            lines.push(if flatten {
                language.value(key, &value.replace('\n', " "))
            } else {
                language.value(key, value)
            });
        }
    }
    let profile = if let Some(explicit) = row.try_get::<Option<i32>, _>("profile_id")? {
        Some(explicit)
    } else {
        // Same inherited profile as Chat. Never borrow a model slot from it
        // when an explicit profile is present but its standard slot is null.
        galaris_llm::standalone_conversation::current_chat_profile(tx, false).await?
    };
    if let Some(profile) = profile
        && let Some(model) = query(
            "SELECT l.label,l.llm_name FROM public.llm_profiles p
             JOIN public.llms l ON l.id=p.text_standard_llm_id AND l.deleted_at IS NULL WHERE p.id=$1",
        ).bind(profile).fetch_optional(&mut **tx).await?
    {
        let label: &str = model.try_get("label")?;
        let name: &str = model.try_get("llm_name")?;
        lines.push(language.message("assigned_llm", &[("label", Some(label)), ("model", Some(name))]));
    }
    lines.push(language.value("driver", "internal"));
    lines.push(language.flag("planner_enabled", true));
    for capability in ["voice_calling", "file_tools", "console_execution"] {
        lines.push(language.flag(capability, executable && !disabled.contains(&capability)));
    }
    Ok(serde_json::to_string(&AgentProfile {
        agent_id: id,
        profile: lines.join("\n"),
    })?)
}

fn disabled_capabilities(policy: Option<&Value>) -> Result<Vec<&str>, ReadFault> {
    let Some(policy) = policy else {
        return Ok(Vec::new());
    };
    let policy = policy.as_object().ok_or(ReadFault::UnsupportedProfile)?;
    let Some(disabled) = policy.get("disabled_capabilities") else {
        return Ok(Vec::new());
    };
    disabled
        .as_array()
        .ok_or(ReadFault::UnsupportedProfile)?
        .iter()
        .map(|value| {
            let capability = value.as_str().ok_or(ReadFault::UnsupportedProfile)?;
            if !matches!(
                capability,
                "execute"
                    | "streaming"
                    | "cancellation"
                    | "taskless_runs"
                    | "resume"
                    | "voice_calling"
                    | "file_tools"
                    | "console_execution"
                    | "status"
                    | "start"
                    | "stop"
                    | "restart"
                    | "update"
                    | "logs"
                    | "refresh"
            ) {
                return Err(ReadFault::UnsupportedProfile);
            }
            Ok(capability)
        })
        .collect()
}
