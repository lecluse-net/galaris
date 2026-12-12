//! Agent profile predicates for discovery. A human browsing another agent's
//! catalog cannot lend it their own privileges, account or model configuration.
use super::{ApiError, AppState, BTreeSet, Definition, Postgres, Service, Transaction, Worker};
use crate::app::{
    connection::parameters::MANAGEMENT_SCOPE,
    harness::contracts::InferenceError,
    llm::model_admission::{
        AdmissionError,
        specialist::{self, Specialty},
    },
};
use sqlx::Acquire;

#[derive(Default)]
pub(super) struct Visibility {
    runtime: BTreeSet<&'static str>,
    privileges: BTreeSet<String>,
    media: BTreeSet<&'static str>,
    avatar: bool,
    agent_admin: bool,
    global_agent_admin: bool,
    service_admin: bool,
    process_engines: bool,
}

impl Visibility {
    pub(super) async fn load(
        tx: &mut Transaction<'_, Postgres>,
        state: &AppState,
        agent: i32,
        driver: &str,
        services: &[Service],
        worker: Worker,
    ) -> Result<Self, ApiError> {
        let runtime = worker.capabilities(tx, driver).await?;
        let (owner, selected): (i32, Option<i32>) = sqlx::query_as(
            "SELECT user_id,profile_id FROM public.agents WHERE id=$1 AND deleted_at IS NULL",
        )
        .bind(agent)
        .fetch_one(&mut **tx)
        .await?;
        // Python admin_available explicitly clears the viewing role when it
        // evaluates the delegated manager's full set of active assignments.
        let privileges = sqlx::query_scalar::<_, String>(
            "SELECT DISTINCT p.code FROM public.users u
             JOIN public.assignments a ON a.user_id=u.id AND a.deleted_at IS NULL
             JOIN public.role_privileges rp ON rp.role_id=a.role_id
             JOIN public.privileges p ON p.id=rp.privilege_id
             WHERE u.id=$1 AND u.is_active",
        )
        .bind(owner)
        .fetch_all(&mut **tx)
        .await?
        .into_iter()
        .collect();
        let scopes = sqlx::query_as::<_, (String, String)>(
            "SELECT s.code,p.param_value FROM public.connections c
             JOIN public.services s ON s.id=c.service_id
             JOIN public.connection_params p ON p.connection_id=c.id AND p.param_name=$2
             WHERE c.agent_id=$1 AND c.active AND s.code IN ('agent','service','process')
               AND p.param_value IS NOT NULL",
        )
        .bind(agent)
        .bind(MANAGEMENT_SCOPE)
        .fetch_all(&mut **tx)
        .await?;
        let mut profile = Self {
            runtime,
            privileges,
            ..Self::default()
        };
        for (service, scope) in scopes {
            match service.as_str() {
                "agent" => {
                    profile.agent_admin = matches!(scope.as_str(), "team" | "all");
                    profile.global_agent_admin = scope == "all";
                }
                "service" => {
                    profile.service_admin = matches!(scope.as_str(), "personal" | "team" | "all")
                }
                "process" => profile.process_engines = scope == "all",
                _ => {}
            }
        }

        let avatar = services.iter().any(|s| s.code == "agent");
        let media = services.iter().any(|s| s.code == "multimedia");
        if !avatar && !media {
            return Ok(profile);
        }
        let selected = match selected {
            Some(id) => Some(id),
            None => crate::core::params::stored_value_in(&mut **tx, "llm_profile_id")
                .await?
                .and_then(|value| value.trim().parse::<i32>().ok()),
        };
        let Some((image, audio, video, sound, music, film)) =
            sqlx::query_as::<_, (bool, bool, bool, bool, bool, bool)>(
                "SELECT image_llm_id IS NOT NULL,audio_llm_id IS NOT NULL,video_llm_id IS NOT NULL,
                sound_generation_llm_id IS NOT NULL,music_generation_llm_id IS NOT NULL,
                video_generation_llm_id IS NOT NULL FROM public.llm_profiles WHERE id=$1",
            )
            .bind(selected)
            .fetch_optional(&mut **tx)
            .await?
        else {
            return Ok(profile);
        };
        // Reuse specialist model admission (including provider and key checks)
        // without reserving or executing a call. Roll back each savepoint to
        // release the provider row locks before checking a different model.
        if avatar
            && image
            && let Some(key) = state.encryption.as_deref()
        {
            let mut probe = tx.begin().await?;
            let result = specialist::avatar::select_delegated_in(&mut probe, key, agent).await;
            probe.rollback().await?;
            profile.avatar = configured(result)?.is_some();
        }
        for (name, specialty, selected) in [
            ("audio_listen", Specialty::AudioRead, audio),
            ("video_read", Specialty::VideoRead, video),
            ("sound_generate", Specialty::SoundGenerate, sound),
            ("music_generate", Specialty::MusicGenerate, music),
            ("video_generate", Specialty::VideoGenerate, film),
        ] {
            if !media || !selected {
                continue;
            }
            let mut probe = tx.begin().await?;
            let result = specialist::select_in(
                &mut probe,
                state.encryption.as_deref(),
                agent,
                Some(owner),
                specialty,
                None,
            )
            .await;
            probe.rollback().await?;
            if let Some(model) = configured(result)?
                && supported_model(name, &model.binding.provider_code, &model.binding.model)
            {
                profile.media.insert(name);
            }
        }
        Ok(profile)
    }

    pub(crate) fn supported(&self, d: &Definition) -> bool {
        d.requires
            .iter()
            .all(|cap| self.runtime.contains(cap.as_str()))
    }

    /// The management catalog keeps unavailable ordinary tools for inspection.
    /// Only specialist media and conditional admin tools disappear entirely.
    pub(crate) fn visible(&self, d: &Definition) -> bool {
        if d.media && !self.media.contains(d.name.as_str()) {
            return false;
        }
        if !d.admin {
            return true;
        }
        match d.available_when.as_deref() {
            Some("_avatar_available") => self.avatar,
            Some("_can_list_process_engines") => self.process_engines,
            None => true,
            Some(_) => false,
        }
    }

    pub(crate) fn allowed(&self, d: &Definition) -> bool {
        if !d.admin {
            return true;
        }
        if !d.work {
            return false;
        }
        match d.service.as_str() {
            "service" => self.service_admin,
            "process" => self.process_engines,
            "agent" => self.permitted_agent_function(&d.name),
            _ => false,
        }
    }

    fn permitted_agent_function(&self, name: &str) -> bool {
        let has = |code: &str| self.privileges.contains(code);
        if !self.agent_admin || !has("AGENT_EDIT") {
            return false;
        }
        if (name.starts_with("agent_connection_") || name == "agent_service_list")
            && !has("CONNECTION_EDIT")
        {
            return false;
        }
        if (name.starts_with("agent_team_") || name.starts_with("agent_group_"))
            && !has("TEAM_ACCESS")
        {
            return false;
        }
        if name.starts_with("agent_group_") && name != "agent_group_list" && !has("TEAM_EDIT") {
            return false;
        }
        match name {
            "agent_team_set" => has("TEAM_MEMBERS_EDIT"),
            "agent_harness_blockers" => has("WORK_EDIT"),
            "agent_group_create" | "agent_group_update" | "agent_group_delete"
            | "agent_title_create" | "agent_title_update" | "agent_title_delete" => {
                self.global_agent_admin && has("AGENT_MANAGE_ALL")
            }
            _ => true,
        }
    }
}

fn configured<T>(model: Result<T, AdmissionError>) -> Result<Option<T>, ApiError> {
    match model {
        Err(AdmissionError::Inference(InferenceError::Storage)) => Err(ApiError::internal()),
        other => Ok(other.ok()),
    }
}

// Model restrictions imposed by each media adapter in addition to the
// operation/provider pair already checked by specialist::select_in.
fn supported_model(operation: &str, provider: &str, model: &str) -> bool {
    match (operation, provider) {
        ("audio_listen" | "video_read", "openrouter" | "mammouth")
        | ("video_generate", "openrouter") => true,
        ("music_generate", "openrouter") => matches!(
            model,
            "google/lyria-3-pro-preview" | "google/lyria-3-clip-preview"
        ),
        ("music_generate", "elevenlabs") => matches!(model, "music_v1" | "music_v2" | "music_v2_5"),
        ("music_generate", "sunoapi") => matches!(
            model,
            "V4" | "V4_5" | "V4_5PLUS" | "V4_5ALL" | "V5" | "V5_5"
        ),
        ("sound_generate", "sunoapi") => model == "sound:V5",
        ("sound_generate", "elevenlabs") => model == "eleven_text_to_sound_v2",
        ("video_generate", "byteplus") => matches!(
            model,
            "dreamina-seedance-2-0-260128"
                | "dreamina-seedance-2-0-fast-260128"
                | "dreamina-seedance-2-0-mini-260615"
                | "dreamina-seedance-2-5-260628"
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::super::definitions;
    use super::*;

    fn tool(name: &str) -> &'static Definition {
        definitions()
            .iter()
            .find(|d| d.name == name)
            .expect("native declaration")
    }

    #[test]
    fn management_discovery_respects_each_domain_and_global_scope() {
        let mut profile = Visibility::default();
        assert!(profile.allowed(tool("agent_get")));
        assert!(profile.allowed(tool("services_list")));
        profile.privileges.insert("AGENT_EDIT".to_owned());
        assert!(!profile.allowed(tool("agent_connection_create")));
        profile.agent_admin = true;
        assert!(!profile.allowed(tool("agent_connection_create")));
        profile.privileges.insert("CONNECTION_EDIT".to_owned());
        assert!(profile.allowed(tool("agent_connection_create")));
        profile
            .privileges
            .extend(["TEAM_ACCESS", "TEAM_EDIT", "AGENT_MANAGE_ALL"].map(String::from));
        assert!(!profile.allowed(tool("agent_team_set")));
        assert!(!profile.allowed(tool("agent_group_create")));
        profile.global_agent_admin = true;
        assert!(profile.allowed(tool("agent_group_create")));
        profile.privileges.remove("AGENT_MANAGE_ALL");
        assert!(!profile.allowed(tool("agent_group_create")));
        assert!(!profile.visible(tool("process_admin_engines")));
        profile.process_engines = true;
        assert!(profile.visible(tool("process_admin_engines")));
    }

    #[test]
    fn catalog_hides_unconfigured_specialists_and_marks_unsupported_runtime_features() {
        let mut profile = Visibility::default();
        let music = tool("music_generate");
        let portrait = tool("agent_avatar_generate");
        let console = tool("console_exec");
        assert!(!profile.visible(music));
        assert!(!profile.visible(portrait));
        assert!(profile.visible(console));
        assert!(!profile.supported(console));
        profile.media.insert("music_generate");
        profile.avatar = true;
        profile.runtime.insert("console_execution");
        assert!(profile.visible(music));
        assert!(profile.visible(portrait));
        assert!(profile.supported(console));
        assert!(!profile.allowed(portrait));
        assert!(supported_model("music_generate", "elevenlabs", "music_v2"));
        assert!(!supported_model("music_generate", "sunoapi", "music_v2"));
    }
}
