use super::*;
use roxmltree::Document;
use serde_json::json;

fn model(participants: &str, flows: &str) -> String {
    format!(
        r#"<definitions xmlns="{BPMN}" xmlns:tns="urn:shop" targetNamespace="urn:shop">
      <message id="Notice"/>
      <messageEventDefinition id="Received" messageRef="Notice"/>
      <process id="Sale">
        <subProcess id="Order"><task id="Pack"/></subProcess>
        <startEvent id="Start"><eventDefinitionRef>tns:Received</eventDefinitionRef></startEvent>
        <intermediateCatchEvent id="Catch"><eventDefinitionRef>tns:Received</eventDefinitionRef></intermediateCatchEvent>
        <intermediateThrowEvent id="Throw"><messageEventDefinition/></intermediateThrowEvent>
        <endEvent id="Timeout"><timerEventDefinition/></endEvent>
        <complexBehaviorDefinition><event id="Complete"><messageEventDefinition/></event></complexBehaviorDefinition>
      </process>
      <collaboration id="Delivery"><participant id="Outside"/>{participants}{flows}</collaboration>
    </definitions>"#
    )
}

const POOL: &str = r#"<participant id="Shop" processRef="tns:Sale"/>"#;

fn flow(id: &str, source: &str, target: &str) -> String {
    format!(
        r#"<messageFlow id="{id}" sourceRef="{source}" targetRef="{target}" messageRef="tns:Notice"/>"#
    )
}

fn check(xml: &str, previous: &str) -> Result<(), ApiError> {
    let doc = Document::parse(xml).unwrap();
    let old = Document::parse(previous).unwrap();
    validate(
        doc.root_element(),
        "Delivery",
        old.root_element(),
        None,
        None,
    )
}

#[test]
fn message_flows_require_distinct_pools_and_keep_unchanged_legacy_violations() {
    let old = model(POOL, "");
    let shared = format!(r#"{POOL}<participant id="Other" processRef="Sale"/>"#);
    check(&model(&shared, &flow("A", "Shop", "Pack")), &old).unwrap();
    let ambiguous = model(&shared, &flow("A", "Outside", "Pack"));
    assert!(check(&ambiguous, &old).is_err());
    check(
        &ambiguous.replace("id=\"Delivery\"", "id=\"Delivery\" name=\"Updated\""),
        &ambiguous,
    )
    .unwrap();
    assert!(
        check(
            &ambiguous.replace("targetRef=\"Pack\"", "targetRef=\"Order\""),
            &ambiguous
        )
        .is_err()
    );
    assert!(check(&ambiguous.replace("id=\"Other\"", "id=\"New\""), &ambiguous).is_err());
    let valid = model(POOL, &flow("A", "Outside", "Pack"));
    check(&valid, &old).unwrap();
    for invalid in [
        valid.replace("tns:Sale", "tns:Notice"),
        valid.replace("tns:Notice", "tns:Sale"),
        valid.replace("sourceRef=\"Outside\"", "sourceRef=\"Shop\""),
        valid.replace("targetRef=\"Pack\"", "targetRef=\"missing:Pack\""),
        valid.replace(POOL, ""),
    ] {
        assert!(check(&invalid, &old).is_err());
    }
}

#[test]
fn message_events_enforce_direction_definition_and_cardinality() {
    let old = model(POOL, "");
    for (source, target, reusable) in [
        ("Throw", "Outside", false),
        ("Outside", "Catch", false),
        ("Outside", "Start", true),
        ("Complete", "Outside", true),
    ] {
        let single = flow("A", source, target);
        check(&model(POOL, &single), &old).unwrap();
        let repeated = model(POOL, &(single + &flow("B", source, target)));
        assert_eq!(check(&repeated, &old).is_ok(), reusable);
        assert!(check(&model(POOL, &flow("Wrong", target, source)), &old).is_err());
    }
    assert!(check(&model(POOL, &flow("A", "Timeout", "Outside")), &old).is_err());
    let multiple = model(
        POOL,
        &(flow("A", "Outside", "Catch") + &flow("B", "Outside", "Catch")),
    )
    .replace(
        "</intermediateCatchEvent>",
        "<timerEventDefinition/></intermediateCatchEvent>",
    );
    check(&multiple, &old).unwrap();
}

#[test]
fn diagram_inference_requires_an_outside_process_and_complete_pool_bounds() {
    let old = model("", "");
    let xml=model("",&flow("A","Pack","Outside")).replace("</definitions>",&format!(r#"
       <di:BPMNDiagram xmlns:di="{DI}" xmlns:dc="{DC}">
        <di:BPMNPlane bpmnElement="tns:Delivery">
         <di:BPMNShape bpmnElement="Outside"><dc:Bounds x="0" y="0" width="100" height="50"/></di:BPMNShape>
         <di:BPMNShape bpmnElement="tns:Pack"><dc:Bounds x="150" y="10" width="10" height="10"/></di:BPMNShape>
        </di:BPMNPlane>
       </di:BPMNDiagram></definitions>"#));
    check(&xml, &old).unwrap();
    assert!(check(&xml.replace(r#"x="150""#, r#"x="95""#), &old).is_err());
    // Keep the 20100524 namespaces intact when corrupting the pool width.
    assert!(check(&xml.replace(r#"width="100""#, r#"width="NaN""#), &old).is_err());
}

#[test]
fn imported_events_use_their_own_namespace_and_pool() {
    let dependency = format!(
        r#"<definitions xmlns="{BPMN}" targetNamespace="urn:remote">
      <messageEventDefinition id="Shared"/>
      <process id="Sale"><boundaryEvent id="Catch"><eventDefinitionRef>Shared</eventDefinitionRef></boundaryEvent></process>
    </definitions>"#
    );
    let sources = json!({"location":"main.bpmn","imports":{"remote.bpmn":dependency}});
    let header =
        format!(r#"<import namespace="urn:remote" location="remote.bpmn" importType="{BPMN}"/>"#);
    let pools = format!(r#"{POOL}<participant id="Supplier" processRef="r:Sale"/>"#);
    let xml = |flows: &str| {
        model(&pools, flows)
            .replace(
                "targetNamespace=",
                r#"xmlns:r="urn:remote" targetNamespace="#,
            )
            .replace("<message id=", &format!("{header}<message id="))
    };
    let before = xml("");
    let old = Bundle::new(&before, &sources).unwrap();
    let validate_import = |content: &str| {
        let current = Bundle::new(content, &sources).unwrap();
        let root = current.roots().next().unwrap();
        let previous = old.roots().next().unwrap();
        validate(root, "Delivery", previous, Some(&current), Some(&old))
    };
    let valid = flow("A", "Shop", "r:Catch");
    validate_import(&xml(&valid)).unwrap();
    assert!(validate_import(&xml(&flow("A", "Supplier", "r:Catch"))).is_err());
    assert!(validate_import(&xml(&flow("A", "Shop", "r:Unknown"))).is_err());
    assert!(validate_import(&xml(&(valid + &flow("B", "Outside", "r:Catch")))).is_err());
}
