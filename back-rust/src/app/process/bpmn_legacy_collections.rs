//! Admission of the owner compiler's Multi-Instance collection bindings.
//!
//! The migration does not execute iterations. It preserves the exact XML for
//! the existing runtime, including each input and output association.

use std::collections::{BTreeMap, HashSet};

use serde::Serialize;

use super::{
    BPMN, Cardinality, Element, Node, Registry, Repetition, bool_attribute, boolean_function,
    exact_integer, formal_xpath, trim_legacy, trim_xpath, valid_id,
};

#[derive(Serialize)]
pub(super) struct Binding {
    array_variable: String,
    item_variable: String,
}

#[derive(Default)]
pub(super) struct Scopes<'xml> {
    visible: Vec<BTreeMap<&'xml str, &'xml str>>,
    used: HashSet<&'xml str>,
}

impl<'xml> Scopes<'xml> {
    pub(super) fn enter(&mut self, elements: &'xml [Element]) -> Option<()> {
        let mut local = BTreeMap::new();
        for object in elements.iter().filter(|item| item.is(BPMN, "dataObject")) {
            let id = object.id()?;
            if !object.only(&["id", "name", "isCollection"])
                || !object.quiet()
                || !object.leaf()
                || !matches!(object.attr("isCollection"), Some("true" | "1"))
                || local.insert(id, logical_name(object, id)).is_some()
            {
                return None;
            }
        }
        self.visible.push(local);
        Some(())
    }

    pub(super) fn leave(&mut self) -> Option<()> {
        // A standalone data object is outside the executable owner profile.
        self.visible
            .pop()?
            .keys()
            .all(|id| self.used.contains(id))
            .then_some(())
    }

    fn bind(&mut self, collection: &str, item: &Element) -> Option<Binding> {
        let id = item.id()?;
        if !item.only(&["id", "name", "isCollection"])
            || !item.leaf()
            || !item.quiet()
            || !matches!(item.attr("isCollection"), None | Some("false" | "0"))
        {
            return None;
        }
        let (&declared_id, &array) = self
            .visible
            .iter()
            .rev()
            .find_map(|scope| scope.get_key_value(collection))?;
        self.used.insert(declared_id);
        Some(Binding {
            array_variable: array.into(),
            item_variable: logical_name(item, id).into(),
        })
    }
}

fn logical_name<'a>(element: &'a Element, id: &'a str) -> &'a str {
    element
        .attr("name")
        .filter(|name| !name.is_empty())
        .unwrap_or(id)
}

fn reference<'a>(element: &'a Element, tag: &str) -> Option<&'a str> {
    let text = trim_legacy(&element.text);
    (element.is(BPMN, tag) && element.only(&[]) && element.leaf() && valid_id(text)).then_some(text)
}

pub(super) fn take_activity_ports(elements: &[Element]) -> (&[Element], &[Element]) {
    let width = elements
        .iter()
        .take_while(|element| {
            element.ns == BPMN
                && matches!(
                    element.name.as_str(),
                    "ioSpecification" | "dataInputAssociation" | "dataOutputAssociation"
                )
        })
        .count();
    elements.split_at(width)
}

struct Port {
    definition: &'static str,
    set: &'static str,
    member: &'static str,
    association: &'static str,
    external_first: bool,
}

const INPUT: Port = Port {
    definition: "dataInput",
    set: "inputSet",
    member: "dataInputRefs",
    association: "dataInputAssociation",
    external_first: true,
};
const OUTPUT: Port = Port {
    definition: "dataOutput",
    set: "outputSet",
    member: "dataOutputRefs",
    association: "dataOutputAssociation",
    external_first: false,
};

fn activity_collections<'a>(
    ports: &'a [Element],
    input: Option<&str>,
    output: Option<&str>,
) -> Option<(Option<&'a str>, Option<&'a str>)> {
    let [specification, associations @ ..] = ports else {
        return None;
    };
    if !specification.is(BPMN, "ioSpecification")
        || !specification.only(&[])
        || !specification.quiet()
    {
        return None;
    }
    let count = usize::from(input.is_some()) + usize::from(output.is_some());
    let (definitions, sets) = specification.items.split_at_checked(count)?;
    let [input_set, output_set] = sets else {
        return None;
    };
    if associations.len() != count {
        return None;
    }
    let mut definitions = definitions.iter();
    let mut associations = associations.iter();
    let mut bind = |port: &Port,
                    set: &'a Element,
                    internal: Option<&str>|
     -> Option<Option<&'a str>> {
        if !set.is(BPMN, port.set) || !set.only(&[]) || !set.quiet() {
            return None;
        }
        let Some(internal) = internal else {
            return set.leaf().then_some(None);
        };
        let definition = definitions.next()?;
        if !definition.is(BPMN, port.definition)
            || definition.id()? != internal
            || !definition.only(&["id", "name", "isCollection"])
            || !definition.quiet()
            || !definition.leaf()
            || !matches!(definition.attr("isCollection"), Some("true" | "1"))
        {
            return None;
        }
        let [member] = set.items.as_slice() else {
            return None;
        };
        if reference(member, port.member)? != internal {
            return None;
        }
        let association = associations.next()?;
        if !association.is(BPMN, port.association) || !association.only(&[]) || !association.quiet()
        {
            return None;
        }
        let [source, target] = association.items.as_slice() else {
            return None;
        };
        let source = reference(source, "sourceRef")?;
        let target = reference(target, "targetRef")?;
        let (bound, external) = if port.external_first {
            (target, source)
        } else {
            (source, target)
        };
        (bound == internal).then_some(Some(external))
    };
    Some((
        bind(&INPUT, input_set, input)?,
        bind(&OUTPUT, output_set, output)?,
    ))
}

fn cardinality(element: &Element, registry: &Registry) -> Option<Cardinality> {
    let text = formal_xpath(element, "loopCardinality")?;
    if let Some(cardinality) = exact_integer(text.strip_prefix('+').unwrap_or(text)) {
        return Some(Cardinality::Literal { cardinality });
    }
    let variable = match text.strip_prefix("number") {
        Some(call) => trim_xpath(trim_xpath(call).strip_prefix('(')?.strip_suffix(')')?),
        None => text,
    }
    .strip_prefix('$')?;
    if variable.len() > 200 || !valid_id(variable) || !registry.is_integer(variable) {
        return None;
    }
    Some(Cardinality::Declared {
        count_variable: variable.into(),
    })
}

fn threshold(element: &Element) -> Option<u64> {
    let text = formal_xpath(element, "completionCondition")?;
    if boolean_function(text, "true") {
        return Some(1);
    }
    let digits = trim_xpath(
        trim_xpath(text.strip_prefix("$numberOfCompletedInstances")?).strip_prefix(">=")?,
    );
    if digits.starts_with('0') {
        return None;
    }
    exact_integer(digits)
}

pub(super) fn multi_instance(
    marker: &Element,
    ports: &[Element],
    embedded: bool,
    registry: &Registry,
    scopes: &mut Scopes<'_>,
) -> Option<Repetition> {
    if !marker.is(BPMN, "multiInstanceLoopCharacteristics") || !marker.only(&["id", "isSequential"])
    {
        return None;
    }
    let (parts, completion_after) = match marker.items.as_slice() {
        [parts @ .., completion] if completion.is(BPMN, "completionCondition") => {
            (parts, Some(threshold(completion)?))
        }
        parts => (parts, None),
    };
    let (count, input, output) = match parts {
        [count] => (Some(cardinality(count, registry)?), None, None),
        [count, output_ref, output_item] => (
            Some(cardinality(count, registry)?),
            None,
            Some((reference(output_ref, "loopDataOutputRef")?, output_item)),
        ),
        [input_ref, input_item] => (
            None,
            Some((reference(input_ref, "loopDataInputRef")?, input_item)),
            None,
        ),
        [input_ref, output_ref, input_item, output_item] => (
            None,
            Some((reference(input_ref, "loopDataInputRef")?, input_item)),
            Some((reference(output_ref, "loopDataOutputRef")?, output_item)),
        ),
        _ => return None,
    };
    let (input_ref, output_ref) = (
        input.map(|(reference, _)| reference),
        output.map(|(reference, _)| reference),
    );
    let (input_ref, output_ref) = if embedded || input.is_none() && output.is_none() {
        if !ports.is_empty() {
            return None;
        }
        (input_ref, output_ref)
    } else {
        activity_collections(ports, input_ref, output_ref)?
    };
    let count = match (count, input) {
        (Some(count), None) => count,
        (None, Some((_, item))) if item.is(BPMN, "inputDataItem") => {
            Cardinality::Collection(scopes.bind(input_ref?, item)?)
        }
        _ => return None,
    };
    let output = match output {
        Some((_, item)) if item.is(BPMN, "outputDataItem") => Some(scopes.bind(output_ref?, item)?),
        None => None,
        _ => return None,
    };
    Some(Repetition::MultiInstance {
        count,
        is_sequential: bool_attribute(marker.attr("isSequential").unwrap_or("false"))?,
        completion_after,
        output,
    })
}

fn writes(node: &Node, name: &str, allow_end_selection: bool) -> bool {
    ((!allow_end_selection || node.kind != "end")
        && node.selections.outputs.iter().any(|entry| entry == name))
        || matches!(&node.repetition, Some(Repetition::MultiInstance { output: Some(output), .. }) if output.array_variable == name)
        || node.body.as_ref().is_some_and(|body| {
            body.nodes
                .iter()
                .any(|child| writes(child, name, allow_end_selection))
        })
}

pub(super) fn validates(node: &Node, registry: &Registry, typed: bool) -> bool {
    let Some(Repetition::MultiInstance { count, output, .. }) = &node.repetition else {
        return true;
    };
    let input = if let Cardinality::Collection(input) = count {
        if !typed
            || registry.is_array(&input.array_variable) != Some(true)
            || registry.is_array(&input.item_variable).is_none()
            || input.array_variable == input.item_variable
            || writes(node, &input.item_variable, false)
        {
            return false;
        }
        Some(input)
    } else {
        None
    };
    let Some(output) = output else { return true };
    if !typed
        || registry.is_array(&output.array_variable) != Some(true)
        || registry.is_array(&output.item_variable) != Some(false)
    {
        return false;
    }
    if let Some(body) = &node.body {
        !input.is_some_and(|input| input.item_variable == output.item_variable)
            && !body
                .nodes
                .iter()
                .any(|child| writes(child, &output.array_variable, true))
    } else {
        !node.selections.outputs.contains(&output.array_variable)
            && node.selections.outputs.contains(&output.item_variable)
            && !node.selections.inputs.contains(&output.item_variable)
    }
}
