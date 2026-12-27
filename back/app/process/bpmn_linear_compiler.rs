//! Compile closed historical workflows with plain activities, deterministic
//! gateways and explicit embedded loop bodies.
//!
//! An unfamiliar shape is not invalid; the caller must keep the existing
//! compiler in charge of it. Archival validation does not imply launch
//! admission. This compiler never reserializes the input diagram.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use xml::reader::{ParserConfig, XmlEvent};

#[path = "bpmn_legacy_activities.rs"]
mod activities;
#[path = "bpmn_legacy_actors.rs"]
mod actors;
#[path = "bpmn_legacy_calls.rs"]
mod calls;
#[path = "bpmn_legacy_collections.rs"]
mod collections;
#[path = "bpmn_document_ports.rs"]
mod document_ports;
#[path = "bpmn_legacy_human.rs"]
mod human;
#[path = "bpmn_legacy_timers.rs"]
pub(super) mod timers;
pub(super) mod complex_error;
pub(super) mod timer_cycle;
#[path = "bpmn_legacy_variables.rs"]
mod variables;
pub(super) use variables::accepts_event_payload;
pub(super) mod validation;
pub(super) mod call_profile;

use calls::CalledElement;
use collections::{Binding, Scopes};
use variables::{Registry, Variable};

const BPMN: &str = "http://www.omg.org/spec/BPMN/20100524/MODEL";
const GALARIS: &str = "https://galaris.ai/bpmn/v1";
const DIAGRAM: &str = "http://www.omg.org/spec/BPMN/20100524/DI";
const COORDINATES: &str = "http://www.omg.org/spec/DD/20100524/DC";
const WAYPOINT: &str = "http://www.omg.org/spec/DD/20100524/DI";
const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";
const XPATH: &str = "http://www.w3.org/1999/XPath";

#[derive(Serialize)]
pub(super) struct Workflow {
    schema_version: String,
    token_semantics: String,
    execution_agent_id: Option<i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    actors: Vec<actors::Actor>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    variables: Vec<Variable>,
    nodes: Vec<Node>,
    flows: Vec<Flow>,
}

#[derive(Serialize)]
struct Node {
    id: String,
    kind: &'static str,
    title: String,
    config: BTreeMap<String, Value>,
    x: f64,
    y: f64,
    #[serde(skip)]
    diagram_width: Option<f64>,
    #[serde(flatten)]
    selections: Selections,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<Workflow>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    repetition: Option<Repetition>,
    #[serde(skip_serializing_if = "Option::is_none")]
    called_element: Option<CalledElement>,
    #[serde(skip_serializing_if = "Option::is_none")]
    global_task: Option<calls::GlobalTask>,
    #[serde(skip_serializing_if = "Option::is_none")]
    human_performer: Option<human::HumanPerformer>,
    #[serde(skip)]
    direction: Option<GatewayDirection>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Repetition {
    StandardLoop {
        condition: String,
        #[serde(skip_serializing_if = "is_false")]
        test_before: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        maximum: Option<u64>,
    },
    MultiInstance {
        #[serde(flatten)]
        count: Cardinality,
        #[serde(skip_serializing_if = "is_true")]
        is_sequential: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        completion_after: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        output: Option<Binding>,
    },
}

#[derive(Serialize)]
#[serde(untagged)]
enum Cardinality {
    Literal { cardinality: u64 },
    Declared { count_variable: String },
    Collection(Binding),
}

fn is_true(value: &bool) -> bool {
    *value
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Serialize)]
struct Flow {
    #[serde(skip)]
    waypoints: Vec<Waypoint>,
    id: String,
    source: String,
    target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    condition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    called_start_event_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    foreach_branch: Option<String>,
    loop_return: LoopEdge,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
pub(super) enum LoopEdge {
    Plain(bool),
    Return(LoopPause),
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LoopPause {
    amount: u32,
    unit: PauseUnit,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum PauseUnit { Seconds, Minutes, Hours, Days, Weeks, Months }

impl LoopPause {
    pub(super) fn deadline(&self, now: chrono::DateTime<chrono::Utc>) -> Option<chrono::DateTime<chrono::Utc>> {
        use chrono::{Datelike, Months, TimeDelta};
        let n = i64::from(self.amount);
        let date = match self.unit {
            PauseUnit::Months => now.checked_add_months(Months::new(self.amount))?,
            PauseUnit::Seconds => now.checked_add_signed(TimeDelta::try_seconds(n)?)?,
            PauseUnit::Minutes => now.checked_add_signed(TimeDelta::try_minutes(n)?)?,
            PauseUnit::Hours => now.checked_add_signed(TimeDelta::try_hours(n)?)?,
            PauseUnit::Days => now.checked_add_signed(TimeDelta::try_days(n)?)?,
            PauseUnit::Weeks => now.checked_add_signed(TimeDelta::try_weeks(n)?)?,
        };
        (date.year() <= 9999).then_some(date)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Waypoint {
    x: f64,
    y: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GatewayDirection {
    Diverging,
    Converging,
    Mixed,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    schema_version: String,
    token_semantics: String,
    execution_agent_id: Option<i64>,
    actors: Vec<actors::Actor>,
    variables: Vec<Variable>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema_version: "galaris.bpmn/v1".into(),
            token_semantics: "galaris".into(),
            execution_agent_id: None,
            actors: vec![],
            variables: vec![],
        }
    }
}

impl Settings {
    fn typed(&self) -> bool {
        self.schema_version == "galaris.bpmn/v2"
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Selections {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    inputs: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    outputs: Vec<String>,
}

impl Selections {
    fn admits(&self, registry: &Registry, kind: &str, typed: bool, repeated: bool) -> bool {
        if self.inputs.is_empty() && self.outputs.is_empty() {
            return true;
        }
        let valid_ports = match kind {
            "start" | "timer" | "event_wait" => self.outputs.is_empty(),
            "if" => self.outputs.is_empty(),
            "end" => self.inputs.is_empty(),
            "task" | "human_task" | "call" | "tool_call" | "rest" | "program" | "code"
            | "python" => true,
            // Embedded standard/MI and plain subprocess data ports are
            // declared inside their bodies, unlike historical FOR/WHILE.
            "for" | "while" => !repeated,
            _ => false,
        };
        typed && valid_ports && registry.selects(&self.inputs) && registry.selects(&self.outputs)
    }
}

struct Element {
    ns: String,
    name: String,
    attrs: BTreeMap<String, String>,
    called_namespace: Option<String>,
    text: String,
    items: Vec<Self>,
}

// XML can contain deeply nested documentation and extension trees. Drop
// them iteratively, including on early return from an unsuccessful parse.
impl Drop for Element {
    fn drop(&mut self) {
        let mut pending = std::mem::take(&mut self.items);
        while let Some(mut item) = pending.pop() {
            pending.append(&mut item.items);
        }
    }
}

impl Element {
    fn is(&self, ns: &str, name: &str) -> bool {
        self.ns == ns && self.name == name
    }
    fn only(&self, attrs: &[&str]) -> bool {
        self.attrs.keys().all(|key| attrs.contains(&key.as_str()))
    }
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.get(name).map(String::as_str)
    }
    fn quiet(&self) -> bool {
        self.text.trim().is_empty()
    }
    fn leaf(&self) -> bool {
        self.items.is_empty()
    }
    fn id(&self) -> Option<&str> {
        self.attr("id").filter(|id| valid_id(id))
    }
}

fn documentation(element: &Element) -> bool {
    element.is(BPMN, "documentation") && element.only(&["id", "textFormat"]) && element.leaf()
}

fn flow_index(element: &Element) -> bool {
    (element.is(BPMN, "incoming") || element.is(BPMN, "outgoing"))
        && element.only(&[])
        && element.leaf()
        && valid_id(trim_legacy(&element.text))
}

fn skip_prefix(mut elements: &[Element], predicate: impl Fn(&Element) -> bool) -> &[Element] {
    while let [first, rest @ ..] = elements
        && predicate(first)
    {
        elements = rest;
    }
    elements
}

fn valid_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    id.len() <= 255
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn tree(xml: &str) -> Option<Element> {
    // The existing executable parser rejects declarations even when hidden
    // in otherwise ignored XML. Preserve that bound for this admitted subset.
    if xml.as_bytes().windows(2).enumerate().any(|(i, part)| {
        part == b"<!" && {
            let declaration = xml[i + 2..].trim_start();
            declaration
                .get(..7)
                .is_some_and(|tag| tag.eq_ignore_ascii_case("doctype"))
                || declaration
                    .get(..6)
                    .is_some_and(|tag| tag.eq_ignore_ascii_case("entity"))
        }
    }) {
        return None;
    }
    let reader = ParserConfig::new()
        .override_encoding(Some(xml::Encoding::Utf8))
        .allow_multiple_root_elements(false);
    let mut stack: Vec<Element> = vec![];
    let mut ids = HashSet::new();
    let mut root = None;
    for event in reader.create_reader(xml.as_bytes()) {
        match event.ok()? {
            XmlEvent::StartElement {
                name,
                attributes,
                namespace,
            } => {
                let mut attrs = BTreeMap::new();
                let mut called_namespace = None;
                for attr in attributes {
                    match attr.name.namespace.as_deref() {
                        None => {
                            if attr.name.local_name == "calledElement"
                                && name.local_name == "callActivity"
                                && name.namespace.as_deref() == Some(BPMN)
                                && let Some((prefix, _)) = trim_legacy(&attr.value).split_once(':')
                            {
                                if prefix.is_empty() {
                                    return None;
                                }
                                called_namespace = Some(namespace.get(prefix)?.into());
                            }
                            attrs.insert(attr.name.local_name, attr.value);
                        }
                        Some(GALARIS)
                            if attr.name.local_name == "processRef"
                                && name.local_name == "definitions"
                                && name.namespace.as_deref() == Some(BPMN) =>
                        {
                            attrs.insert("galaris:processRef".into(), attr.value);
                        }
                        Some(XSI)
                            if attr.name.local_name == "type"
                                && name.namespace.as_deref() == Some(BPMN)
                                && name.local_name == "expression"
                                && stack.last().is_some_and(|parent| {
                                    parent.is(BPMN, "resourceAssignmentExpression")
                                }) =>
                        {
                            let qualified = attr.value.trim();
                            let (prefix, local) = match qualified.split_once(':') {
                                Some((prefix, local)) if !prefix.is_empty() => (prefix, local),
                                Some(_) => return None,
                                None => ("", qualified),
                            };
                            if local != "tFormalExpression" || namespace.get(prefix) != Some(BPMN) {
                                return None;
                            }
                            attrs.insert("xsi:type".into(), local.into());
                        }
                        Some(XSI)
                            if attr.name.local_name == "type"
                                && name.namespace.as_deref() == Some(BPMN)
                                && matches!(
                                    name.local_name.as_str(),
                                    "timeDate" | "timeDuration" | "timeCycle"
                                ) =>
                        {
                            let qualified = attr.value.as_str();
                            let local = if let Some((prefix, local)) = qualified.split_once(':') {
                                if prefix.is_empty() || namespace.get(prefix) != Some(BPMN) {
                                    return None;
                                }
                                local
                            } else {
                                qualified
                            };
                            if !matches!(local, "tExpression" | "tFormalExpression") {
                                return None;
                            }
                            attrs.insert("xsi:type".into(), local.into());
                        }
                        Some(XSI)
                            if attr.name.local_name == "type"
                                && name.namespace.as_deref() == Some(BPMN)
                                && matches!(
                                    name.local_name.as_str(),
                                    "loopCondition" | "loopCardinality" | "completionCondition"
                                ) =>
                        {
                            // A textual QName is relative to this XML node,
                            // not to the serialization prefix or to the root.
                            let (prefix, local) = trim_legacy(&attr.value).split_once(':')?;
                            if prefix.is_empty()
                                || local != "tFormalExpression"
                                || namespace.get(prefix) != Some(BPMN)
                            {
                                return None;
                            }
                        }
                        _ => return None,
                    }
                }
                if attrs.get("id").is_some_and(|id| !ids.insert(id.clone())) {
                    return None;
                }
                stack.push(Element {
                    ns: name.namespace.unwrap_or_default(),
                    name: name.local_name,
                    attrs,
                    called_namespace,
                    text: String::new(),
                    items: vec![],
                });
            }
            XmlEvent::EndElement { .. } => {
                let element = stack.pop()?;
                if let Some(parent) = stack.last_mut() {
                    parent.items.push(element);
                } else if root.replace(element).is_some() {
                    return None;
                }
            }
            XmlEvent::Characters(text) | XmlEvent::Whitespace(text) | XmlEvent::CData(text) => {
                if let Some(nearest) = stack.last_mut() {
                    nearest.text.push_str(&text);
                }
            }
            XmlEvent::Doctype { .. } => return None,
            _ => {}
        }
    }
    root.filter(|_| stack.is_empty())
}

fn trim_legacy(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}'))
}

fn trim_xpath(text: &str) -> &str {
    text.trim_matches([' ', '\n', '\r', '\t'])
}

fn bool_attribute(text: &str) -> Option<bool> {
    match trim_legacy(text) {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

fn exact_integer(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let digits = text.trim_start_matches('0');
    if digits.is_empty() {
        return Some(0);
    }
    digits.parse().ok()
}

fn standard_maximum(text: &str) -> Option<u64> {
    let text = trim_legacy(text);
    match text.strip_prefix('-') {
        Some(negative) => exact_integer(negative).filter(|value| *value == 0),
        None => exact_integer(text.strip_prefix('+').unwrap_or(text)),
    }
}

fn boolean_function(text: &str, name: &str) -> bool {
    text.strip_prefix(name)
        .and_then(|tail| trim_xpath(tail).strip_prefix('('))
        .and_then(|tail| trim_xpath(tail).strip_suffix(')'))
        .is_some_and(|tail| trim_xpath(tail).is_empty())
}

pub(super) fn xpath_boolean(text: &str) -> Option<bool> {
    let text = trim_xpath(text);
    [true, false].into_iter().find(|value| boolean_function(text, if *value { "true" } else { "false" }))
}

pub(super) fn xpath_cases(config: &BTreeMap<String, Value>) -> bool {
    config.contains_key("case_when")
        && config.keys().all(|key| matches!(key.as_str(), "case_when" | "actor"))
        && config.get("actor").is_none_or(|actor| actor == "_launching_agent")
}

fn counter_condition(text: &str) -> bool {
    // Validate a closed XPath subset, without evaluating it or rewriting
    // the source. Comparisons of the counter and literal arithmetic return
    // a Boolean; arbitrary variables, functions and paths stay with the owner.
    if boolean_function(text, "true") || boolean_function(text, "false") {
        return true;
    }
    let mut expression = CounterArithmetic(text);
    if expression.arithmetic().is_none() {
        return false;
    }
    ["<=", ">=", "!=", "=", "<", ">"]
        .iter()
        .any(|op| expression.take(op))
        && expression.arithmetic().is_some()
        && trim_xpath(expression.0).is_empty()
}

#[test]
fn counter_operands_do_not_depend_on_rust_call_depth() {
    let source = format!(
        "{}$loopCounter + 2{} > 1",
        "(".repeat(20000),
        ")".repeat(20000)
    );
    assert!(counter_condition(&source));
    assert!(!counter_condition(&source[1..]));
    assert!(!counter_condition("($loopCounter + ) > 1"));
}

struct CounterArithmetic<'a>(&'a str);

impl CounterArithmetic<'_> {
    fn take(&mut self, token: &str) -> bool {
        let Some(tail) = trim_xpath(self.0).strip_prefix(token) else {
            return false;
        };
        self.0 = tail;
        true
    }

    fn arithmetic(&mut self) -> Option<()> {
        // Count open groups without recursive calls. Precedence belongs
        // to the original XPath evaluator.
        let mut depth = 0usize;
        loop {
            while self.take("(") {
                depth += 1
            }
            self.operand()?;
            while depth != 0 && self.take(")") {
                depth -= 1
            }
            if !(self.take("+") || self.take("-") || self.take("*")) {
                return (depth == 0).then_some(());
            }
        }
    }

    fn operand(&mut self) -> Option<()> {
        if self.take("$loopCounter") {
            // A hyphen without whitespace here is part of the variable QName,
            // not a subtraction operator (in contrast to a numeric literal).
            return (!self.0.starts_with('-')).then_some(());
        }
        let tail = trim_xpath(self.0);
        let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        self.0 = &tail[digits..];
        Some(())
    }
}

fn formal_xpath<'a>(element: &'a Element, tag: &str) -> Option<&'a str> {
    // A reference ID can alter which multi-instance expression variant the
    // owner compiles. Leave reference-bearing cases to that compiler.
    if !element.is(BPMN, tag)
        || !element.only(&["language"])
        || !element.leaf()
        || element
            .attr("language")
            .is_some_and(|language| language != XPATH)
    {
        return None;
    }
    let text = trim_legacy(&element.text);
    (!text.is_empty()).then_some(text)
}

fn is_repetition(marker: &Element) -> bool {
    marker.is(BPMN, "standardLoopCharacteristics")
        || marker.is(BPMN, "multiInstanceLoopCharacteristics")
}

fn repetition(
    marker: &Element,
    ports: &[Element],
    embedded: bool,
    registry: &Registry,
    scopes: &mut Scopes<'_>,
) -> Option<Repetition> {
    if !marker.quiet() || marker.attr("id").is_some_and(|id| !valid_id(id)) {
        return None;
    }
    if marker.is(BPMN, "standardLoopCharacteristics") {
        if !ports.is_empty() || !marker.only(&["id", "testBefore", "loopMaximum"]) {
            return None;
        }
        let [condition] = marker.items.as_slice() else {
            return None;
        };
        let condition = formal_xpath(condition, "loopCondition")?;
        if !counter_condition(condition) {
            return None;
        }
        return Some(Repetition::StandardLoop {
            condition: condition.into(),
            test_before: bool_attribute(marker.attr("testBefore").unwrap_or("false"))?,
            maximum: match marker.attr("loopMaximum") {
                Some(limit) => Some(standard_maximum(limit)?),
                None => None,
            },
        });
    }
    collections::multi_instance(marker, ports, embedded, registry, scopes)
}

fn node<'xml>(
    node: &'xml Element,
    settings: &Settings,
    registry: &Registry,
    actors: &actors::Roles,
    scopes: &mut Scopes<'xml>,
    messages: &BTreeMap<&str, &str>,
) -> Option<Node> {
    let mut kind = match (node.ns.as_str(), node.name.as_str()) {
        (BPMN, "startEvent") => "start",
        (BPMN, "task") => "task",
        (BPMN, "userTask") => "human_task",
        (BPMN, "serviceTask") => "tool_call",
        (BPMN, "scriptTask") => "program",
        (BPMN, "callActivity") => "call",
        (BPMN, "parallelGateway") => "parallel",
        (BPMN, "exclusiveGateway") => "if",
        (BPMN, "subProcess") => "subprocess",
        (BPMN, "intermediateCatchEvent") => "timer",
        (BPMN, "intermediateThrowEvent") => "event_none",
        (BPMN, "endEvent") => "end",
        _ => return None,
    };
    let attributes: &[&str] = match kind {
        "parallel" => &["id", "name", "gatewayDirection"],
        "call" => &["id", "name", "calledElement"],
        _ => &["id", "name"],
    };
    if !node.only(attributes) || !node.quiet() {
        return None;
    }
    let direction = match node.attr("gatewayDirection") {
        None | Some("Unspecified") => None,
        Some("Diverging") => Some(GatewayDirection::Diverging),
        Some("Converging") => Some(GatewayDirection::Converging),
        Some("Mixed") => Some(GatewayDirection::Mixed),
        _ => return None,
    };
    let mut config = BTreeMap::<String, Value>::new();
    let mut selections = Selections::default();
    let mut body = None;
    let mut repeated = None;
    let (extension, children) = match skip_prefix(&node.items, documentation) {
        [extension, children @ ..] if extension.is(BPMN, "extensionElements") => {
            (Some(extension), children)
        }
        children => (None, children),
    };
    // Imported diagrams commonly list their incident connections on each
    // node. The executable graph is still owned by the sequenceFlow entries.
    let children = skip_prefix(children, flow_index);
    let (human_performer, children) = match children {
        [rest @ .., role] if kind == "call" && role.is(BPMN, "humanPerformer") => {
            (Some(human::performer(role)?), rest)
        }
        _ => (None, children),
    };
    let (definition, children) = if kind == "timer" {
        let [definition] = children else { return None };
        (Some(definition), &children[..0])
    } else {
        (None, children)
    };
    if let Some(extension) = extension {
        if !extension.only(&[]) || !extension.quiet() {
            return None;
        }
        let (ports, children) = collections::take_activity_ports(children);
        let children = if let [marker, children @ ..] = children
            && is_repetition(marker)
        {
            if !matches!(kind, "task" | "subprocess" | "tool_call")
                && !(kind == "call"
                    && ports.is_empty()
                    && marker.is(BPMN, "multiInstanceLoopCharacteristics"))
            {
                return None;
            }
            repeated = Some(repetition(
                marker,
                ports,
                kind == "subprocess",
                registry,
                scopes,
            )?);
            children
        } else {
            if !ports.is_empty() {
                return None;
            }
            children
        };
        // Document-backed definitions were originally serialized with
        // g:config alone. g:variables was added after the storage cutover.
        let extensions = match extension.items.as_slice() {
            [variables, extensions @ ..] if variables.is(GALARIS, "variables") => {
                if !variables.only(&[]) || !variables.leaf() {
                    return None;
                }
                selections = serde_json::from_str(&variables.text).ok()?;
                extensions
            }
            extensions => extensions,
        };
        let (configuration, embedded) = match extensions {
            [configuration, workflow] if kind == "subprocess" => (configuration, Some(workflow)),
            [configuration] if kind != "subprocess" && children.is_empty() => (configuration, None),
            _ => return None,
        };
        if !configuration.is(GALARIS, "config") || !configuration.only(&[]) || !configuration.leaf()
        {
            return None;
        }
        config = serde_json::from_str(&configuration.text).ok()?;
        if let Some(embedded) = embedded {
            if let Some(marker) = config.remove("loop_kind") {
                if repeated.is_some() || !settings.typed() {
                    return None;
                }
                kind = match marker.as_str()? {
                    "for" => "for",
                    "while" => "while",
                    _ => return None,
                };
                if !super::execution_plan::iteration::valid_config(
                    kind,
                    &config,
                    &selections.inputs,
                ) {
                    return None;
                }
            } else if !config.is_empty() {
                return None;
            } else if repeated.is_some() {
                // The owner imports repeated embedded activities as FOR.
                kind = "for";
            }
            let body_settings = workflow_settings(embedded)?;
            if body_settings.schema_version != settings.schema_version {
                return None;
            }
            body = Some(scope(
                children,
                body_settings,
                Some(registry),
                Some(actors),
                scopes,
                messages,
            )?);
        }
    } else if !children.is_empty() || matches!(kind, "if" | "subprocess") {
        // An exclusive gateway without the historical config element uses
        // formal BPMN routing and is outside this cohort.
        return None;
    }
    // The historical author stored both variants under the standard BPMN
    // activity tags. Only the extension distinguishes their contracts.
    if kind == "if" && config.get("activity_kind").is_some_and(|v| v == "foreach") {
        config.remove("activity_kind");
        kind = "foreach";
        let array = config.get("array_variable")?.as_str()?;
        let item = config.get("item_variable")?.as_str()?;
        if !settings.typed()
            || config.len() != 2
            || array == item
            || !registry.is_array(array)?
            || registry.is_array(item).is_none()
        {
            return None;
        }
    } else if kind == "program"
        && config.get("activity_kind").and_then(Value::as_str) == Some("python")
    {
        config.remove("activity_kind");
        kind = "python";
    } else if matches!(kind, "tool_call" | "program") {
        kind = activities::activity_kind(kind, &mut config)?;
    }
    let called_element = if kind == "call" {
        calls::reference(node, &config, settings.typed())?
    } else {
        None
    };
    // The editor used to keep the inactive mode's settings. Never use
    // an actor as authority for a calculation, or run code on a human gate.
    if kind == "if"
        && config.get("mode").is_some_and(|mode| mode == "human")
        && config.get("code").is_some_and(Value::is_string)
    {
        config.remove("code");
    }
    if kind == "if"
        && config.get("mode").is_some_and(|mode| mode == "code")
        && let Some(actor) = config.remove("actor").filter(|v| !v.is_null())
    {
        actors.get(actor.as_str()?)?;
    }
    let model = matches!(kind, "if" | "task")
        && super::execution_plan::model_condition(&config, kind == "task");
    let cases = kind == "if" && xpath_cases(&config);
    if kind == "if"
        && settings.token_semantics == "bpmn"
        && !model
        && !cases
        && !matches!(
            config.get("mode").and_then(Value::as_str),
            Some("code" | "human")
        )
    {
        return None;
    }
    if model || cases {
        if let Some(role) = config.get("actor") {
            actors.get(role.as_str()?)?;
        }
        if !settings.typed() || repeated.is_some() || kind == "if" && !selections.outputs.is_empty()
        {
            return None;
        }
    } else if matches!(kind, "task" | "human_task") {
        let prompt = config.get("prompt")?.as_str()?;
        if trim_legacy(prompt).is_empty()
            || config.keys().any(|key| {
                !matches!(key.as_str(), "prompt" | "actor")
                    && !(key == "prompt_media_type" && config[key] == "text/html")
            })
        {
            return None;
        }
        let wanted = if kind == "task" {
            actors::Kind::Agent
        } else {
            actors::Kind::Human
        };
        match config.get("actor") {
            None if kind == "task" => (),
            Some(actor) if actors.get(actor.as_str()?) == Some(&wanted) => (),
            _ => return None,
        }
    } else if kind == "python" {
        if !settings.typed()
            || repeated.is_some()
            || !direct_python_config(config.keys().map(String::as_str), |key| config.get(key))
        {
            return None;
        }
    } else if matches!(kind, "tool_call" | "program" | "rest" | "code") {
        if kind == "tool_call" && repeated.is_some() {
            return None;
        }
        activities::read(kind, &mut config, settings.typed(), actors)?;
        if kind == "code" {
            config.remove("actor");
        }
    } else if kind == "if" && config.get("mode").and_then(Value::as_str) == Some("human") {
        human::binary_config(&config, &selections.inputs)?;
        if !settings.typed()
            || actors.get(config.get("actor")?.as_str()?) != Some(&actors::Kind::Human)
            || config
                .get("human_prompt_variable")
                .and_then(Value::as_str)
                .is_some_and(|name| !registry.is_string(name))
        {
            return None;
        }
    } else if kind == "if" && config.get("mode").and_then(Value::as_str) == Some("code") {
        if !settings.typed() || !selections.outputs.is_empty() || !calculation_config(&config, true) {
            return None;
        }
    } else if kind == "if" && !selections.inputs.is_empty() {
        return None;
    } else if kind == "parallel" {
        if !config.is_empty()
            && (config.len() != 1 || config.get("join_mode").and_then(Value::as_str) != Some("all"))
        {
            return None;
        }
        // The canonical compatibility compiler supplies this setting for an
        // explicit converging or mixed gateway only with historical tokens.
        if settings.token_semantics == "galaris"
            && matches!(
                direction,
                Some(GatewayDirection::Converging | GatewayDirection::Mixed)
            )
        {
            config.insert("join_mode".into(), Value::String("all".into()));
        }
    } else if let Some(definition) = definition.filter(|d| d.is(BPMN, "messageEventDefinition")) {
        // The editor serializes named signals as local message declarations.
        // A message without event_name uses qualified BPMN addressing instead.
        if !definition.only(&["messageRef", "id"])
            || !definition.leaf()
            || !definition.quiet()
            || !config.contains_key("event_name")
        {
            return None;
        }
        kind = "event_wait";
        let name = *messages.get(definition.attr("messageRef")?)?;
        config.insert("event_name".into(), Value::String(name.into()));
        let (_, variable) = named_wait(&config, &selections.inputs)?;
        if !registry.is_string(variable) {
            return None;
        }
    } else if let Some(definition) = definition {
        timers::read(definition, &mut config)?;
        if let Some(variable) = config.get("date_variable") {
            let variable = variable.as_str()?;
            if !registry.is_datetime(variable)
                || !selections.inputs.iter().any(|name| name == variable)
            {
                return None;
            }
        }
    } else if matches!(kind, "start" | "end")
        && config.len() == 1
        && config.get("actor").and_then(Value::as_str) == Some("_launching_agent")
    {
        // The editor emits this implicit actor for an empty native workflow.
    } else if kind == "end" && !config.is_empty() {
        // The owner ignores this retired payload, even though its exact XML
        // remains in the current definition and in its historical revisions.
        if settings.schema_version != "galaris.bpmn/v1"
            || config.len() != 1
            || config.remove("output").is_none()
        {
            return None;
        }
    } else if !matches!(kind, "call" | "for" | "while" | "foreach") && !config.is_empty() {
        return None;
    }
    if !selections.admits(registry, kind, settings.typed(), repeated.is_some()) {
        return None;
    }
    let node = Node {
        id: node.id()?.into(),
        kind,
        title: node.attr("name").unwrap_or("").into(),
        config,
        x: 0.0,
        y: 0.0,
        diagram_width: None,
        selections,
        body,
        repetition: repeated,
        called_element,
        global_task: None,
        human_performer,
        direction,
    };
    collections::validates(&node, registry, settings.typed()).then_some(node)
}

fn flow(element: &Element) -> Option<Flow> {
    if !element.is(BPMN, "sequenceFlow")
        || !element.only(&["id", "sourceRef", "targetRef"])
        || !element.quiet()
    {
        return None;
    }
    let mut loop_return = LoopEdge::Plain(false);
    let mut foreach_branch = None;
    let (condition, called_start_event_id) = match element.items.as_slice() {
        [] => (None, None),
        [condition]
            if condition.is(BPMN, "conditionExpression")
                && condition.only(&[])
                && condition.leaf() =>
        {
            (Some(condition.text.clone()), None)
        }
        [extension] if extension.is(BPMN, "extensionElements") && extension.only(&[])
            && extension.quiet() && matches!(extension.items.as_slice(), [item]
                if item.is(GALARIS, "loopReturn") && item.only(&[]) && item.leaf()) =>
        {
            loop_return = LoopEdge::Return(serde_json::from_str(&extension.items[0].text).ok()?);
            (None, None)
        }
        [extension]
            if extension.is(BPMN, "extensionElements")
                && extension.only(&[])
                && extension.quiet()
                && matches!(extension.items.as_slice(), [item]
                if item.is(GALARIS, "foreachBranch") && item.only(&[]) && item.leaf()
                    && matches!(item.text.as_str(), "each" | "done")) =>
        {
            foreach_branch = Some(extension.items[0].text.clone());
            (None, None)
        }
        [extension] => (None, Some(calls::named_entry(extension)?)),
        _ => return None,
    };
    Some(Flow {
        waypoints: Vec::new(),
        id: element.id()?.into(),
        source: element.attr("sourceRef")?.into(),
        target: element.attr("targetRef")?.into(),
        condition,
        called_start_event_id,
        foreach_branch,
        loop_return,
    })
}

fn foreach_bodies(
    nodes: &[Node],
    flows: &[Flow],
    ids: &BTreeMap<&str, usize>,
    outgoing: &[Vec<usize>],
) -> Option<HashSet<usize>> {
    let mut bodies = HashSet::new();
    for node in nodes.iter().filter(|n| n.kind == "foreach") {
        let branch = |label| {
            flows
                .iter()
                .find(|f| f.source == node.id && f.foreach_branch.as_deref() == Some(label))
        };
        let each = branch("each")?;
        let done = branch("done")?;
        let item = node.config.get("item_variable")?.as_str()?;
        let mut pending = vec![*ids.get(each.target.as_str())?];
        let mut body = HashSet::new();
        while let Some(index) = pending.pop() {
            if body.insert(index) {
                if nodes[index].id == done.target
                    || nodes[index].selections.outputs.iter().any(|k| k == item)
                {
                    return None;
                }
                pending.extend(&outgoing[index]);
            }
        }
        for flow in flows {
            if flow.id != each.id
                && body.contains(ids.get(flow.target.as_str())?)
                    != body.contains(ids.get(flow.source.as_str())?)
            {
                return None;
            }
        }
        bodies.extend(body);
    }
    Some(bodies)
}

fn topology(nodes: &[Node], flows: &[Flow], token_semantics: &str) -> Option<()> {
    let ids: BTreeMap<_, _> = nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id.as_str(), index))
        .collect();
    let mut outgoing = vec![vec![]; nodes.len()];
    let mut incoming = vec![0; nodes.len()];
    let mut conditional = vec![0; nodes.len()];
    let mut pairs = HashSet::new();
    for flow in flows {
        let (&source, &target) = (
            ids.get(flow.source.as_str())?,
            ids.get(flow.target.as_str())?,
        );
        if source == target || !pairs.insert((source, target)) && nodes[source].kind != "if" {
            return None;
        }
        if (nodes[source].kind == "foreach") != flow.foreach_branch.is_some() {
            return None;
        }
        if flow.called_start_event_id.is_some()
            && (token_semantics != "bpmn"
                || nodes[target].kind != "call"
                || nodes[target].config.get("direct_call") == Some(&Value::Bool(true)))
        {
            return None;
        }
        if flow.condition.is_some() {
            if nodes[source].kind != "if" {
                return None;
            }
            if !nodes[source].config.contains_key("case_when")
                && (!admits_condition(flow.condition.as_deref()?)
                    || matches!(nodes[source].config.get("mode").and_then(Value::as_str), Some("human"|"ai"|"code"))
                        && flow.condition.as_deref() != Some("decision"))
            {
                return None;
            }
            conditional[source] += 1;
        }
        if matches!(flow.loop_return, LoopEdge::Return(_)) {
            // Only a single deterministic calculation may close the true arm.
            // Ignore its back edge when proving the forward graph acyclic.
            if nodes[source].kind != "code" || nodes[target].kind != "if"
                || nodes[target].config.get("mode")?.as_str()? != "code"
                || flows.iter().filter(|edge| edge.source == flow.source).count() != 1
                || flows.iter().filter(|edge| edge.target == flow.source).count() != 1
                || !flows.iter().any(|edge| edge.source == flow.target && edge.target == flow.source
                    && edge.condition.as_deref() == Some("decision"))
            {
                return None;
            }
        } else {
            outgoing[source].push(target);
            incoming[target] += 1;
        }
    }
    let mut start = None;
    let mut ends = 0;
    let bodies = foreach_bodies(nodes, flows, &ids, &outgoing)?;
    for (index, node) in nodes.iter().enumerate() {
        if let Some(ports) = node.config.get("case_when")
            && (node.kind != "if"
                || !(super::execution_plan::model_condition(&node.config, false)
                    || xpath_cases(&node.config)
                        && flows
                            .iter()
                            .filter(|f| f.source == node.id)
                            .filter_map(|f| f.condition.as_deref())
                            .all(|text| {
                                super::execution_plan::condition::valid_case(
                                    text,
                                    &node.selections.inputs,
                                )
                            }))
                || !super::execution_plan::valid_cases(
                    ports,
                    flows
                        .iter()
                        .filter(|f| f.source == node.id)
                        .map(|f| (f.id.as_str(), f.condition.as_deref())),
                ))
        {
            return None;
        }
        match (node.kind, incoming[index], outgoing[index].len()) {
            ("start", 0, 1..) if start.is_none() => start = Some(index),
            ("end", 1.., 0) if bodies.contains(&index) && node.selections.outputs.is_empty() => (),
            ("end", 1.., 0) if !bodies.contains(&index) => ends += 1,
            ("foreach", 1.., 2) => (),
            ("task" | "human_task" | "code" | "python" | "rest", 1.., 0)
                if bodies.contains(&index) =>
            {
                ()
            }
            ("code", 1, 0)
                if flows.iter().any(|edge| {
                    edge.source == node.id && matches!(edge.loop_return, LoopEdge::Return(_))
                }) =>
            {
                ()
            }
            (
                "task" | "human_task" | "call" | "tool_call" | "rest" | "program" | "code"
                | "python" | "subprocess" | "for" | "while" | "timer" | "event_none" | "event_wait",
                1,
                1,
            ) => (),
            // Older models may branch directly from an activity or merge
            // at one without an explicit gateway. Edges reaching this point
            // are unconditional, and the same closed DAG checks still apply.
            (
                "task" | "human_task" | "call" | "tool_call" | "rest" | "program" | "code"
                | "python",
                1..,
                1..,
            ) if node.repetition.is_none() => (),
            ("if", 1.., count)
                if count >= 2
                    && conditional[index] == count - 1
                    && (count == 2
                        || node.config.get("mode").and_then(Value::as_str) != Some("human")) =>
            {
                ()
            }
            ("parallel", in_count, out_count) if in_count > 0 && out_count > 0 => {
                let expected = match (in_count > 1, out_count > 1) {
                    (true, true)
                        if token_semantics == "bpmn"
                            || node.config.get("join_mode").and_then(Value::as_str)
                                == Some("all") =>
                    {
                        GatewayDirection::Mixed
                    }
                    (true, false) => GatewayDirection::Converging,
                    (false, true) => GatewayDirection::Diverging,
                    // This cohort has no no-op gateways.
                    _ => return None,
                };
                if node
                    .direction
                    .is_some_and(|direction| direction != expected)
                {
                    return None;
                }
            }
            _ => return None,
        }
    }
    if ends == 0 {
        return None;
    }
    // Every non-start has an incoming sequence flow. Decrementing every
    // incoming count from the only start therefore proves reachability and
    // excludes both reachable and disconnected cycles in one bounded scan.
    let mut ready = vec![start?];
    let mut visited = 0;
    while let Some(node) = ready.pop() {
        visited += 1;
        for &target in &outgoing[node] {
            incoming[target] -= 1;
            if incoming[target] == 0 {
                ready.push(target);
            }
        }
    }
    (visited == nodes.len()).then_some(())
}

/// Share the closed canonical ScriptTask shape with the frozen runtime
/// projection, without preparing or evaluating its program.
pub(super) fn direct_python_config<'a>(
    mut keys: impl Iterator<Item = &'a str>,
    field: impl Fn(&str) -> Option<&'a Value>,
) -> bool {
    keys.all(|key| {
        matches!(
            key,
            "code" | "dataset_code" | "capabilities" | "prompt" | "actor"
        )
    }) && field("actor").is_none_or(Value::is_string)
        && field("prompt").is_none_or(Value::is_string)
        && field("code")
            .and_then(Value::as_str)
            .is_some_and(|code| !trim_legacy(code).is_empty())
        && field("dataset_code").is_none_or(Value::is_boolean)
        && capabilities(field("capabilities")).is_some()
}

pub(super) fn calculation_config(config: &BTreeMap<String, Value>, decision: bool) -> bool {
    (!decision || config.get("mode").is_some_and(|v| v == "code"))
        && !config.contains_key("capabilities")
        && direct_python_config(
            config.keys().map(String::as_str).filter(|k| !decision || *k != "mode"),
            |key| config.get(key),
        )
}

/// Only the dedicated runner's envelope restricts the number of handles.
/// Parsing a definition neither selects an account nor authorizes a call.
pub(super) fn capabilities(value: Option<&Value>) -> Option<BTreeMap<&str, (&str, &str)>> {
    let Some(value) = value else {
        return Some(BTreeMap::new());
    };
    let entries = value.as_object()?;
    entries
        .iter()
        .map(|(alias, entry)| {
            let spec = entry.as_object()?;
            let kind = spec.get("kind")?.as_str()?;
            let operation = spec.get("operation")?.as_str()?;
            if !matches!(kind, "rest" | "mcp")
                || spec.len() != 2
                || alias.trim().is_empty()
                || alias.contains('\0')
                || operation.trim().is_empty()
                || operation.contains('\0')
            {
                return None;
            }
            Some((alias.as_str(), (kind, operation)))
        })
        .collect()
}

fn number(element: &Element, name: &str) -> Option<f64> {
    element
        .attr(name)?
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
}

fn find_node<'a>(workflow: &'a mut Workflow, target: &str) -> Option<&'a mut Node> {
    for node in &mut workflow.nodes {
        if node.id == target {
            return Some(node);
        }
        if let Some(found) = node.body.as_mut().and_then(|body| find_node(body, target)) {
            return Some(found);
        }
    }
    None
}

fn find_flow<'a>(workflow: &'a mut Workflow, target: &str) -> Option<&'a mut Flow> {
    workflow
        .flows
        .iter_mut()
        .find(|f| f.id == target)
        .or_else(|| {
            workflow
                .nodes
                .iter_mut()
                .find_map(|node| find_flow(node.body.as_mut()?, target))
        })
}

fn layout(diagram: &Element, process: &str, workflow: &mut Workflow) -> Option<()> {
    if !diagram.is(DIAGRAM, "BPMNDiagram") || !diagram.only(&["id"]) || !diagram.quiet() {
        return None;
    }
    diagram.id()?;
    let [plane] = diagram.items.as_slice() else {
        return None;
    };
    if !plane.is(DIAGRAM, "BPMNPlane")
        || !plane.only(&["id", "bpmnElement"])
        || !plane.quiet()
        || plane.attr("bpmnElement")? != process
    {
        return None;
    }
    plane.id()?;
    let mut drawn = HashSet::new();
    for item in &plane.items {
        if !item.quiet() {
            return None;
        }
        item.id()?;
        let target = item.attr("bpmnElement")?;
        if !drawn.insert(target) {
            return None;
        }
        if item.is(DIAGRAM, "BPMNShape") {
            let node = find_node(workflow, target)?;
            if !item.only(&["id", "bpmnElement", "isExpanded"])
                || item.attr("isExpanded").is_some_and(|value| {
                    value != "false"
                        || node.body.is_none()
                        || !matches!(node.kind, "subprocess" | "for" | "while")
                            && node.repetition.is_none()
                })
            {
                return None;
            }
            let [bounds] = item.items.as_slice() else {
                return None;
            };
            if !bounds.is(COORDINATES, "Bounds")
                || !bounds.only(&["x", "y", "width", "height"])
                || !bounds.quiet()
                || !bounds.leaf()
                || number(bounds, "width")? <= 0.0
                || number(bounds, "height")? <= 0.0
            {
                return None;
            }
            node.x = number(bounds, "x")?;
            node.y = number(bounds, "y")?;
            let width = number(bounds, "width")?;
            node.diagram_width = (width != 160.0).then_some(width);
        } else if item.is(DIAGRAM, "BPMNEdge") {
            if !item.only(&["id", "bpmnElement"]) || item.items.len() < 2 {
                return None;
            }
            let mut points = Vec::new();
            for point in &item.items {
                if !point.is(WAYPOINT, "waypoint")
                    || !point.only(&["x", "y"])
                    || !point.leaf()
                    || !point.quiet()
                {
                    return None;
                }
                points.push(Waypoint {
                    x: number(point, "x")?,
                    y: number(point, "y")?,
                });
            }
            find_flow(workflow, target)?.waypoints = points;
        } else {
            return None;
        }
    }
    Some(())
}

fn workflow_settings(element: &Element) -> Option<Settings> {
    if !element.is(GALARIS, "workflow") || !element.only(&[]) || !element.leaf() {
        return None;
    }
    let settings: Settings = serde_json::from_str(&element.text).ok()?;
    if !matches!(
        settings.schema_version.as_str(),
        "galaris.bpmn/v1" | "galaris.bpmn/v2"
    ) || !matches!(settings.token_semantics.as_str(), "galaris" | "bpmn")
        || settings.execution_agent_id.is_some_and(|id| id <= 0)
        || !settings.typed() && !settings.variables.is_empty()
    {
        return None;
    }
    Some(settings)
}

pub(super) fn named_wait<'a>(
    config: &'a BTreeMap<String, Value>,
    inputs: &[String],
) -> Option<(&'a str, &'a str)> {
    let name = config.get("event_name")?.as_str()?;
    let variable = config.get("correlation_variable")?.as_str()?;
    (config.len() == 2
        && name.as_bytes().first()?.is_ascii_alphabetic()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        && inputs.iter().any(|key| key == variable))
        .then_some((name, variable))
}

fn scope<'xml>(
    elements: &'xml [Element],
    settings: Settings,
    inherited: Option<&Registry>,
    inherited_actors: Option<&actors::Roles>,
    scopes: &mut Scopes<'xml>,
    messages: &BTreeMap<&str, &str>,
) -> Option<Workflow> {
    let root_registry;
    let registry = if let Some(inherited) = inherited {
        if !settings.variables.is_empty() {
            return None;
        }
        inherited
    } else {
        root_registry = Registry::validated(&settings.variables)?;
        &root_registry
    };
    let roles = actors::validated(&settings.actors, inherited_actors)?;
    scopes.enter(elements)?;
    let (mut nodes, mut flows) = (vec![], vec![]);
    for element in elements {
        if element.is(BPMN, "sequenceFlow") {
            flows.push(flow(element)?);
        } else if element.is(BPMN, "laneSet") {
            if !actors::is_editor_lane_set(element) {
                return None;
            }
        } else if !element.is(BPMN, "dataObject") && !documentation(element) {
            nodes.push(node(element, &settings, registry, &roles, scopes, messages)?);
        }
    }
    topology(&nodes, &flows, &settings.token_semantics)?;
    scopes.leave()?;
    Some(Workflow {
        schema_version: settings.schema_version,
        token_semantics: settings.token_semantics,
        execution_agent_id: settings.execution_agent_id,
        actors: settings.actors,
        variables: settings.variables,
        nodes,
        flows,
    })
}

fn compile_process<'a>(
    process: &'a Element,
    require_executable: bool,
    messages: &BTreeMap<&str, &str>,
) -> Option<(&'a str, Workflow)> {
    let declaration = process.attr("isExecutable").map(trim_legacy);
    if !process.is(BPMN, "process")
        || !process.only(&["id", "name", "isExecutable", "definitionalCollaborationRef"])
        || !process.quiet()
        || !matches!(declaration, None | Some("true" | "1" | "false" | "0"))
        || require_executable && !matches!(declaration, Some("true" | "1"))
    {
        return None;
    }
    let process_id = process.id()?;
    let (settings, elements, bare) = match skip_prefix(&process.items, documentation) {
        [extensions, elements @ ..] if extensions.is(BPMN, "extensionElements") => {
            if !extensions.only(&[]) || !extensions.quiet() {
                return None;
            }
            let [settings] = extensions.items.as_slice() else {
                return None;
            };
            (workflow_settings(settings)?, elements, false)
        }
        elements => (
            Settings {
                token_semantics: "bpmn".into(),
                ..Settings::default()
            },
            elements,
            true,
        ),
    };
    let mut workflow = scope(elements, settings, None, None, &mut Scopes::default(), messages)?;
    if bare {
        // The owner adds this execution flag to every standard parallel
        // gateway when the Galaris workflow declaration is absent.
        for node in workflow
            .nodes
            .iter_mut()
            .filter(|node| node.kind == "parallel")
        {
            node.config
                .insert("join_mode".into(), Value::String("all".into()));
        }
    }
    Some((process_id, workflow))
}

fn event_graph(xml: &str) -> Option<Value> {
    if !xml.contains("boundaryEvent") {
        return None;
    }
    timer_cycle::compile(xml).or_else(|| complex_error::compile(xml))
}

pub(super) fn compile_for_execution(xml: &str) -> Option<Value> {
    event_graph(xml)
        .or_else(|| super::signal_deliveries::profile::execution(xml))
        .or_else(|| serde_json::to_value(compile_with_admission(xml, true)?).ok())
}

fn admits_condition(expression: &str) -> bool {
    expression == "decision"
        || xpath_boolean(expression).is_some()
        || super::simulation::condition_valid(expression)
}

pub(super) fn compile_with_admission(xml: &str, require_executable: bool) -> Option<Workflow> {
    compile_root(prepared_root(xml)?, require_executable)
}

/// Resolve a single main process without depending on document order.
pub(super) fn selected_process<'a, 'd>(
    root: roxmltree::Node<'a, 'd>,
) -> Option<roxmltree::Node<'a, 'd>> {
    let processes = root
        .children()
        .filter(|n| n.has_tag_name((BPMN, "process")));
    if let Some(id) = root.attribute((GALARIS, "processRef")) {
        return processes
            .into_iter()
            .find(|p| p.attribute("id") == Some(id));
    }
    let mut candidates = processes.clone();
    let first = candidates.next()?;
    if candidates.next().is_none() {
        return Some(first);
    }
    let mut executable = processes.filter(|p| {
        matches!(
            p.attribute("isExecutable").map(str::trim),
            Some("true" | "1")
        )
    });
    let selected = executable.next()?;
    executable.next().is_none().then_some(selected)
}

/// Persist an explicit choice in the existing namespaced attribute. Keep
/// every other byte of the XML, including diagrams and unselected processes.
pub(super) fn select_xml(xml: &str, requested: Option<&str>) -> Option<String> {
    let Some(id) = requested else {
        return Some(xml.to_owned());
    };
    let doc = roxmltree::Document::parse(xml).ok()?;
    let root = doc.root_element();
    if !valid_id(id)
        || !root
            .children()
            .any(|node| node.has_tag_name((BPMN, "process")) && node.attribute("id") == Some(id))
    {
        return None;
    }
    let mut output = xml.to_owned();
    if let Some(current) = root.attribute_node((GALARIS, "processRef")) {
        if current.value() != id {
            output.replace_range(current.range_value(), id);
        }
    } else if selected_process(root).and_then(|p| p.attribute("id")) != Some(id) {
        let start = root.range().start + 1;
        let offset = start + xml[start..].find(|c: char| c.is_whitespace() || c == '>')?;
        let mut prefix = String::from("g");
        while root
            .lookup_namespace_uri(Some(&prefix))
            .is_some_and(|uri| uri != GALARIS)
        {
            prefix.push('_');
        }
        let namespace = if root.lookup_namespace_uri(Some(&prefix)).is_none() {
            format!(r#" xmlns:{prefix}="{GALARIS}""#)
        } else {
            String::new()
        };
        output.insert_str(
            offset,
            &format!(r#"{namespace} {prefix}:processRef="{id}""#),
        );
    }
    Some(output)
}

fn project_main(root: &mut Element) -> Option<()> {
    let processes = root.items.iter().filter(|item| item.is(BPMN, "process"));
    let mut list = processes.clone();
    let first = list.next()?;
    let multiple = list.next().is_some();
    let chosen = if let Some(key) = root.attr("galaris:processRef") {
        processes
            .clone()
            .find(|process| process.id() == Some(key))?
    } else if !multiple {
        first
    } else {
        let mut executable = processes
            .filter(|p| matches!(p.attr("isExecutable").map(trim_legacy), Some("true" | "1")));
        let chosen = executable.next()?;
        if executable.next().is_some() {
            return None;
        }
        chosen
    };
    let id = chosen.id()?.to_owned();
    // Same-package calls still require all their targets for validation.
    let mut pending = vec![chosen];
    let mut package = false;
    while let Some(node) = pending.pop() {
        if node.is(BPMN, "callActivity") && node.attr("calledElement").is_some() {
            package = true;
            break;
        }
        pending.extend(&node.items);
    }
    if package {
        root.attrs.insert("galaris:processRef".into(), id.clone());
    } else {
        root.attrs.remove("galaris:processRef");
    }
    root.items.retain(|entry| {
        if entry.is(BPMN, "process") {
            return package || entry.id() == Some(id.as_str());
        }
        if entry.is(BPMN, "import")
            || entry.is(BPMN, "collaboration")
            || entry.is(BPMN, "globalConversation")
            || entry.is(BPMN, "choreography")
        {
            return false;
        }
        if entry.is(DIAGRAM, "BPMNDiagram") && multiple {
            return !package
                && entry.items.iter().any(|item| {
                    item.is(DIAGRAM, "BPMNPlane") && item.attr("bpmnElement") == Some(id.as_str())
                });
        }
        true
    });
    Some(())
}

fn prepared_root(xml: &str) -> Option<Element> {
    let mut root = tree(xml)?;
    if !root.is(BPMN, "definitions")
        || !root.only(&[
            "id",
            "name",
            "targetNamespace",
            "expressionLanguage",
            "exporter",
            "exporterVersion",
            "galaris:processRef",
        ])
        || !root.quiet()
        || root
            .attr("expressionLanguage")
            .is_some_and(|language| language != XPATH)
    {
        return None;
    }
    project_main(&mut root)?;
    document_ports::restore_standalone(&mut root)?;
    Some(root)
}

fn compile_root(root: Element, require_executable: bool) -> Option<Workflow> {
    let namespace = root.attr("targetNamespace").unwrap_or("");
    if trim_legacy(namespace) != namespace {
        return None;
    }
    let elements = skip_prefix(&root.items, documentation);
    let selected = root.attr("galaris:processRef");
    if selected.is_some() || elements.iter().any(calls::is_local_atomic_task) {
        // A multi-process package must identify its main Process explicitly.
        // Imports, other declarations and all package diagrams are deferred.
        if selected.is_some_and(|id| !valid_id(id)) || namespace.is_empty() {
            return None;
        }
        let (mut processes, mut global_tasks) = (Vec::new(), Vec::new());
        for element in elements {
            if calls::is_local_atomic_task(element) {
                global_tasks.push(calls::local_atomic_task(element, namespace)?);
            } else {
                processes.push(compile_process(element, true, &BTreeMap::new())?);
            }
        }
        if processes.len() < 2 && global_tasks.is_empty() {
            return None;
        }
        let main = match selected {
            Some(id) => processes
                .iter()
                .position(|(candidate, _)| *candidate == id)?,
            None if processes.len() == 1 => 0,
            None => return None,
        };
        calls::package_targets(namespace, &mut processes, &global_tasks)?;
        return Some(processes.swap_remove(main).1);
    }
    let mut messages = BTreeMap::new();
    let mut elements = elements;
    while let [message, rest @ ..] = elements {
        if !message.is(BPMN, "message") {
            break;
        }
        if !message.only(&["id", "name"]) || !message.quiet() || !message.leaf() {
            return None;
        }
        messages.insert(message.id()?, message.attr("name")?);
        elements = rest;
    }
    let (process, diagram) = match elements {
        [process] => (process, None),
        [process, diagram] => (process, Some(diagram)),
        _ => return None,
    };
    let (process_id, mut workflow) = compile_process(process, require_executable, &messages)?;
    calls::registered_targets(&mut workflow)?;
    if let Some(diagram) = diagram {
        layout(diagram, process_id, &mut workflow)?;
    }
    Some(workflow)
}
