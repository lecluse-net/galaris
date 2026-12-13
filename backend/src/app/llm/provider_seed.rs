use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use super::profile_admin;
use crate::core::dbadmin::module_actions::{ModuleAction, Phase, Requirement};

pub(super) const INITIAL_CONFIGURATION: ModuleAction = ModuleAction {
    key: "app.llm.initial_configuration",
    phase: Phase::AfterExpand,
    checksum: "openrouter-reference-v1",
    compatible_checksums: &[],
    once_per_checksum: true,
    required: true,
    contractions: &[],
    requires_schema: &[
        Requirement {
            table: "llm_providers",
            column: Some("catalog_code"),
        },
        Requirement {
            table: "llms",
            column: Some("service_capabilities"),
        },
        Requirement {
            table: "llm_profiles",
            column: Some("text_standard_llm_id"),
        },
    ],
    predicate: |delta| {
        ["llm_providers", "llms", "llm_profiles"]
            .into_iter()
            .all(|table| delta.table_added(table))
    },
    apply: |conn, _| {
        Box::pin(async move {
            if initial_exists(conn).await? {
                return Ok(());
            }
            let profile = &crate::bridge::openrouter::PROVIDER_PROFILE;
            let provider: i32 = sqlx::query_scalar(
                "INSERT INTO public.llm_providers (name,catalog_code,provider_type,base_url)
            VALUES($1,$2,$3,$4) RETURNING id",
            )
            .bind(profile.display_name)
            .bind(profile.code)
            .bind(profile.provider_type)
            .bind(profile.base_url)
            .fetch_one(&mut *conn)
            .await?;
            let mut ids = BTreeMap::new();
            for model in DEFAULT_MODELS {
                let input = |key| model.input.contains(&key);
                let output = |key| model.output.contains(&key);
                let id:i32=sqlx::query_scalar("INSERT INTO public.llms
                (llm_provider_id,code,llm_name,label,primary_capability,service_capabilities,context_length,
                 input_text,input_image,input_file,input_video,input_audio,output_text,output_image,output_file,output_video,output_audio)
                VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17) RETURNING id")
                .bind(provider).bind(model.code).bind(model.name).bind(model.label)
                .bind(model.capabilities[0]).bind(json!(model.capabilities)).bind(model.context)
                .bind(input("text")).bind(input("image")).bind(input("file")).bind(input("video")).bind(input("audio"))
                .bind(output("text")).bind(output("image")).bind(output("file")).bind(output("video")).bind(output("audio"))
                .fetch_one(&mut *conn).await?;
                ids.insert(model.code, id);
            }
            let profile: i32 =
                match sqlx::query_scalar("SELECT id FROM public.llm_profiles ORDER BY id LIMIT 1")
                    .fetch_optional(&mut *conn)
                    .await?
                {
                    Some(id) => id,
                    None => {
                        sqlx::query_scalar(
                            "INSERT INTO public.llm_profiles(code,label,created_at,updated_at)
                VALUES('defaut','Défaut',now(),now()) RETURNING id",
                        )
                        .fetch_one(&mut *conn)
                        .await?
                    }
                };
            let selection: Map<String, Value> = SELECTIONS
                .iter()
                .map(|(field, code)| (field.to_string(), json!(ids[code])))
                .collect();
            let columns = SELECTIONS
                .iter()
                .map(|(field, _)| format!("{field}=v.{field}"))
                .collect::<Vec<_>>()
                .join(", ");
            sqlx::query(&format!(
                "UPDATE public.llm_profiles p SET {columns}, updated_at=now(),
            text_ultra_low_reasoning_effort='none',text_low_reasoning_effort='low',
            text_standard_reasoning_effort='medium',text_high_reasoning_effort='high',
            decision_fallback_policy='text_on_failure'
            FROM jsonb_populate_record(NULL::public.llm_profiles,$2) v WHERE p.id=$1"
            ))
            .bind(profile)
            .bind(Value::Object(selection))
            .execute(&mut *conn)
            .await?;
            Ok(())
        })
    },
    postcondition: |conn, _| Box::pin(async move { Ok(initial_exists(conn).await?) }),
};

async fn initial_exists(conn: &mut sqlx::PgConnection) -> Result<bool, sqlx::Error> {
    // Tombstones stop retries from restoring a provider removed by its operator.
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.llm_providers WHERE catalog_code='openrouter')",
    )
    .fetch_one(conn)
    .await
}

pub(super) const PROFILE_CODES: ModuleAction = ModuleAction {
    key: "app.llm.profile_codes",
    phase: Phase::AfterExpand,
    checksum: "ascii-stable-codes-v1",
    compatible_checksums: &[],
    once_per_checksum: false,
    required: true,
    contractions: &[],
    requires_schema: &[Requirement {
        table: "llm_profiles",
        column: Some("code"),
    }],
    predicate: |delta| delta.requires_backfill("llm_profiles", "code"),
    apply: |conn, _| {
        Box::pin(async move {
            let mut used: BTreeSet<String> =
                sqlx::query_scalar("SELECT code FROM public.llm_profiles WHERE code IS NOT NULL")
                    .fetch_all(&mut *conn)
                    .await?
                    .into_iter()
                    .collect();
            let rows:Vec<(i32,String)>=sqlx::query_as("SELECT id,label FROM public.llm_profiles WHERE code IS NULL ORDER BY id FOR UPDATE")
            .fetch_all(&mut *conn).await?;
            for (id, label) in rows {
                let code = profile_admin::next_code(conn, &label, &used).await?;
                sqlx::query("UPDATE public.llm_profiles SET code=$2 WHERE id=$1")
                    .bind(id)
                    .bind(&code)
                    .execute(&mut *conn)
                    .await?;
                used.insert(code);
            }
            Ok(())
        })
    },
    postcondition: |conn, _| {
        Box::pin(async move {
            Ok(sqlx::query_scalar(
                "SELECT NOT EXISTS(SELECT FROM public.llm_profiles WHERE code IS NULL)",
            )
            .fetch_one(conn)
            .await?)
        })
    },
};

struct Model {
    code: &'static str,
    name: &'static str,
    label: &'static str,
    capabilities: &'static [&'static str],
    context: Option<i32>,
    input: &'static [&'static str],
    output: &'static [&'static str],
}

const DEFAULT_MODELS: &[Model] = &[
    Model {
        code: "deepseek-deepseek-v4.1-flash-1017",
        name: "deepseek/deepseek-v4.1-flash-1017",
        label: "DeepSeek: DeepSeek V4.1 Flash 1017",
        capabilities: &["vision", "chat"],
        context: Some(1048576),
        input: &["text", "image"],
        output: &["text"],
    },
    Model {
        code: "openai-gpt-5.4-nano",
        name: "openai/gpt-5.4-nano",
        label: "GPT 5.4 Nano",
        capabilities: &["vision", "chat"],
        context: Some(400000),
        input: &["text", "image", "file"],
        output: &["text"],
    },
    Model {
        code: "whisper",
        name: "openai/whisper-large-v3",
        label: "Whisper",
        capabilities: &["transcription"],
        context: None,
        input: &["text", "audio"],
        output: &["text", "audio"],
    },
    Model {
        code: "minimax-hailuo-3-max",
        name: "minimax/hailuo-3-max",
        label: "MiniMax: Hailuo 3 Max",
        capabilities: &["chat", "video_generation"],
        context: None,
        input: &["text"],
        output: &["video"],
    },
    Model {
        code: "google-lyria-3-clip-preview",
        name: "google/lyria-3-clip-preview",
        label: "Google: Lyria 3 Clip Preview",
        capabilities: &["music_generation"],
        context: Some(1048576),
        input: &["text", "image"],
        output: &["text", "audio"],
    },
    Model {
        code: "typesafe-jev-1.13",
        name: "typesafe/jev-1.13",
        label: "TypeSafe: Jev 1.13",
        capabilities: &["decision"],
        context: Some(32000),
        input: &["text"],
        output: &[],
    },
    Model {
        code: "qwen-qwen3-embedding-4b",
        name: "qwen/qwen3-embedding-4b",
        label: "Qwen: Qwen3 Embedding 4B",
        capabilities: &["embedding"],
        context: Some(32768),
        input: &["text"],
        output: &[],
    },
    Model {
        code: "google-gemini-3-pro-image",
        name: "google/gemini-3-pro-image",
        label: "Google: Nano Banana Pro (Gemini 3 Pro Image)",
        capabilities: &["image_generation", "vision", "chat"],
        context: Some(131072),
        input: &["text", "image"],
        output: &["text", "image"],
    },
    Model {
        code: "nvidia-nemotron-3-nano-omni-30b-a3b-reasoning-free",
        name: "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free",
        label: "NVIDIA: Nemotron 3 Nano Omni (free)",
        capabilities: &[
            "vision",
            "chat",
            "audio_understanding",
            "video_understanding",
        ],
        context: Some(256000),
        input: &["text", "image", "video", "audio"],
        output: &["text"],
    },
];

const SELECTIONS: &[(&str, &str)] = &[
    ("text_ultra_low_llm_id", "deepseek-deepseek-v4.1-flash-1017"),
    ("text_low_llm_id", "deepseek-deepseek-v4.1-flash-1017"),
    ("text_standard_llm_id", "deepseek-deepseek-v4.1-flash-1017"),
    ("text_high_llm_id", "deepseek-deepseek-v4.1-flash-1017"),
    ("vision_llm_id", "deepseek-deepseek-v4.1-flash-1017"),
    ("document_llm_id", "openai-gpt-5.4-nano"),
    ("transcription_llm_id", "whisper"),
    ("video_generation_llm_id", "minimax-hailuo-3-max"),
    ("music_generation_llm_id", "google-lyria-3-clip-preview"),
    ("decision_llm_id", "typesafe-jev-1.13"),
    ("vector_llm_id", "qwen-qwen3-embedding-4b"),
    ("image_llm_id", "google-gemini-3-pro-image"),
    (
        "audio_llm_id",
        "nvidia-nemotron-3-nano-omni-30b-a3b-reasoning-free",
    ),
    (
        "video_llm_id",
        "nvidia-nemotron-3-nano-omni-30b-a3b-reasoning-free",
    ),
];
