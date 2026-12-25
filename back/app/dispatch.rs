//! Model-independent dispatch and plan validation.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::harness::{
    contracts::{InferenceError, Output},
    structured_output::{StructuredMode, StructuredOutputSpec},
};

pub(crate) mod plan;

const AI_EXCHANGE_MAX_DEPTH: usize = 5;
const AI_EXCHANGE_GAP_SECONDS: i64 = 600;
const AI_BURST_WINDOW_SECONDS: i64 = 60;
pub(crate) const AI_BURST_MAX: usize = 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Effort {
    #[default]
    Standard,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub(crate) enum Route {
    Exec,
    Plan,
    End,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Organization {
    #[default]
    Direct,
    Tracked,
    Clarify,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Language {
    #[default]
    En,
    Fr,
    Zh,
}

impl Language {
    fn from_hint(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "fr" => Self::Fr,
            "zh" => Self::Zh,
            _ => Self::En,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DispatchChoice {
    pub route: Route,
    pub effort: Effort,
}

impl DispatchChoice {
    const EXEC_STANDARD: Self = Self {
        route: Route::Exec,
        effort: Effort::Standard,
    };
    const EXEC_HIGH: Self = Self {
        route: Route::Exec,
        effort: Effort::High,
    };
    const PLAN_HIGH: Self = Self {
        route: Route::Plan,
        effort: Effort::High,
    };
    const END_STANDARD: Self = Self {
        route: Route::End,
        effort: Effort::Standard,
    };

    pub(crate) fn work_code(self) -> Option<&'static str> {
        match (self.route, self.effort) {
            (Route::Exec, Effort::Standard) => Some("EXEC:standard"),
            (Route::Exec, Effort::High) => Some("EXEC:high"),
            (Route::Plan, Effort::High) => Some("PLAN:high"),
            _ => None,
        }
    }

    pub(crate) fn work_projection(self, model: bool) -> Option<Value> {
        self.work_code()?;
        Some(serde_json::json!({
            "route": if self.route == Route::Plan { "plan" } else { "exec" },
            "effort": self.effort,
            "source": if model { "model" } else { "policy" }
        }))
    }
}

/// Project the validated choice of the existing dispatcher inference. The
/// Work owner still verifies its lease, model targets and handoff separately.
#[cfg(test)]
pub(crate) fn work_model_route(frozen: &Value, output: &Value) -> Option<Value> {
    if frozen["purpose"] != "agent.dispatch" {
        return None;
    }
    let choices: Vec<DispatchChoice> =
        serde_json::from_value(frozen["work_dispatch_choices"].clone()).ok()?;
    let selected = match frozen["output"]["kind"].as_str()? {
        "decision" => {
            let questions = serde_json::from_value(frozen["output"]["questions"].clone()).ok()?;
            let result: super::harness::decision::DecisionResult =
                serde_json::from_value(output.clone()).ok()?;
            result.validate(&questions).ok()?;
            let code = result.answers.get("dispatch")?.choice.as_str();
            *choices.iter().find(|choice| choice.work_code() == Some(code))?
        }
        "registered" if frozen["output"]["spec"]["contract"] == "galaris.dispatcher.active/v5" => {
            serde_json::from_value(output.clone()).ok()?
        }
        _ => return None,
    };
    if !choices.contains(&selected) {
        return None;
    }
    selected.work_projection(true)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DispatchDecision {
    #[serde(flatten)]
    pub choice: DispatchChoice,
    #[serde(default)]
    pub language: Language,
    #[serde(default)]
    pub organization: Organization,
    #[serde(default)]
    pub clarification_questions: Vec<String>,
}

impl DispatchDecision {
    fn direct(choice: DispatchChoice, language: Language) -> Self {
        Self {
            choice,
            language,
            organization: Organization::Direct,
            clarification_questions: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DriverPolicy {
    pub use_planner: bool,
    pub supports_high_effort: bool,
    pub uses_llm_calls: bool,
}

impl DriverPolicy {
    /// Only an absent historical code selects the internal driver by default.
    /// These are policy declarations. Driver availability is a separate check.
    pub fn for_driver(code: Option<&str>) -> Result<Self, DispatchError> {
        let code = code.unwrap_or("internal").trim().to_ascii_lowercase();
        let (use_planner, supports_high_effort, uses_llm_calls) = match code.as_str() {
            "internal" | "claude_embedded" => (true, true, true),
            "openai_messages" => (false, false, false),
            _ => return Err(DispatchError::UnknownDriver),
        };
        Ok(Self {
            use_planner,
            supports_high_effort,
            uses_llm_calls,
        })
    }

    fn choices(self) -> Vec<DispatchChoice> {
        let mut choices = vec![DispatchChoice::EXEC_STANDARD];
        if self.uses_llm_calls && self.supports_high_effort {
            choices.push(DispatchChoice::EXEC_HIGH);
        }
        if self.use_planner {
            choices.push(DispatchChoice::PLAN_HIGH);
        }
        choices
    }
}

#[derive(Default)]
pub(crate) struct WorkConstraints<'a> {
    pub forced_route: Option<&'a str>,
    pub forced_effort: Option<&'a str>,
    /// A planner or delegation child already has an assigned executor effort.
    pub child_effort: Option<Effort>,
    pub sender_is_ai: bool,
    pub current_message: &'a str,
    pub language: &'a str,
}

#[derive(Default)]
pub(crate) struct ConversationConstraints<'a> {
    pub sender_is_ai: bool,
    /// Ordered journal messages ending with the current input. Never
    /// populate this field from a client's untrusted OpenAI transcript.
    pub history: &'a [Value],
    pub ai_gate_enabled: bool,
    pub dispatcher_model_available: bool,
    pub objective: &'a str,
    pub language: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DispatchReason {
    OnlyPermittedChoice,
    HumanSender,
    ExchangeDepthCap,
    BurstCap,
    GateDisabled,
    NoDispatcherModel,
}

#[derive(Debug)]
pub(crate) enum DispatchSelection {
    Deterministic {
        decision: DispatchDecision,
        reason: DispatchReason,
        /// A human conversation may carry a directive for a future Work, while
        /// the conversation itself remains standard direct execution.
        work_route_directive: Option<Route>,
    },
    Infer(DispatchChoices),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DispatchError {
    UnknownDriver,
    InvalidForcedRoute,
    InvalidForcedEffort,
    IncompatibleConstraints,
    InvalidModelOutput,
}

impl std::fmt::Display for DispatchError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(match self {
            Self::UnknownDriver => "Unknown agent driver",
            Self::InvalidForcedRoute => "Invalid forced Work route",
            Self::InvalidForcedEffort => "Invalid forced Work effort",
            Self::IncompatibleConstraints => "No Work execution choice satisfies the driver policy",
            Self::InvalidModelOutput => "Invalid dispatcher model output",
        })
    }
}

impl std::error::Error for DispatchError {}

pub(crate) fn work_dispatch(
    driver: DriverPolicy,
    constraints: WorkConstraints<'_>,
) -> Result<DispatchSelection, DispatchError> {
    let mut choices = driver.choices();
    let (route, effort) = if constraints.sender_is_ai {
        (constraints.forced_route, constraints.forced_effort)
    } else {
        human_work_controls(
            driver,
            constraints.current_message,
            constraints.forced_route,
            constraints.forced_effort,
        )
    };
    let route = parse_forced_route(route)?;
    let mut effort = parse_forced_effort(effort)?;
    if let Some(assigned) = constraints.child_effort {
        choices.retain(|item| item.route == Route::Exec);
        effort = effort.or(Some(assigned));
    }
    choices.retain(|item| {
        route.is_none_or(|route| route == item.route)
            && effort.is_none_or(|effort| effort == item.effort)
    });
    let language = Language::from_hint(constraints.language);
    match choices.as_slice() {
        [] => Err(DispatchError::IncompatibleConstraints),
        [choice] => Ok(fixed(
            *choice,
            language,
            DispatchReason::OnlyPermittedChoice,
            None,
        )),
        _ => Ok(DispatchSelection::Infer(DispatchChoices {
            mode: DispatchMode::Work,
            choices,
            language,
        })),
    }
}

fn peer_limits(history: &[Value]) -> (usize, bool) {
    let timestamp = |row: &Value| {
        row.get("time")
            .or_else(|| row.get("timestamp"))
            .and_then(Value::as_f64)
            .map(|t| t as i64)
            .filter(|&t| t != 0)
    };
    let is_peer = |row: &Value| match row.get("sender").and_then(Value::as_object) {
        Some(sender) => sender.get("agent_id").is_some_and(Value::is_i64),
        None => row["sender_is_ai"] == true,
    };
    // Missing times count towards both guards. A long pause ends the
    // current thread. Burst uses the last timestamp, not adjacent gaps.
    let recent = history.iter().rev().take_while(|row| is_peer(row));
    let mut previous: Option<i64> = None;
    let depth = recent
        .clone()
        .take(AI_EXCHANGE_MAX_DEPTH)
        .take_while(|row| {
            let current = timestamp(row);
            let gap = previous.zip(current).is_some_and(|(later, earlier)| {
                later.saturating_sub(earlier) > AI_EXCHANGE_GAP_SECONDS
            });
            previous = current.or(previous);
            !gap
        })
        .count();
    let anchor = history.iter().rev().find_map(timestamp);
    let burst = recent
        .take(AI_BURST_MAX)
        .take_while(|row| {
            anchor.zip(timestamp(row)).is_none_or(|(later, earlier)| {
                later.saturating_sub(earlier) <= AI_BURST_WINDOW_SECONDS
            })
        })
        .count();
    (depth.max(1), burst >= AI_BURST_MAX)
}

pub(crate) fn conversation_dispatch(constraints: ConversationConstraints<'_>) -> DispatchSelection {
    let language = Language::from_hint(constraints.language);
    if !constraints.sender_is_ai {
        return fixed(
            DispatchChoice::EXEC_STANDARD,
            language,
            DispatchReason::HumanSender,
            tags(constraints.objective).route(),
        );
    }
    let (depth, burst_limited) = peer_limits(constraints.history);
    if depth >= AI_EXCHANGE_MAX_DEPTH {
        return fixed(
            DispatchChoice::END_STANDARD,
            Language::En,
            DispatchReason::ExchangeDepthCap,
            None,
        );
    }
    if burst_limited {
        return fixed(
            DispatchChoice::END_STANDARD,
            Language::En,
            DispatchReason::BurstCap,
            None,
        );
    }
    if !constraints.ai_gate_enabled {
        return fixed(
            DispatchChoice::EXEC_STANDARD,
            language,
            DispatchReason::GateDisabled,
            None,
        );
    }
    if !constraints.dispatcher_model_available {
        return fixed(
            DispatchChoice::EXEC_STANDARD,
            language,
            DispatchReason::NoDispatcherModel,
            None,
        );
    }
    DispatchSelection::Infer(DispatchChoices {
        mode: DispatchMode::PeerConversation,
        choices: vec![DispatchChoice::EXEC_STANDARD, DispatchChoice::END_STANDARD],
        language,
    })
}

fn fixed(
    choice: DispatchChoice,
    language: Language,
    reason: DispatchReason,
    work_route_directive: Option<Route>,
) -> DispatchSelection {
    DispatchSelection::Deterministic {
        decision: DispatchDecision::direct(choice, language),
        reason,
        work_route_directive,
    }
}

#[derive(Clone, Copy, Debug)]
enum DispatchMode {
    Work,
    PeerConversation,
}

#[derive(Debug)]
pub(crate) struct DispatchChoices {
    mode: DispatchMode,
    choices: Vec<DispatchChoice>,
    language: Language,
}

#[derive(Deserialize)]
struct ModelDecision {
    route: Route,
    #[serde(default)]
    effort: Effort,
    #[serde(default)]
    language: Value,
}

#[derive(Deserialize)]
struct WorkModelDecision {
    #[serde(flatten)]
    decision: ModelDecision,
    #[serde(default)]
    organization: Organization,
    #[serde(default)]
    clarification_questions: Vec<String>,
}

impl DispatchChoices {
    pub fn choices(&self) -> &[DispatchChoice] {
        &self.choices
    }

    pub fn output(&self) -> Result<Output, InferenceError> {
        let (contract, mode) = match self.mode {
            DispatchMode::Work => ("galaris.dispatcher.active/v5", StructuredMode::Tool),
            DispatchMode::PeerConversation => (
                "galaris.dispatcher.conversation/v2",
                StructuredMode::Prompted,
            ),
        };
        let spec = StructuredOutputSpec::specification(contract, mode, Map::new())?;
        Ok(Output::Registered { spec })
    }

    /// Called only on provider failure or malformed output. An unavailable
    /// dispatch model is handled explicitly by the caller before inference.
    pub fn fallback(&self) -> DispatchDecision {
        let choice = match self.mode {
            DispatchMode::Work => self.choices[0],
            DispatchMode::PeerConversation => DispatchChoice::END_STANDARD,
        };
        DispatchDecision::direct(choice, self.language)
    }

    pub fn resolve_model_output(&self, value: Value) -> Result<DispatchDecision, DispatchError> {
        match self.mode {
            DispatchMode::PeerConversation => {
                let model: ModelDecision =
                    serde_json::from_value(value).map_err(|_| DispatchError::InvalidModelOutput)?;
                let choice = match (model.route, model.effort) {
                    (Route::Exec, Effort::Standard) => DispatchChoice::EXEC_STANDARD,
                    (Route::End, Effort::Standard) => DispatchChoice::END_STANDARD,
                    _ => return Err(DispatchError::InvalidModelOutput),
                };
                let language = Language::from_hint(model.language.as_str().unwrap_or_default());
                Ok(DispatchDecision::direct(choice, language))
            }
            DispatchMode::Work => {
                let model: WorkModelDecision =
                    serde_json::from_value(value).map_err(|_| DispatchError::InvalidModelOutput)?;
                let ModelDecision {
                    route,
                    effort,
                    language,
                } = model.decision;
                let language = Language::from_hint(language.as_str().unwrap_or_default());
                if route == Route::End || model.clarification_questions.len() > 3 {
                    return Err(DispatchError::InvalidModelOutput);
                }
                let first = self.choices[0];
                let route = if self.choices.iter().any(|choice| choice.route == route) {
                    route
                } else {
                    first.route
                };
                let effort = if self
                    .choices
                    .iter()
                    .all(|choice| choice.effort == first.effort)
                {
                    first.effort
                } else if route == Route::Plan {
                    Effort::High
                } else {
                    effort
                };
                let choice = DispatchChoice { route, effort };
                Ok(DispatchDecision {
                    choice: if self.choices.contains(&choice) {
                        choice
                    } else {
                        first
                    },
                    language,
                    organization: model.organization,
                    clarification_questions: model.clarification_questions,
                })
            }
        }
    }
}

fn parse_forced_route(value: Option<&str>) -> Result<Option<Route>, DispatchError> {
    match value
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase()
        .as_str()
    {
        "" => Ok(None),
        "EXEC" => Ok(Some(Route::Exec)),
        "PLAN" => Ok(Some(Route::Plan)),
        _ => Err(DispatchError::InvalidForcedRoute),
    }
}

fn parse_forced_effort(value: Option<&str>) -> Result<Option<Effort>, DispatchError> {
    match value
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "" => Ok(None),
        "standard" => Ok(Some(Effort::Standard)),
        "high" => Ok(Some(Effort::High)),
        _ => Err(DispatchError::InvalidForcedEffort),
    }
}

#[derive(Default)]
struct HumanDirectives {
    exec: bool,
    plan: bool,
    standard: bool,
    high: bool,
}

impl HumanDirectives {
    fn route(&self) -> Option<Route> {
        match (self.exec, self.plan) {
            (true, false) => Some(Route::Exec),
            (false, true) => Some(Route::Plan),
            _ => None,
        }
    }

    fn effort(&self) -> Option<Effort> {
        match (self.standard, self.high) {
            (true, false) => Some(Effort::Standard),
            (false, true) => Some(Effort::High),
            _ => None,
        }
    }
}

/// A human can constrain either dimension in the objective. The form takes
/// precedence independently per field. Save these choices only at launch so
/// editing the text of an unstarted draft cannot leave stale constraints.
pub(crate) fn human_work_controls<'a>(
    policy: DriverPolicy,
    text: &str,
    route: Option<&'a str>,
    effort: Option<&'a str>,
) -> (Option<&'a str>, Option<&'a str>) {
    let tags = tags(text);
    let route = route.or_else(|| match tags.route() {
        Some(Route::Exec) => Some("EXEC"),
        Some(Route::Plan) if policy.use_planner => Some("PLAN"),
        _ => None,
    });
    let effort = effort.or_else(|| match tags.effort() {
        Some(Effort::Standard) => Some("standard"),
        Some(Effort::High) => Some("high"),
        None => None,
    });
    (route, effort)
}

/// Return original byte offsets so command extraction and routing agree even
/// when the message contains quoted examples or Markdown code.
pub(crate) fn directives(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let word = |character: char| character.is_alphanumeric() || character == '_';
    let mut closing = None;
    let mut code: Option<(char, usize)> = None;
    let mut delimiter_end = 0;
    let mut escaped = false;
    let mut at_start = true;
    let mut quoted_line = false;
    text.char_indices().filter_map(move |(offset, character)| {
        if offset < delimiter_end {
            return None;
        }
        if character == '\n' {
            at_start = true;
            quoted_line = false;
            escaped = false;
            return None;
        }
        let line_start = at_start;
        if at_start && !character.is_whitespace() {
            quoted_line = character == '>';
            at_start = false;
        }
        if let Some((marker, length)) = code {
            if marker == character && (length < 3 || line_start) {
                let run = text[offset..]
                    .bytes()
                    .take_while(|c| *c == marker as u8)
                    .count();
                delimiter_end = offset + run;
                if run == length || (length >= 3 && run > length) {
                    code = None;
                }
            }
            return None;
        }
        if quoted_line || std::mem::take(&mut escaped) {
            return None;
        }
        if character == '\\' {
            escaped = true;
            return None;
        }
        if let Some(end) = closing {
            if character == end {
                closing = None;
            }
            return None;
        }
        let boundary = !text[..offset].chars().next_back().is_some_and(word);
        match character {
            '«' => closing = Some('»'),
            '“' => closing = Some('”'),
            '‘' => closing = Some('’'),
            '"' => closing = Some(character),
            '`' | '~' => {
                let run = text[offset..]
                    .bytes()
                    .take_while(|c| *c == character as u8)
                    .count();
                delimiter_end = offset + run;
                if character == '`' || (line_start && run >= 3) {
                    code = Some((character, run));
                }
            }
            '\'' if boundary => closing = Some(character),
            '@' if boundary => {
                let tail = &text[offset + 1..];
                let end = tail.find(|ch| !word(ch)).unwrap_or(tail.len());
                return Some((offset, &tail[..end]));
            }
            _ => {}
        }
        None
    })
}

/// Only inspect the human message, never a prepared objective or model context.
pub(crate) fn requested_route(text: &str) -> Option<&'static str> {
    let DispatchSelection::Deterministic {
        work_route_directive,
        ..
    } = conversation_dispatch(ConversationConstraints {
        sender_is_ai: false,
        objective: text,
        ..Default::default()
    })
    else {
        return None;
    };
    match work_route_directive {
        Some(Route::Plan) => Some("PLAN"),
        Some(Route::Exec) => Some("EXEC"),
        _ => None,
    }
}

fn tags(text: &str) -> HumanDirectives {
    let mut tags = HumanDirectives::default();
    for (_, directive) in directives(text) {
        match directive.to_ascii_lowercase().as_str() {
            "exec" => tags.exec = true,
            "plan" => tags.plan = true,
            "standard" => tags.standard = true,
            "high" => tags.high = true,
            _ => {}
        }
    }
    tags
}

#[cfg(test)]
mod tests;
