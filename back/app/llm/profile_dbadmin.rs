//! Install public model recommendations on a fresh LLM schema and preserve profile identifiers.

use std::collections::{BTreeMap, HashSet};

use galaris_database::{Postgres, Row, Settings, Transaction, query, query_scalar};
use galaris_dbadmin::native_action::{ActionSpec, Catalogue, NativeAction, Trigger, sql_diagnostic};
use serde::Deserialize;
use serde_json::{Map, Value};
use unicode_normalization::UnicodeNormalization;

use crate::dbadmin::{DEFAULT_CODE, DEFAULT_LABEL};

const INITIAL: &str = "app.llm.initial_configuration";
const CODES: &str = "app.llm.profile_codes";
const INSTALL_TABLES: &[&str] = &["llm_providers", "llms", "llm_profiles"];
const MODEL_FIELDS: &[&str] = &[
    "text_ultra_low_llm_id", "text_low_llm_id", "text_standard_llm_id", "text_high_llm_id",
    "vision_llm_id", "document_llm_id", "transcription_llm_id", "video_generation_llm_id",
    "music_generation_llm_id", "decision_llm_id", "vector_llm_id", "image_llm_id", "audio_llm_id",
    "video_llm_id",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InitialSeed {
    models: Vec<InitialModel>,
    selections: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InitialModel {
    code: String,
    name: String,
    label: String,
    capabilities: Vec<String>,
    context_length: Option<i32>,
    inputs: Vec<String>,
    outputs: Vec<String>,
}

const HAS_INSTALL_PROVIDER: &str =
    "SELECT EXISTS(SELECT 1 FROM public.llm_providers WHERE catalog_code = 'openrouter')";

const INSERT_MODEL: &str = "
    INSERT INTO public.llms (llm_provider_id, code, llm_name, label, resource_type,
        primary_capability, service_capabilities, context_length,
        input_text, input_image, input_file, input_video, input_audio,
        output_text, output_image, output_file, output_video, output_audio)
    VALUES ($1, $2, $3, $4, 'model', $5, $6::text::jsonb, $7,
            $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)
    RETURNING id";

const UNTOUCHED_BASELINE: &str = "
    SELECT id FROM public.llm_profiles WHERE code = $1 AND label = $2
      AND NOT is_default_fallback AND decision_fallback_policy = 'text_on_failure'
      AND num_nonnulls(text_ultra_low_llm_id, text_low_llm_id, text_standard_llm_id, text_high_llm_id,
          vision_llm_id, document_llm_id, transcription_llm_id, video_generation_llm_id,
          music_generation_llm_id, decision_llm_id, vector_llm_id, image_llm_id, audio_llm_id,
          video_llm_id, sound_generation_llm_id, text_ultra_low_reasoning_effort,
          text_low_reasoning_effort, text_standard_reasoning_effort, text_high_reasoning_effort) = 0";

const SELECT_BASELINE_MODELS: &str = "
    UPDATE public.llm_profiles AS p SET
        text_ultra_low_llm_id = seed.text_ultra_low_llm_id,
        text_low_llm_id = seed.text_low_llm_id,
        text_standard_llm_id = seed.text_standard_llm_id,
        text_high_llm_id = seed.text_high_llm_id,
        vision_llm_id = seed.vision_llm_id,
        document_llm_id = seed.document_llm_id,
        transcription_llm_id = seed.transcription_llm_id,
        video_generation_llm_id = seed.video_generation_llm_id,
        music_generation_llm_id = seed.music_generation_llm_id,
        decision_llm_id = seed.decision_llm_id,
        vector_llm_id = seed.vector_llm_id,
        image_llm_id = seed.image_llm_id,
        audio_llm_id = seed.audio_llm_id,
        video_llm_id = seed.video_llm_id,
        text_ultra_low_reasoning_effort = 'none', text_low_reasoning_effort = 'low',
        text_standard_reasoning_effort = 'medium', text_high_reasoning_effort = 'high',
        updated_at = clock_timestamp()
    FROM jsonb_populate_record(NULL::public.llm_profiles, $2::text::jsonb) seed
    WHERE p.id = $1";

async fn initialize_profiles(
    tx: &mut Transaction<'_, Postgres>, database: &Settings,
) -> Result<(), String> {
    let error = |stage, error| sql_diagnostic(database, stage, &error);
    query("LOCK TABLE public.llm_providers, public.llms, public.llm_profiles IN EXCLUSIVE MODE")
        .execute(&mut **tx).await.map_err(|e| error("lock initial LLM catalogue", e))?;
    if query_scalar::<_, bool>(HAS_INSTALL_PROVIDER).fetch_one(&mut **tx).await
        .map_err(|e| error("check previous LLM initialization", e))?
    {
        return Ok(());
    }

    let seed: InitialSeed = serde_json::from_str(include_str!("bootstrap_catalogue.json"))
        .map_err(|_| "invalid bundled LLM installation catalogue")?;
    let codes: HashSet<_> = seed.models.iter().map(|model| model.code.as_str()).collect();
    if seed.models.is_empty() || codes.len() != seed.models.len()
        || seed.selections.len() != MODEL_FIELDS.len()
        || MODEL_FIELDS.iter().any(|field| !seed.selections.contains_key(*field))
        || seed.selections.values().any(|code| !codes.contains(code.as_str()))
    {
        return Err("invalid model or profile references in bundled LLM installation catalogue".into());
    }
    // The provider declaration is metadata only. Never copy a deployment
    // secret or infer an active subscription or current pricing.
    let provider: i32 = query_scalar(
        "INSERT INTO public.llm_providers (name, catalog_code, provider_type, base_url)
         VALUES ('OpenRouter', 'openrouter', 'openai_compatible', 'https://openrouter.ai/api/v1') RETURNING id",
    ).fetch_one(&mut **tx).await.map_err(|e| error("create reference LLM provider", e))?;
    let mut ids = BTreeMap::new();
    for model in &seed.models {
        let primary = model.capabilities.first().ok_or("missing capability in bundled LLM catalogue")?;
        let accepts = |modality: &str| model.inputs.iter().any(|value| value == modality);
        let emits = |modality: &str| model.outputs.iter().any(|value| value == modality);
        let capabilities = serde_json::to_string(&model.capabilities)
            .map_err(|_| "encode bundled LLM capabilities")?;
        let id: i32 = query_scalar(INSERT_MODEL)
            .bind(provider).bind(&model.code).bind(&model.name).bind(&model.label)
            .bind(primary).bind(capabilities).bind(model.context_length)
            .bind(accepts("text")).bind(accepts("image")).bind(accepts("file"))
            .bind(accepts("video")).bind(accepts("audio")).bind(emits("text"))
            .bind(emits("image")).bind(emits("file")).bind(emits("video")).bind(emits("audio"))
            .fetch_one(&mut **tx).await.map_err(|e| error("create reference LLM model", e))?;
        ids.insert(model.code.as_str(), id);
    }
    let baseline: Option<i32> = query_scalar(
        "INSERT INTO public.llm_profiles (code, label, created_at, updated_at)
         SELECT $1, $2, now(), now()
         WHERE NOT EXISTS (SELECT 1 FROM public.llm_profiles) RETURNING id",
    ).bind(DEFAULT_CODE).bind(DEFAULT_LABEL)
        .fetch_optional(&mut **tx).await.map_err(|e| error("create reference LLM profile", e))?;
    // A prior interrupted attempt can leave the datasets' empty baseline.
    // A renamed profile or one with an operator selection is not that baseline.
    let profile = if let Some(baseline) = baseline {
        Some(baseline)
    } else {
        query_scalar(UNTOUCHED_BASELINE).bind(DEFAULT_CODE).bind(DEFAULT_LABEL)
            .fetch_optional(&mut **tx).await.map_err(|e| error("identify unchanged LLM profile baseline", e))?
    };
    if let Some(profile) = profile {
        let values = seed.selections.iter().map(|(field, code)| {
            (field.clone(), Value::from(ids[code.as_str()]))
        }).collect::<Map<_, _>>();
        query(SELECT_BASELINE_MODELS).bind(profile).bind(Value::Object(values).to_string())
            .execute(&mut **tx).await.map_err(|e| error("assign reference LLM profile models", e))?;
    }
    Ok(())
}

pub(super) fn profile_code(label: &str, occupied: &HashSet<String>) -> String {
    const LIMIT: usize = 100;
    let mut translated = String::new();
    for character in label.to_lowercase().chars() {
        match character {
            'œ' => translated.push_str("oe"), 'æ' => translated.push_str("ae"),
            'ß' => translated.push_str("ss"), 'ø' => translated.push('o'),
            'ł' => translated.push('l'), 'đ' => translated.push('d'),
            other => translated.push(other),
        }
    }
    let mut base = String::new();
    for character in translated.nfkd().filter(char::is_ascii) {
        if character.is_ascii_whitespace() || matches!(character, '\u{b}' | '\u{1c}'..='\u{1f}' | '-') {
            if !base.ends_with('-') {
                base.push('-');
            }
        } else if character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_' {
            base.push(character);
        }
    }
    let base = base.trim_matches(['-', '_']);
    let base = if base.is_empty() { "profil" } else { &base[..base.len().min(LIMIT)] };
    if !occupied.contains(base) {
        return base.to_owned();
    }
    for counter in 2u64.. {
        let suffix = format!("-{counter}");
        let candidate = format!("{}{suffix}", &base[..base.len().min(LIMIT - suffix.len())]);
        if !occupied.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!("profile code space is bounded by the PostgreSQL row count")
}

async fn fill_profile_codes(
    tx: &mut Transaction<'_, Postgres>, database: &Settings,
) -> Result<(), String> {
    let error = |stage, error| sql_diagnostic(database, stage, &error);
    query("LOCK TABLE public.llm_profiles IN EXCLUSIVE MODE").execute(&mut **tx).await
        .map_err(|e| error("lock existing LLM profile codes", e))?;
    let mut occupied: HashSet<String> = query_scalar(
        "SELECT code FROM public.llm_profiles WHERE code IS NOT NULL",
    ).fetch_all(&mut **tx).await.map_err(|e| error("read occupied LLM profile codes", e))?
     .into_iter().collect();
    let targets = query("SELECT id, label FROM public.llm_profiles WHERE code IS NULL ORDER BY id")
        .fetch_all(&mut **tx).await.map_err(|e| error("read LLM profiles needing codes", e))?;
    for row in targets {
        let id: i32 = row.try_get("id").map_err(|e| error("decode LLM profile id", e))?;
        let label: String = row.try_get("label").map_err(|e| error("decode LLM profile label", e))?;
        let code = profile_code(&label, &occupied);
        query("UPDATE public.llm_profiles SET code = $2 WHERE id = $1 AND code IS NULL")
            .bind(id).bind(&code).execute(&mut **tx).await
            .map_err(|e| error("save legacy LLM profile code", e))?;
        occupied.insert(code);
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Action { Initial, Codes }

impl NativeAction for Action {
    fn spec(&self) -> ActionSpec {
        match self {
            Self::Initial => ActionSpec {
                key: INITIAL, phase: "after_expand", checksum: "openrouter-reference-v2",
                compatible_checksums: &["openrouter-reference-v1"], required: true,
                requires_schema: &["llm_providers.catalog_code", "llms", "llm_profiles.code"],
                when_any: &[Trigger::AllTablesAdded(INSTALL_TABLES)],
            },
            Self::Codes => ActionSpec {
                key: CODES, phase: "after_expand", checksum: "ascii-stable-codes-v1",
                compatible_checksums: &[], required: true, requires_schema: &["llm_profiles.code"],
                when_any: &[Trigger::ColumnRequired("llm_profiles.code")],
            },
        }
    }

    fn can_resume_on_current_schema(&self) -> bool { true }

    async fn satisfied(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings,
    ) -> Result<bool, String> {
        let sql = match self {
            // A committed seed is not undone by a later administrator deletion.
            Self::Initial => HAS_INSTALL_PROVIDER,
            Self::Codes => "SELECT NOT EXISTS(SELECT 1 FROM public.llm_profiles WHERE code IS NULL)",
        };
        query_scalar(sql).fetch_one(&mut **tx).await
            .map_err(|error| sql_diagnostic(database, "verify LLM profile action", &error))
    }

    async fn apply(
        &self, tx: &mut Transaction<'_, Postgres>, database: &Settings, _previously_completed: bool,
    ) -> Result<(), String> {
        match self {
            Self::Initial => initialize_profiles(tx, database).await,
            Self::Codes => fill_profile_codes(tx, database).await,
        }
    }
}

pub fn register(catalogue: &mut Catalogue) -> Result<(), String> {
    catalogue.register("app.llm.profiles", Action::Initial)?;
    catalogue.register("app.llm.profiles", Action::Codes)
}
