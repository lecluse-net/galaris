//! Revalidate a local, qualified Message Flow against the receiver's frozen
//! BPMN package. Imported schemas, scoped interruptions and correlated start
//! groups require their own execution semantics and must remain pending.
use roxmltree::{Document, Node};
use serde::Deserialize;
use serde_json::{Value, json};

const BPMN: &str = "http://www.omg.org/spec/BPMN/20100524/MODEL";
const GALARIS: &str = "https://galaris.ai/bpmn/v1";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Route {
    collaboration: String,
    flow: String,
    source_process: String,
    source_node: String,
    target_process: String,
    pub target_node: String,
    pub message_ref: Value,
    #[serde(default)]
    pub waiting_targets: Vec<String>,
    source_pool: Option<Value>,
    target_pool: Option<Value>,
    #[serde(default)]
    pub target_requires_participant: bool,
    #[serde(default)]
    pub instantiates: bool,
    payload_contract: Option<Value>,
    operation_ref: Option<Value>,
    source_operation_ref: Option<Value>,
    collaboration_namespace: Option<String>,
    source_namespace: Option<String>,
    target_namespace: Option<String>,
    #[serde(default, alias = "context_keys")]
    correlation_keys: Vec<Value>,
}

fn local<'a>(node: Node<'a, '_>, attr: &str, ns: &str) -> Option<&'a str> {
    let value = node.attribute(attr)?.trim();
    match value.split_once(':') {
        Some((prefix, id)) => (node.lookup_namespace_uri(Some(prefix)) == Some(ns)).then_some(id),
        None => Some(value),
    }
}
fn yes(node: Node<'_, '_>, attr: &str) -> bool {
    matches!(node.attribute(attr).map(str::trim), Some("true" | "1"))
}
fn operation(node: Node<'_, '_>, ns: &str, message: &str, reference: Option<&Value>) -> bool {
    let Some(raw) = node.attribute("operationRef") else {
        return reference.is_none();
    };
    let Some(key) = local(node, "operationRef", ns) else {
        return false;
    };
    if reference.is_some_and(|r| r["namespace"] != ns || r["id"] != key) || raw.trim().is_empty() {
        return false;
    }
    node.document().root_element().descendants().any(|op| {
        tagged(op, "operation")
            && op.attribute("id") == Some(key)
            && op
                .children()
                .filter(|n| tagged(*n, "inMessageRef") || tagged(*n, "outMessageRef"))
                .any(|n| {
                    n.text().is_some_and(|s| match s.trim().split_once(':') {
                        Some((prefix, id)) => {
                            id == message && n.lookup_namespace_uri(Some(prefix)) == Some(ns)
                        }
                        None => s.trim() == message,
                    })
                })
    })
}

fn tagged(node: Node<'_, '_>, name: &str) -> bool {
    node.has_tag_name((BPMN, name))
}

fn carries(node: Node<'_, '_>, ns: &str, message: &str, reference: Option<&Value>) -> bool {
    if node.has_attribute("messageRef") || node.has_attribute("operationRef") {
        return (!node.has_attribute("messageRef")
            || local(node, "messageRef", ns) == Some(message))
            && operation(node, ns, message, reference);
    }
    node.children().any(|e| {
        tagged(e, "messageEventDefinition")
            && local(e, "messageRef", ns) == Some(message)
            && operation(e, ns, message, reference)
    })
}

impl Route {
    pub(super) fn matches(&self, xml: &str, participant: Option<&Value>) -> bool {
        self.check(xml, participant) == Some(true)
    }

    fn check(&self, xml: &str, participant: Option<&Value>) -> Option<bool> {
        let ns = self.message_ref["namespace"].as_str()?;
        let message = self.message_ref["id"].as_str()?;
        if [
            &self.collaboration_namespace,
            &self.source_namespace,
            &self.target_namespace,
        ]
        .into_iter()
        .flatten()
        .any(|expected| expected != ns)
        {
            return None;
        }
        let doc = Document::parse(xml).ok()?;
        let root = doc.root_element();
        if !root.has_tag_name((BPMN, "definitions")) || root.attribute("targetNamespace")? != ns {
            return None;
        }
        let mut elements = std::collections::HashMap::new();
        for element in root
            .descendants()
            .filter(|n| n.tag_name().namespace() == Some(BPMN))
        {
            if let Some(id) = element.attribute("id")
                && elements.insert(id, element).is_some()
            {
                return None;
            }
        }
        let target = *elements.get(self.target_process.as_str())?;
        let sender = *elements.get(self.source_process.as_str())?;
        let source = *elements.get(self.source_node.as_str())?;
        let collaboration = *elements.get(self.collaboration.as_str())?;
        let flow = *elements.get(self.flow.as_str())?;
        if !target.has_tag_name((BPMN, "process"))
            || !sender.has_tag_name((BPMN, "process"))
            || !source.ancestors().any(|n| n == sender)
            || !collaboration.has_tag_name((BPMN, "collaboration"))
            || collaboration.parent() != Some(root)
            || !flow.has_tag_name((BPMN, "messageFlow"))
            || flow.parent() != Some(collaboration)
            || !matches!(
                source.tag_name().name(),
                "sendTask" | "intermediateThrowEvent" | "endEvent"
            )
            || (source.tag_name().name() != "sendTask"
                || source.has_attribute("messageRef")
                || source.has_attribute("operationRef")
                || self.source_operation_ref.is_some())
                && !carries(source, ns, message, self.source_operation_ref.as_ref())
            || flow.has_attribute("messageRef") && local(flow, "messageRef", ns)? != message
            || self.correlation_keys.iter().any(|key| {
                !collaboration.descendants().any(|n| {
                    tagged(n, "correlationKey")
                        && n.attribute("id").is_some_and(|id| key["id"] == id)
                })
            })
        {
            return None;
        }
        let processes: Vec<_> = root
            .children()
            .filter(|p| p.has_tag_name((BPMN, "process")))
            .collect();
        if !processes.contains(&target) || !processes.contains(&sender) {
            return None;
        }
        let chosen = match root.attribute((GALARIS, "processRef")) {
            Some(id) => id == self.target_process,
            None if processes.len() == 1 => true,
            None => {
                yes(target, "isExecutable")
                    && processes
                        .iter()
                        .filter(|p| yes(**p, "isExecutable"))
                        .count()
                        == 1
            }
        };
        if !chosen
            || self.instantiates && matches!(target.attribute("isExecutable"), Some("false" | "0"))
        {
            return None;
        }
        let declaration = *elements.get(message)?;
        if !declaration.has_tag_name((BPMN, "message")) {
            return None;
        }
        let mut contract = None;
        if declaration.has_attribute("itemRef") {
            let item = *elements.get(local(declaration, "itemRef", ns)?)?;
            if !item.has_tag_name((BPMN, "itemDefinition")) {
                return None;
            }
            let raw = item.attribute("structureRef")?;
            let (structure, namespace) = if let Some((prefix, name)) = raw.split_once(':') {
                (name, Some(item.lookup_namespace_uri(Some(prefix))?))
            } else {
                (raw, None)
            };
            let collection = yes(item, "isCollection");
            if collection || namespace != Some("http://www.w3.org/2001/XMLSchema") {
                contract = Some(json!([structure, namespace, collection]));
            }
        }
        if contract != self.payload_contract {
            return None;
        }
        let pools = |process: &str| {
            collaboration
                .children()
                .filter(|c| {
                    c.has_tag_name((BPMN, "participant"))
                        && local(*c, "processRef", ns) == Some(process)
                })
                .filter_map(|p| p.attribute("id"))
                .collect::<Vec<_>>()
        };
        let source_pools = pools(&self.source_process);
        let target_pools = pools(&self.target_process);
        let pool = |id: &str| json!({"namespace":ns,"collaboration":self.collaboration,"id":id});
        let from = match &self.source_pool {
            Some(reference) => *source_pools.iter().find(|p| pool(p) == *reference)?,
            None if source_pools.len() == 1 => source_pools[0],
            None => return None,
        };
        let origin = local(flow, "sourceRef", ns)?;
        if origin != from && origin != self.source_node {
            return None;
        }
        let dest = local(flow, "targetRef", ns)?;
        let by_pool = target_pools.contains(&dest);
        let to = if by_pool {
            dest
        } else {
            if dest != self.target_node {
                return None;
            }
            let mut candidates = target_pools.iter().copied().filter(|p| {
                *p != from
                    && self
                        .target_pool
                        .as_ref()
                        .is_none_or(|selected| pool(p) == *selected)
            });
            let one = candidates.next()?;
            if candidates.next().is_some() {
                return None;
            }
            one
        };
        if from == to
            || self.target_requires_participant != (target_pools.len() > 1)
            || self.source_pool.is_some() != self.target_pool.is_some()
            || self.target_pool.as_ref().is_some_and(|p| *p != pool(to))
            || self.target_requires_participant && participant != self.target_pool.as_ref()
            || participant.is_some_and(|p| !p.is_null() && Some(p) != self.target_pool.as_ref())
        {
            return None;
        }
        let mut names = Vec::new();
        for node in target.descendants().filter(|n| {
            n.tag_name().namespace() == Some(BPMN)
                && matches!(
                    n.tag_name().name(),
                    "receiveTask" | "intermediateCatchEvent" | "startEvent" | "boundaryEvent"
                )
        }) {
            let Some(name) = node.attribute("id") else {
                continue;
            };
            if !by_pool && name != dest {
                continue;
            }
            let implicit = !by_pool
                && node.tag_name().name() == "receiveTask"
                && !node.has_attribute("messageRef")
                && !node.has_attribute("operationRef")
                && flow.has_attribute("messageRef");
            if !implicit && !carries(node, ns, message, self.operation_ref.as_ref()) {
                continue;
            }
            let starts = node.tag_name().name() == "startEvent" || yes(node, "instantiate");
            if starts != self.instantiates || starts && node.parent() != Some(target) {
                return None;
            }
            names.push(name);
        }
        names.sort_unstable();
        Some(
            names.first().copied() == Some(self.target_node.as_str())
                && if names.len() == 1 {
                    self.waiting_targets.is_empty()
                        && !elements
                            .get(names[0])?
                            .has_tag_name((BPMN, "boundaryEvent"))
                } else {
                    !self.instantiates && names == self.waiting_targets
                },
        )
    }
}
