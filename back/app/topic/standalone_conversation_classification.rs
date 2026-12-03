//! Preparation for the first human text in a direct Chat with no live Topic.
//!
//! The caller must own Messenger admission and the `topic.classify_message`
//! Dream claim before submitting anything. Preparing a proposal neither
//! creates a Topic nor grants permission to publish, classify or create one.

use galaris_database::{Error, Postgres, Row, Transaction, query, query_scalar};
use galaris_dream::topic_message_claim::{self as dream, Claim};
use galaris_i18n::{Language, render_prompt, t};
use galaris_llm::standalone_responses::topic_creation::{
    self as llm, Binding, Receipt, Request, Slot,
};
use galaris_messenger::{
    standalone_choices::lock_delivery_target,
    standalone_room_write::Target,
    standalone_topic_approval_outbound::{self as outbound, Delivery, Prompt},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(crate) const MECHANISM: &str = "topic.classify_message";
pub(crate) const PURPOSE: &str = "dream.topic_creation";

const MAX_UNIX_TIMESTAMP: i64 = 253_402_300_799;
const CREATION_INSTRUCTION: &str = "Creation stage: no existing dossier contains the marked message's durable subject. Propose one abstract, stable, non-redundant subject category; do not encode the action, solution, person, channel, or transient circumstance in its public metadata.";
const DEFAULT_SYSTEM_PROMPT: &str =
    include_str!("../../core/params/prompt_defaults/ai.topic-resolution-system-prompt.md");
type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) struct SourceScope<'a> {
    pub message: &'a str,
    pub room: &'a str,
    pub requester: i32,
    pub agent: i32,
}

pub(crate) struct LockedSource {
    target: Target,
    message: String,
    text: String,
    unix_seconds: i64,
    utc_second: String,
    system_prompt: String,
    language: Language,
    instance_language: Language,
}

/// Acquire Room then Message. The caller follows with the Dream receipt in
/// this transaction, never holding these locks over provider I/O.
pub(crate) async fn lock_source(
    tx: &mut Tx<'_>,
    scope: SourceScope<'_>,
) -> Result<Option<LockedSource>, Error> {
    if !canonical_uuid(scope.message) || !canonical_uuid(scope.room) {
        return Ok(None);
    }
    let Some(target) = lock_delivery_target(tx, scope.agent, scope.requester, scope.room).await?
    else {
        return Ok(None);
    };
    if target.room_topic.is_some() {
        return Ok(None);
    }
    let Some(row) = query(
        r#"SELECT m.text, trunc(extract(epoch FROM m.created_at))::bigint AS unix_seconds,
                  to_char(m.created_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS"+00:00"') AS utc_second,
                  coalesce((SELECT r.language FROM public.conversation_round_messages rm
                      JOIN public.conversation_rounds r ON r.id=rm.round_id
                      WHERE rm.message_id=m.id AND rm.role='input' ORDER BY r.created_at DESC LIMIT 1),
                      m.metadata->>'language') AS language
           FROM public.messenger_messages m
           WHERE m.id=$1::text::uuid AND m.messenger_room_id=$2::text::uuid AND m.requester_user_id=$3
             AND m.connection_id=$4 AND m.service_id=$5 AND m.sender_messenger_user_id=$6::text::uuid
             AND m.platform='internal' AND m.direction='inbound' AND m.status='admitted'
             AND m.topic_id IS NULL AND NOT m.topic_overridden AND m.deleted_at IS NULL
             AND NOT EXISTS (SELECT 1 FROM public.messenger_messages p WHERE p.messenger_room_id=m.messenger_room_id
                 AND (p.created_at,p.id)<(m.created_at,m.id) AND length(trim(p.text))>0)
             AND NOT EXISTS (SELECT 1 FROM public.topics t WHERE t.deleted_at IS NULL)
           FOR NO KEY UPDATE OF m"#,
    )
    .bind(scope.message).bind(scope.room).bind(scope.requester)
    .bind(target.connection).bind(target.service).bind(&target.human_id)
    .fetch_optional(&mut **tx).await? else { return Ok(None) };
    let text: String = row.try_get("text")?;
    if strip(&text).is_empty() {
        return Ok(None);
    }
    let mode: Option<String> = query_scalar(
        "SELECT value FROM public.params WHERE name='DREAM_TOPIC_CREATION_MODE' FOR SHARE",
    )
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    if mode.as_deref().is_some_and(|mode| mode != "propose") {
        return Ok(None);
    }
    let custom: Option<String> = query_scalar(
        "SELECT value FROM public.params WHERE name='ai.topic-resolution-system-prompt' FOR SHARE",
    )
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    let system_prompt = custom
        .as_deref()
        .map(strip)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| strip(DEFAULT_SYSTEM_PROMPT))
        .to_owned();
    let default = galaris_params::instance_default_language(tx).await?;
    let instance_language = galaris_i18n::default_language(default.as_deref());
    let locale: Option<String> = row.try_get("language")?;
    Ok(Some(LockedSource {
        target,
        message: scope.message.into(),
        text,
        unix_seconds: row.try_get("unix_seconds")?,
        utc_second: row.try_get("utc_second")?,
        system_prompt,
        language: galaris_i18n::resolve_language(None, locale.as_deref(), instance_language),
        instance_language,
    }))
}

impl LockedSource {
    pub(crate) fn prompt(&self, has_live_decision_and_text: bool) -> Option<CreationPrompt> {
        creation_prompt(
            &FirstInput {
                text: &self.text,
                unix_seconds: self.unix_seconds,
                utc_second: &self.utc_second,
                mode: "propose",
                inbound: true,
                topic_overridden: false,
                has_message_or_room_topic: false,
                has_previous_text: false,
                has_live_candidates: false,
                has_live_decision_and_text,
            },
            &self.system_prompt,
        )
    }

    /// Re-read the completed provider journal, not a result supplied by the
    /// caller. This source must have been acquired in the same transaction.
    /// The caller also proves the two live models before calling this method.
    pub(crate) async fn apply_completed(
        &self,
        tx: &mut Tx<'_>,
        claim: &Claim,
        binding: &Binding,
    ) -> Result<Option<Delivery>, Error> {
        if claim.source != self.message
            || claim.room != self.target.room
            || claim.agent != self.target.agent
            || claim.requester != self.target.requester
        {
            return Ok(None);
        }
        let Some(current) = dream::lock_current(tx, claim).await? else {
            return Ok(None);
        };
        // Scope and live model checks were performed in the caller's fence.
        let Some(expected) = self.prompt(true) else {
            return Ok(None);
        };
        let slot = Slot {
            receipt: &claim.receipt,
            lease: &claim.lease,
            message: &claim.source,
            agent: claim.agent,
            requester: claim.requester,
        };
        let request = Request {
            prompt: &expected.prompt,
            system_prompt: &expected.system_prompt,
        };
        let Receipt::Complete { output, cost } = llm::receipt(tx, slot, binding, &request).await?
        else {
            return Ok(None);
        };
        let topic: String = match &current.prepared_payload {
            None => {
                query_scalar("SELECT gen_random_uuid()::text")
                    .fetch_one(&mut **tx)
                    .await?
            }
            Some(payload) => payload["decision"]["topic_id"]
                .as_str()
                .ok_or_else(|| {
                    Error::Protocol(
                        "Existing Dream Topic proposal has no provisional identity".into(),
                    )
                })?
                .into(),
        };
        let payload = prepared_proposal(output, &topic, self.language)
            .ok_or_else(|| Error::Protocol("Completed Topic output is out of cohort".into()))?;
        if current
            .prepared_payload
            .is_some_and(|existing| existing != payload)
            || !dream::store_prepared(tx, claim, &payload, cost).await?
        {
            return Err(Error::Protocol(
                "Dream Topic checkpoint no longer matches".into(),
            ));
        }
        let delivery = self
            .publish_prepared(tx, &claim.receipt, &claim.lease, &payload)
            .await?;
        if !dream::settle(tx, claim, i32::from(delivery.is_some())).await? {
            return Err(Error::Protocol(
                "Dream Topic delivery lost its settlement lease".into(),
            ));
        }
        Ok(delivery)
    }

    /// The private provider payload is never emitted as Chat text. Delivery
    /// publishes only the redacted projection linked to its exact receipt.
    async fn publish_prepared(
        &self,
        tx: &mut Tx<'_>,
        receipt: &str,
        lease: &str,
        payload: &Value,
    ) -> Result<Option<Delivery>, Error> {
        let Some(presentation) =
            Presentation::from_payload(payload, self.language, self.instance_language)
        else {
            return Err(Error::Protocol(
                "Invalid prepared first Chat Topic proposal".into(),
            ));
        };
        outbound::stage(
            tx,
            &self.target,
            Prompt {
                receipt,
                lease,
                source: &self.message,
                title: &presentation.title,
                body: &presentation.body,
                language: self.language.code(),
                create_label: &presentation.create,
                reject_label: &presentation.reject,
                payload,
            },
            |reference| presentation.render(reference, self.language, self.instance_language),
        )
        .await
    }
}

struct Presentation {
    title: String,
    body: String,
    create: String,
    reject: String,
}

fn safe_text(value: &str) -> String {
    galaris_memory::redact_generated_text(strip(value))
        .unwrap_or_else(|| "[sensitive content omitted]".into())
}

impl Presentation {
    fn from_payload(payload: &Value, language: Language, default: Language) -> Option<Self> {
        if payload["language"] != language.code()
            || payload["creation_mode"] != "propose"
            || payload["classification_trigger"] != "message_admission"
            || payload["candidate_ids"] != json!([])
            || payload["candidate_options"] != json!([])
            || payload["decision"]["action"] != "create"
        {
            return None;
        }
        let decision = &payload["decision"];
        if !canonical_uuid(decision["topic_id"].as_str()?) {
            return None;
        }
        let title = safe_text(decision["title"].as_str()?);
        let mut description = safe_text(decision["description"].as_str()?);
        if description.is_empty() {
            description = t("dream.topic_approval.no_description", language, default).into();
        }
        let keywords: Option<Vec<_>> = decision["keywords"]
            .as_array()?
            .iter()
            .map(|value| value.as_str().map(safe_text))
            .collect();
        let mut keywords = keywords?.join(", ");
        if keywords.is_empty() {
            keywords = t("dream.topic_approval.no_keywords", language, default).into();
        }
        Some(Self {
            title: t("dream.topic_approval.title", language, default).into(),
            body: render_prompt(
                t("dream.topic_approval.body", language, default),
                &[],
                &[
                    ("title", Some(&title)),
                    ("description", Some(&description)),
                    ("keywords", Some(&keywords)),
                ],
            ),
            create: t("dream.topic_approval.create_option", language, default).into(),
            reject: t("dream.topic_approval.reject_option", language, default).into(),
        })
    }

    fn render(&self, reference: &str, language: Language, default: Language) -> String {
        let instruction = t("messenger_interactions.choose", language, default);
        let reference = render_prompt(
            t("messenger_interactions.reference", language, default),
            &[],
            &[("reference", Some(reference))],
        );
        format!(
            "**{}**\n\n{}\n\n{instruction}\n1. {}\n2. {}\n\n{reference}",
            self.title, self.body, self.create, self.reject
        )
    }
}

/// Facts from the already-authorized journal and the effective Dream profile.
/// This narrow branch is not a substitute for the sequential detector.
pub(crate) struct FirstInput<'a> {
    pub text: &'a str,
    pub unix_seconds: i64,
    /// UTC ISO-8601 projection from the committed message's timestamp, with
    /// seconds precision and `+00:00`, not a timestamp supplied by the browser.
    pub utc_second: &'a str,
    pub mode: &'a str,
    pub inbound: bool,
    pub topic_overridden: bool,
    pub has_message_or_room_topic: bool,
    pub has_previous_text: bool,
    pub has_live_candidates: bool,
    pub has_live_decision_and_text: bool,
}

pub(crate) struct CreationPrompt {
    pub prompt: String,
    pub system_prompt: String,
}

#[derive(Serialize)]
struct MessageTime<'a> {
    unix_seconds: i64,
    utc: &'a str,
}

#[derive(Serialize)]
struct CurrentMessage<'a> {
    index: u8,
    current_message: bool,
    role: &'static str,
    time: Option<MessageTime<'a>>,
    text: &'a str,
    context_truncated: bool,
}

fn strip(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}'))
}

/// Preserve the structured model's observed input with the current message
/// intact. The system prompt comes from the declared, live Topic parameter.
pub(crate) fn creation_prompt(
    source: &FirstInput<'_>,
    system_prompt: &str,
) -> Option<CreationPrompt> {
    let system_prompt = strip(system_prompt);
    if source.mode != "propose"
        || !source.inbound
        || source.topic_overridden
        || source.has_message_or_room_topic
        || source.has_previous_text
        || source.has_live_candidates
        || !source.has_live_decision_and_text
        || strip(source.text).is_empty()
        || system_prompt.is_empty()
    {
        return None;
    }
    let time = (1..=MAX_UNIX_TIMESTAMP)
        .contains(&source.unix_seconds)
        .then_some(MessageTime {
            unix_seconds: source.unix_seconds,
            utc: source.utc_second,
        });
    let source = serde_json::to_string(&CurrentMessage {
        index: 0,
        current_message: true,
        role: "user",
        time,
        text: source.text,
        context_truncated: false,
    })
    .ok()?;
    Some(CreationPrompt {
        prompt: format!(
            "Existing thematic dossiers (JSON):\n[]\n\nOrdered message window (one JSON object per line):\n{source}\n\n{CREATION_INSTRUCTION}"
        ),
        system_prompt: system_prompt.to_owned(),
    })
}

fn certain() -> f64 {
    1.0
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreationOutput {
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    keywords: Vec<String>,
    #[serde(default = "certain")]
    confidence: f64,
    #[serde(default)]
    reason: String,
}

/// Build the existing Dream prepared payload for this exact branch. `topic`
/// is the provisional UUID supplied by the claim owner, not a model value.
/// The same UUID must be kept on replay. The returned data is private. The
/// choice publisher must still apply its canonical redaction and authorization.
pub(crate) fn prepared_proposal(
    output: Value,
    topic: &str,
    language: galaris_i18n::Language,
) -> Option<Value> {
    let output: CreationOutput = serde_json::from_value(output).ok()?;
    if !canonical_uuid(topic)
        || strip(&output.title).is_empty()
        || output.title.chars().count() > 500
        || output.description.chars().count() > 4_000
        || output.reason.chars().count() > 500
        || output.keywords.len() > 20
        || !(0.0..=1.0).contains(&output.confidence)
    {
        return None;
    }
    let mut keywords = Vec::new();
    for raw in output.keywords {
        let word: String = strip(&raw).chars().take(80).collect();
        if !word.is_empty() && !keywords.contains(&word) {
            keywords.push(word);
        }
    }
    let decision = json!({
        "action": "create", "topic_id": topic,
        "title": strip(&output.title), "description": strip(&output.description),
        "keywords": keywords, "confidence": output.confidence, "reason": strip(&output.reason),
    });
    // The detector diagnostics preserve the original output before the runtime
    // catalog resolves its proposed identity. The durable decision carries it.
    let mut unassigned = decision.clone();
    unassigned["topic_id"] = Value::Null;
    Some(json!({
        "decision": decision, "candidate_ids": [], "candidate_options": [],
        "language": language.code(), "creation_mode": "propose",
        "diagnostics": {
            "topic_id": topic, "resolution": "create", "temporal_prior": null,
            "semantic_continuity": null, "classification": unassigned,
        },
        "classification_trigger": "message_admission",
    }))
}

fn canonical_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                matches!(*byte, b'0'..=b'9' | b'a'..=b'f')
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_message_shape_keeps_the_entire_source_and_declines_other_paths() {
        let mut input = FirstInput {
            text: "Parlons des étoiles.\nÀ nouveau.",
            unix_seconds: 1_767_225_600,
            utc_second: "2026-01-01T00:00:00+00:00",
            mode: "propose",
            inbound: true,
            topic_overridden: false,
            has_message_or_room_topic: false,
            has_previous_text: false,
            has_live_candidates: false,
            has_live_decision_and_text: true,
        };
        let prepared = creation_prompt(&input, "  Synthetic parameter  ").unwrap();
        assert_eq!(prepared.system_prompt, "Synthetic parameter");
        assert!(prepared.prompt.contains(concat!(
            "\n{\"index\":0,\"current_message\":true,\"role\":\"user\",\"time\":{",
            "\"unix_seconds\":1767225600,\"utc\":\"2026-01-01T00:00:00+00:00\"},",
            "\"text\":\"Parlons des étoiles.\\nÀ nouveau.\",\"context_truncated\":false}\n"
        )));
        let changes: [fn(&mut FirstInput<'_>); 7] = [
            |i: &mut FirstInput<'_>| i.mode = "auto",
            |i: &mut FirstInput<'_>| i.topic_overridden = true,
            |i: &mut FirstInput<'_>| i.has_message_or_room_topic = true,
            |i: &mut FirstInput<'_>| i.has_previous_text = true,
            |i: &mut FirstInput<'_>| i.has_live_candidates = true,
            |i: &mut FirstInput<'_>| i.has_live_decision_and_text = false,
            |i: &mut FirstInput<'_>| i.inbound = false,
        ];
        for change in changes {
            let mut denied = FirstInput { ..input };
            change(&mut denied);
            assert!(creation_prompt(&denied, "Synthetic parameter").is_none());
        }
        input.text = "\u{1f} ";
        assert!(creation_prompt(&input, "Synthetic parameter").is_none());
    }

    #[test]
    fn provisional_identity_and_private_payload_match_dream() {
        let id = "f953167a-6c47-4e16-b829-b82e525a7eb4";
        let word = "é".repeat(80);
        let output = json!({"title":" Astronomie ", "keywords":[" espace ", "espace", format!("{word}x"), word, " "]});
        let ready = prepared_proposal(output, id, galaris_i18n::Language::French).unwrap();
        assert_eq!(
            ready,
            json!({
                "decision": {"action":"create", "topic_id":id, "title":"Astronomie", "description":"",
                             "keywords":["espace", word], "confidence":1.0, "reason":""},
                "candidate_ids":[], "candidate_options":[], "language":"fr", "creation_mode":"propose",
                "classification_trigger":"message_admission",
                "diagnostics": {"topic_id":id, "resolution":"create", "temporal_prior":null,
                    "semantic_continuity":null, "classification":{"action":"create", "topic_id":null,
                        "title":"Astronomie", "description":"", "keywords":["espace", word], "confidence":1.0, "reason":""}},
            })
        );
        for bad in [
            json!({"title":" "}),
            json!({"title":"Valid", "confidence":1.5}),
            json!({"title":"Valid", "topic_id":id}),
            json!({"title":"Valid", "keywords":[null]}),
        ] {
            assert!(prepared_proposal(bad, id, galaris_i18n::Language::French).is_none());
        }
    }

    #[test]
    fn choice_is_localized_and_redacts_model_derived_text_before_publication() {
        let payload = prepared_proposal(
            json!({"title":"Astronomie", "description":"token=synthetic-fixture-only", "keywords":["ciel"]}),
            "f953167a-6c47-4e16-b829-b82e525a7eb4",
            Language::French,
        )
        .unwrap();
        let proposal =
            Presentation::from_payload(&payload, Language::French, Language::English).unwrap();
        let rendered = proposal.render("A012BC34", Language::French, Language::English);
        assert_eq!(
            rendered,
            concat!(
                "**Autorisation de créer un sujet**\n\nJe propose de créer un nouveau sujet : **Astronomie**.\n\n",
                "token=[redacted]\n\nMots-clés : ciel\n\nRéponds avec le numéro correspondant :\n",
                "1. Créer ce nouveau sujet\n2. Ne pas classer cette activité\n\nRéférence : #A012BC34",
            )
        );
        assert!(!rendered.contains("synthetic-fixture-only"));
    }
}
