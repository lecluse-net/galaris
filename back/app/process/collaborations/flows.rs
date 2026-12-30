//! Validate message flow endpoints in their declaring documents. A process
//! can be shared by several pools, so membership belongs to the collaboration.
use super::{
    BPMN, children, conversation, ncname,
    schema::{Bundle, qualified_reference},
    text,
};
use crate::core::http::ApiError;
use axum::http::StatusCode;
use roxmltree::Node;
use std::collections::{BTreeSet, HashMap, HashSet};

#[cfg(test)]
#[path = "../tests/collaborations/flows/mod.rs"]
mod tests;

const DI: &str = "http://www.omg.org/spec/BPMN/20100524/DI";
const DC: &str = "http://www.omg.org/spec/DD/20100524/DC";
type Violation = (Vec<String>, String);
type Pools = BTreeSet<String>;

fn attr<'a>(node: Node<'a, '_>, name: &str) -> &'a str {
    node.attribute(name).unwrap_or_default()
}

fn activity(kind: &str) -> bool {
    matches!(
        kind,
        "task"
            | "businessRuleTask"
            | "manualTask"
            | "receiveTask"
            | "scriptTask"
            | "sendTask"
            | "serviceTask"
            | "userTask"
            | "callActivity"
            | "subProcess"
            | "transaction"
            | "adHocSubProcess"
    )
}

fn sends(kind: &str) -> bool {
    matches!(kind, "intermediateThrowEvent" | "endEvent")
}
fn receives(kind: &str) -> bool {
    matches!(
        kind,
        "startEvent" | "intermediateCatchEvent" | "boundaryEvent"
    )
}

fn process<'a, 'i>(node: Node<'a, 'i>) -> Option<Node<'a, 'i>> {
    node.ancestors()
        .skip(1)
        .find(|n| n.has_tag_name((BPMN, "process")))
}

fn bounds(shape: Node<'_, '_>) -> Option<[f64; 4]> {
    let b = shape.children().find(|n| n.has_tag_name((DC, "Bounds")))?;
    let value = |name| attr(b, name).trim().parse::<f64>().ok();
    let (x, y) = (value("x")?, value("y")?);
    let (right, bottom) = (x + value("width")?, y + value("height")?);
    let rect = [x, y, right, bottom];
    (rect.into_iter().all(f64::is_finite) && right > x && bottom > y).then_some(rect)
}

struct Model<'a, 'i> {
    namespace: &'a str,
    elements: HashMap<&'a str, Node<'a, 'i>>,
    imports: HashSet<&'a str>,
    bundle: Option<&'a Bundle<'i>>,
}

impl<'a, 'i: 'a> Model<'a, 'i> {
    fn new(root: Node<'a, 'i>, bundle: Option<&'a Bundle<'i>>) -> Self {
        Self {
            namespace: attr(root, "targetNamespace"),
            elements: root
                .descendants()
                .filter(|n| n.tag_name().namespace() == Some(BPMN))
                .filter_map(|n| Some((n.attribute("id")?, n)))
                .collect(),
            imports: children(root, &["import"])
                .filter(|n| attr(*n, "importType").trim() == BPMN)
                .map(|n| attr(n, "namespace").trim())
                .collect(),
            bundle,
        }
    }

    fn local(&self, node: Node<'a, 'i>, name: &str) -> &'a str {
        let (id, ns) = qualified_reference(node, attr(node, name));
        if ns.is_none_or(|ns| ns == self.namespace) {
            id
        } else {
            ""
        }
    }

    fn imported(&self, owner: Node<'a, 'i>, raw: &str) -> bool {
        let (id, ns) = qualified_reference(owner, raw);
        self.bundle.is_none() && ncname(id) && ns.is_some_and(|s| self.imports.contains(s))
    }

    fn resolve(&self, owner: Node<'a, 'i>, raw: &str) -> Result<Option<Node<'a, 'i>>, ApiError> {
        if let Some(bundle) = self.bundle {
            return bundle.resolve(owner, raw);
        }
        let (id, ns) = qualified_reference(owner, raw);
        Ok(if ns.is_none_or(|s| s == self.namespace) {
            self.elements.get(id).copied()
        } else {
            None
        })
    }

    fn definition(
        &self,
        owner: Node<'a, 'i>,
        raw: &str,
        tag: &str,
    ) -> Result<Option<Node<'a, 'i>>, ApiError> {
        if self.bundle.is_none()
            && (raw.matches(':').count() > 1 || !raw.trim().split(':').all(ncname))
        {
            return Ok(None);
        }
        Ok(self.resolve(owner, raw)?.filter(|node| {
            node.has_tag_name((BPMN, tag)) && node.parent() == Some(node.document().root_element())
        }))
    }

    // BPMN 2.0.2 §9.3 permits the main pool to have no drawn boundary.
    // Infer it only from complete planes and an unambiguous outside process.
    fn boundaryless(&self, collaboration: Node<'a, 'i>) -> Option<Node<'a, 'i>> {
        let pools: HashMap<_, _> = children(collaboration, &["participant"])
            .map(|p| (attr(p, "id"), self.local(p, "processRef")))
            .collect();
        if pools.is_empty() {
            return None;
        }
        let represented: HashSet<_> = pools.values().copied().collect();
        let mut candidates = HashSet::new();
        for plane in collaboration.document().descendants().filter(|n| {
            n.has_tag_name((DI, "BPMNPlane"))
                && self.local(*n, "bpmnElement") == attr(collaboration, "id")
                && !attr(collaboration, "id").is_empty()
        }) {
            let shapes: Vec<_> = plane
                .children()
                .filter(|n| n.has_tag_name((DI, "BPMNShape")))
                .filter_map(|n| Some((self.local(n, "bpmnElement"), bounds(n)?)))
                .collect();
            let rectangles: HashMap<_, _> = shapes
                .iter()
                .copied()
                .filter(|(id, _)| pools.contains_key(id))
                .collect();
            if rectangles.len() != pools.len() {
                continue;
            }
            let mut inside = HashSet::new();
            let mut outside = HashSet::new();
            for (id, [l, t, r, b]) in shapes {
                let Some(owner) = self.elements.get(id).copied().and_then(process) else {
                    continue;
                };
                let key = attr(owner, "id");
                if key.is_empty() || represented.contains(key) {
                    continue;
                }
                let (x, y) = (l / 2. + r / 2., t / 2. + b / 2.);
                if rectangles.values().any(|&[left, top, right, bottom]| {
                    left <= x && x <= right && top <= y && y <= bottom
                }) {
                    inside.insert(owner);
                } else {
                    outside.insert(owner);
                }
            }
            candidates.extend(outside.difference(&inside).copied());
        }
        if candidates.len() == 1 {
            candidates.into_iter().next()
        } else {
            None
        }
    }

    fn event(&self, node: Node<'a, 'i>) -> Result<(bool, usize), ApiError> {
        let mut count = 0;
        let mut message = false;
        for child in node
            .children()
            .filter(|n| n.tag_name().namespace() == Some(BPMN))
        {
            let mut kind = child.tag_name().name();
            if kind == "eventDefinitionRef" {
                let raw = text(child);
                if let Some(resolved) = self.resolve(child, &raw)? {
                    kind = resolved.tag_name().name();
                } else if self.imported(child, &raw) {
                    count += 1;
                    message = true;
                    continue;
                } else {
                    continue;
                }
            }
            if kind.ends_with("EventDefinition") {
                count += 1;
                message |= kind == "messageEventDefinition";
            }
        }
        Ok((message, count))
    }

    fn errors(
        &self,
        collaboration: Node<'a, 'i>,
        unique: bool,
    ) -> Result<Vec<Violation>, ApiError> {
        let mut errors = Vec::new();
        let cid = attr(collaboration, "id");
        let mut pools: HashMap<Node<'a, 'i>, Pools> = HashMap::new();
        if let Some(main) = self.boundaryless(collaboration) {
            pools
                .entry(main)
                .or_default()
                .insert(format!(":{}", attr(main, "id")));
        }
        for participant in children(collaboration, &["participant"]) {
            let id = attr(participant, "id");
            pools.entry(participant).or_default().insert(id.to_owned());
            let Some(raw) = participant.attribute("processRef") else {
                continue;
            };
            if self.bundle.is_some() && raw.is_empty() {
                continue;
            }
            if let Some(owner) = self.definition(participant, raw, "process")? {
                pools.entry(owner).or_default().insert(id.to_owned());
            } else if !self.imported(participant, raw) {
                let mut key = vec![cid.into(), "participant".into(), id.into()];
                let reason = if self.bundle.is_some() {
                    format!("Invalid process processRef on participant {id}")
                } else {
                    let reason = format!("Unknown process processRef: {raw}");
                    key.push(reason.clone());
                    reason
                };
                errors.push((key, reason));
            }
        }
        let memberships = |n: Node<'a, 'i>| {
            if n.has_tag_name((BPMN, "participant")) {
                pools.get(&n)
            } else {
                process(n).and_then(|owner| pools.get(&owner))
            }
        };
        let mut events = Vec::<(String, &str, Vec<String>)>::new();
        let mut indices = HashMap::new();
        'flows: for (position, flow) in children(collaboration, &["messageFlow"]).enumerate() {
            let id = flow
                .attribute("id")
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("#{}", position + 1));
            let refs = [
                ("source", attr(flow, "sourceRef")),
                ("target", attr(flow, "targetRef")),
            ];
            let mut key = vec![cid.into(), "flow".into(), id.clone()];
            for (_, raw) in refs {
                let (name, ns) = qualified_reference(flow, raw);
                key.push(format!("{{{}}}{name}", ns.unwrap_or(self.namespace)));
            }
            if let Some(raw) = flow.attribute("messageRef")
                && !(self.bundle.is_some() && raw.is_empty())
                && self.definition(flow, raw, "message")?.is_none()
                && !self.imported(flow, raw)
            {
                let reason = format!("Unknown process messageRef: {raw}");
                let mut error_key = key.clone();
                error_key.push(if self.bundle.is_some() {
                    "messageRef".into()
                } else {
                    reason.clone()
                });
                errors.push((error_key, reason));
            }
            let mut members = Vec::new();
            let mut uses = Vec::new();
            let empty = Pools::new();
            for (direction, raw) in refs {
                let endpoint = self.resolve(flow, raw)?;
                if endpoint.is_none() && self.imported(flow, raw) {
                    continue;
                }
                let (name, _) = qualified_reference(flow, raw);
                let kind = endpoint.map_or("", |n| n.tag_name().name());
                if let Some(node) = endpoint.filter(|n| n.tag_name().namespace() == Some(BPMN)) {
                    let completion = kind == "event"
                        && node
                            .parent()
                            .is_some_and(|n| n.has_tag_name((BPMN, "complexBehaviorDefinition")));
                    let event = if direction == "source" {
                        sends(kind) || completion
                    } else {
                        receives(kind)
                    };
                    let (message, count) = if event { self.event(node)? } else { (false, 0) };
                    if activity(kind)
                        || (kind == "participant" && pools.contains_key(&node))
                        || message
                    {
                        members.push(memberships(node).unwrap_or(&empty));
                        if count == 1 && kind != "startEvent" && !completion {
                            let ns = attr(node.document().root_element(), "targetNamespace");
                            uses.push((
                                if ns == self.namespace {
                                    name.to_owned()
                                } else {
                                    format!("{{{ns}}}{name}")
                                },
                                direction,
                            ));
                        }
                        continue;
                    }
                }
                key.extend([direction.to_owned(), kind.to_owned()]);
                errors.push((
                    key,
                    format!("Invalid process message flow endpoint: {id} ({direction}: {name})"),
                ));
                continue 'flows;
            }
            if let Some(invalid) = invalid_memberships(&members, unique) {
                key.push("pools".into());
                key.extend(invalid);
                let qualifier = if unique {
                    "distinct, unambiguous"
                } else {
                    "distinct"
                };
                errors.push((
                    key,
                    format!("Process message flow {id} requires two {qualifier} pools"),
                ));
                continue;
            }
            for event in uses {
                let index = *indices.entry(event.clone()).or_insert_with(|| {
                    events.push((event.0, event.1, Vec::new()));
                    events.len() - 1
                });
                events[index].2.push(id.clone());
            }
        }
        for (event, direction, mut flows) in events {
            if flows.len() < 2 {
                continue;
            }
            flows.sort();
            let role = if direction == "source" {
                "outgoing"
            } else {
                "incoming"
            };
            let mut key = vec![cid.into(), "event".into(), event.clone(), direction.into()];
            key.extend(flows);
            errors.push((
                key,
                format!("Process event {event} allows at most one {role} Message Flow"),
            ));
        }
        errors.extend(conversation::errors(
            collaboration,
            |n| {
                let kind = n.tag_name().name();
                (kind == "participant" || activity(kind) || sends(kind) || receives(kind))
                    && memberships(n).is_some()
            },
            self.bundle,
        )?);
        Ok(errors)
    }
}

// A fixed participant at one end disambiguates a process shared by two pools.
// Both exclusions must use the original sets, even when they are identical.
fn invalid_memberships(members: &[&Pools], unique: bool) -> Option<Vec<String>> {
    let exclusion = |index: usize| {
        members
            .get(1 - index)
            .filter(|s| s.len() == 1)
            .and_then(|s| s.first())
    };
    if members.iter().enumerate().all(|(i, pool)| {
        let n = pool.len() - usize::from(exclusion(i).is_some_and(|s| pool.contains(s)));
        n > 0 && (!unique || n == 1)
    }) {
        return None;
    }
    Some(
        members
            .iter()
            .enumerate()
            .map(|(i, pool)| {
                pool.iter()
                    .filter(|s| Some(*s) != exclusion(i))
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect(),
    )
}

pub(super) fn validate<'a, 'i: 'a>(
    root: Node<'a, 'i>,
    identity: &str,
    previous: Node<'a, 'i>,
    bundle: Option<&'a Bundle<'i>>,
    previous_bundle: Option<&'a Bundle<'i>>,
) -> Result<(), ApiError> {
    let invalid = |message| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message);
    let selected = |doc: Node<'a, 'i>| {
        children(doc, &["collaboration", "globalConversation"]).find(|n| attr(*n, "id") == identity)
    };
    if let Some(edited) = selected(root) {
        let errors = Model::new(root, bundle).errors(edited, true)?;
        if !errors.is_empty() {
            let mut known = HashSet::new();
            if let Some(old) = selected(previous) {
                known.extend(
                    Model::new(previous, previous_bundle)
                        .errors(old, true)?
                        .into_iter()
                        .map(|(key, _)| key),
                );
            }
            if let Some((_, reason)) = errors.into_iter().find(|(key, _)| !known.contains(key)) {
                return Err(invalid(reason));
            }
        }
    }
    // A saved dependency bundle must still validate as a complete document,
    // including collaborations not directly edited in this operation.
    if let Some(bundle) = bundle {
        for source in bundle.roots() {
            let model = Model::new(source, Some(bundle));
            for collaboration in children(source, &["collaboration", "globalConversation"]) {
                if let Some((_, reason)) = model.errors(collaboration, false)?.into_iter().next() {
                    return Err(invalid(reason));
                }
            }
        }
    }
    Ok(())
}
