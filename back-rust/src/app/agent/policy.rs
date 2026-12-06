//! Model-independent dispatch and plan validation.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{
    contracts::{InferenceError, Output},
    structured_output::{StructuredMode, StructuredOutputSpec},
};

pub(crate) mod plan;

const AI_EXCHANGE_MAX_DEPTH: usize = 5;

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
            "hermes" => (false, true, true),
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
pub(crate) struct TaskConstraints<'a> {
    pub forced_route: Option<&'a str>,
    pub forced_effort: Option<&'a str>,
    /// A planner or delegation child already has an assigned executor effort.
    pub child_effort: Option<Effort>,
    pub sender_is_ai: bool,
    pub current_message: &'a str,
    pub language: &'a str,
}

pub(crate) struct ConversationConstraints<'a> {
    pub sender_is_ai: bool,
    pub exchange_depth: usize,
    pub burst_limited: bool,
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
        /// A human conversation may carry a directive for a future Task, while
        /// the conversation itself remains standard direct execution.
        task_route_directive: Option<Route>,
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
            Self::InvalidForcedRoute => "Invalid forced Task route",
            Self::InvalidForcedEffort => "Invalid forced Task effort",
            Self::IncompatibleConstraints => "No Task execution choice satisfies the driver policy",
            Self::InvalidModelOutput => "Invalid dispatcher model output",
        })
    }
}

impl std::error::Error for DispatchError {}

pub(crate) fn task_dispatch(
    driver: DriverPolicy,
    constraints: TaskConstraints<'_>,
) -> Result<DispatchSelection, DispatchError> {
    let mut choices = driver.choices();
    let mut route = parse_forced_route(constraints.forced_route)?;
    let mut effort = parse_forced_effort(constraints.forced_effort)?;
    if !constraints.sender_is_ai {
        let tags = tags(constraints.current_message);
        // An explicitly authored override, including a historical blank value,
        // wins over a directive parsed from the current message.
        if constraints.forced_route.is_none() {
            route = tags
                .route()
                .filter(|route| choices.iter().any(|choice| choice.route == *route));
        }
        if constraints.forced_effort.is_none() {
            effort = tags.effort();
        }
    }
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
            mode: DispatchMode::Task,
            choices,
            language,
        })),
    }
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
    if constraints.exchange_depth >= AI_EXCHANGE_MAX_DEPTH {
        return fixed(
            DispatchChoice::END_STANDARD,
            Language::En,
            DispatchReason::ExchangeDepthCap,
            None,
        );
    }
    if constraints.burst_limited {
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
    task_route_directive: Option<Route>,
) -> DispatchSelection {
    DispatchSelection::Deterministic {
        decision: DispatchDecision::direct(choice, language),
        reason,
        task_route_directive,
    }
}

#[derive(Clone, Copy, Debug)]
enum DispatchMode {
    Task,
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
struct TaskModelDecision {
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
            DispatchMode::Task => ("galaris.dispatcher.active/v5", StructuredMode::Tool),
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
            DispatchMode::Task => self.choices[0],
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
            DispatchMode::Task => {
                let model: TaskModelDecision =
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

fn tags(text: &str) -> HumanDirectives {
    let is_word = |character: char| character.is_alphanumeric() || character == '_';
    let mut tags = HumanDirectives::default();
    for (offset, _) in text.match_indices('@') {
        // In particular, keep contact@plan.example and its Unicode equivalents as addresses.
        if text[..offset].chars().next_back().is_some_and(is_word) {
            continue;
        }
        let remaining = &text[offset + 1..];
        let end = remaining
            .find(|character| !is_word(character))
            .unwrap_or(remaining.len());
        match remaining[..end].to_ascii_lowercase().as_str() {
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
