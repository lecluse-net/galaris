//! QName target kinds for BPMN imports. WSDL and XSD use separate symbol spaces.
use super::super::text;
use super::{ApiError, BPMN, Bundle, ID_NAMESPACES, Node, invalid, qualified_reference};

fn attribute_targets(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "processRef" => &["process"],
        "definitionalCollaborationRef" | "calledCollaborationRef" => {
            &["collaboration", "globalConversation"]
        }
        "messageRef" => &["message"],
        "itemRef" | "itemSubjectRef" => &["itemDefinition"],
        "signalRef" => &["signal"],
        "errorRef" => &["error"],
        "escalationRef" => &["escalation"],
        "calledElement" => &[
            "process",
            "globalTask",
            "globalUserTask",
            "globalManualTask",
            "globalScriptTask",
            "globalBusinessRuleTask",
        ],
        "innerConversationNodeRef" | "outerConversationNodeRef" => {
            &["conversation", "subConversation", "callConversation"]
        }
        _ => return None,
    })
}

fn text_targets(node: Node<'_, '_>) -> Option<&'static [&'static str]> {
    Some(match node.tag_name().name() {
        "participantRef" | "innerParticipantRef" | "outerParticipantRef" => &["participant"],
        "messageFlowRef" => &["messageFlow"],
        "correlationPropertyRef" => &["correlationProperty"],
        "resourceRef" => &["resource"],
        "eventDefinitionRef" => &[],
        "source" | "target"
            if node
                .parent_element()
                .is_some_and(|parent| parent.has_tag_name((BPMN, "linkEventDefinition"))) =>
        {
            &["linkEventDefinition"]
        }
        _ => return None,
    })
}

impl<'input> Bundle<'input> {
    pub(super) fn validate_references(&self) -> Result<(), ApiError> {
        for root in self.roots() {
            for node in root.descendants().filter(Node::is_element) {
                if node.tag_name().namespace() == Some(BPMN) {
                    for attr in node.attributes().filter(|a| a.namespace().is_none()) {
                        if let Some(targets) = attribute_targets(attr.name()) {
                            self.check(node, attr.name(), attr.value(), targets)?;
                        }
                    }
                    if let Some(targets) = text_targets(node) {
                        self.check(node, node.tag_name().name(), &text(node), targets)?;
                    }
                } else if node.tag_name().namespace() == Some(ID_NAMESPACES[1])
                    && let Some(reference) = node.attribute("bpmnElement")
                {
                    self.check(node, "bpmnElement", reference, &[])?;
                }
            }
        }
        Ok(())
    }

    fn check(
        &self,
        node: Node<'_, 'input>,
        role: &str,
        raw: &str,
        targets: &[&str],
    ) -> Result<(), ApiError> {
        let (id, ns) = qualified_reference(node, raw);
        if role == "calledElement" && ns == Some(ID_NAMESPACES[4]) {
            return Ok(());
        }
        // Local symbols stay subject to their own model's validation unless an
        // imported document contributes symbols in the very same namespace.
        let local = node.document().root_element().attribute("targetNamespace");
        if !id.is_empty() && (ns.is_none() || ns == local) {
            let this = self.owner(node)?;
            if ns.is_none()
                || !self.models[this].visible.iter().any(|&i| {
                    i != this
                        && self.models[i]
                            .doc
                            .root_element()
                            .attribute("targetNamespace")
                            == ns
                })
            {
                return Ok(());
            }
        }
        if self.resolve(node, raw)?.is_some_and(|target| {
            let kind = target.tag_name().name();
            (targets.is_empty() || targets.contains(&kind))
                && (role != "eventDefinitionRef" || kind.ends_with("EventDefinition"))
        }) {
            return Ok(());
        }
        Err(invalid("Invalid imported process reference"))
    }
}
