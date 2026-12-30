use super::*;

fn main_model() -> String {
    format!(
        r#"<definitions xmlns="{BPMN}" xmlns:r="urn:remote" xmlns:m="urn:messages" targetNamespace="urn:home">
        <import importType="{BPMN}" namespace="urn:remote" location="../remote/partner.bpmn"/>
        <collaboration id="Link">
            <participant id="Outside" processRef="r:Partner"/>
            <participant id="Local"/>
            <messageFlow id="Sent" sourceRef="Local" targetRef="r:Inbox" messageRef="m:Receipt"/>
        </collaboration>
    </definitions>"#
    )
}

fn sources() -> Value {
    let partner = format!(
        r#"<definitions xmlns="{BPMN}" targetNamespace="urn:remote">
        <import importType="{BPMN}" namespace="urn:messages"/>
        <process id="Partner"><receiveTask id="Inbox"/></process>
    </definitions>"#
    );
    let messages = format!(
        r#"<definitions xmlns="{BPMN}" targetNamespace="urn:messages">
        <import importType="{BPMN}" namespace="urn:home" location="https://bpmn.invalid/home/main.bpmn"/>
        <message id="Receipt"/>
    </definitions>"#
    );
    json!({"location":"home/main.bpmn", "imports":{
        "remote/partner.bpmn": partner, "urn:messages": messages, "unused.bpmn":"ignored"
    }})
}

#[tokio::test]
async fn edited_model_checks_omg_schema_without_following_external_hints() {
    let xml = main_model().replace(
        "<definitions ",
        r#"<definitions
        xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
        xsi:schemaLocation="urn:home https://schema.invalid/model.xsd" "#,
    );
    assert!(validate(&xml, None).await.is_ok());
    let malformed = xml.replace("sourceRef=\"Local\"", "");
    assert!(document(&malformed, false).is_ok());
    assert!(validate(&malformed, None).await.is_err());
    let dtd = format!("<!DOCTYPE definitions SYSTEM 'https://schema.invalid/model.dtd'>{xml}");
    assert!(document(&dtd, false).is_err());
    assert!(document(&" ".repeat(2_000_001), false).is_err());
}

#[tokio::test]
async fn saved_sources_preserve_reachable_cycles_and_resolve_transitive_symbols() {
    let xml = main_model();
    let mut files = sources();
    let bundle = validate(&xml, Some(&files)).await.unwrap().unwrap();
    assert_eq!(bundle.roots().count(), 3);
    let root = bundle.roots().next().unwrap();
    let node = bundle.resolve(root, "r:Inbox").unwrap().unwrap();
    assert!(node.has_tag_name((BPMN, "receiveTask")));
    assert!(bundle.resolve(root, "Inbox").unwrap().is_none());
    assert!(bundle.resolve(root, "unknown:Inbox").unwrap().is_none());
    let saved = bundle.sources();
    files["imports"]
        .as_object_mut()
        .unwrap()
        .remove("unused.bpmn");
    assert_eq!(saved, files);
    let wrong = xml.replace("m:Receipt", "r:Partner");
    assert!(validate(&wrong, Some(&files)).await.is_err());
}

#[test]
fn import_lookup_rejects_missing_mismatched_duplicate_and_ambiguous_documents() {
    let xml = main_model();
    let files = sources();
    for target in [
        "missing.bpmn",
        "../remote/partner.bpmn#section",
        "https://source.invalid/model.bpmn",
    ] {
        assert!(Bundle::new(&xml.replace("../remote/partner.bpmn", target), &files).is_err());
    }
    assert!(Bundle::new(&xml.replace("urn:remote", "urn:other"), &files).is_err());
    let mut duplicate = sources();
    duplicate["imports"]["other/../remote/partner.bpmn"] = json!("ignored");
    assert!(Bundle::new(&xml, &duplicate).is_err());
    let mut ambiguous = sources();
    ambiguous["imports"]["second.bpmn"] = ambiguous["imports"]["remote/partner.bpmn"].clone();
    let xml = xml.replace("<collaboration", &format!(
        r#"<import importType="{BPMN}" namespace="urn:remote" location="../second.bpmn"/><collaboration"#
    ));
    let bundle = Bundle::new(&xml, &ambiguous).unwrap();
    assert!(bundle.validate_references().is_err());
}
