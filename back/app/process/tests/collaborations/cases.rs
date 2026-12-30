#[test]
fn deeply_nested_conversations_are_projected_without_recursing() {
    let xml = format!(
        r#"<definitions xmlns="{BPMN}"><collaboration id="exchange">{}<conversation id="inner"/>{}</collaboration></definitions>"#,
        "<subConversation>".repeat(3000),
        "</subConversation>".repeat(3000)
    );
    let bytes = serde_json::to_string(&projection(&xml, 7).unwrap()).unwrap();
    assert!(bytes.contains("\"id\":\"inner\""));
    assert_eq!(bytes.matches("\"children\":[").count(), 3001);
}

#[test]
fn nested_conversations_preserve_local_namespace_and_expression_context() {
    let xml = format!(
        r#"<definitions xmlns="{BPMN}" xmlns:p="urn:remote" targetNamespace="urn:local">
        <message id="Notice"/>
        <correlationProperty id="Number" type="p:Integer">
          <correlationPropertyRetrievalExpression messageRef="Notice">
            <messagePath> /data/id </messagePath>
          </correlationPropertyRetrievalExpression>
        </correlationProperty>
        <process id="Main"><correlationSubscription correlationKeyRef="Order"/></process>
        <globalConversation id="Operation">
          <subConversation id="Outer">
            <callConversation calledCollaborationRef="p:Dispatch" id="Inner">
              <participantRef> Desk </participantRef>
              <correlationKey id="Order">
                <correlationPropertyRef xmlns:p="urn:inner">p:Number</correlationPropertyRef>
              </correlationKey>
            </callConversation>
          </subConversation>
          <p:participant id="Desk"/>
        </globalConversation>
    </definitions>"#
    );
    let doc = catalogue(&xml, 3).unwrap();
    let exchange = &doc["collaborations"][0];
    assert_eq!(exchange["participants"], json!([]));
    let inner = &exchange["conversation_nodes"][0]["children"][0];
    assert_eq!(inner["participant_refs"], json!(["Desk"]));
    assert_eq!(inner["correlation_key_ids"], json!(["Order"]));
    assert_eq!(inner["called_collaboration_ref"], "p:Dispatch");
    let data = &doc["correlation"];
    assert_eq!(data["keys"][0]["owner_ref"], "Inner");
    assert_eq!(
        data["keys"][0]["property_refs"][0]["namespace"],
        "urn:inner"
    );
    assert_eq!(
        data["subscriptions"][0]["key_ref"]["namespace"],
        "urn:local"
    );
    let property = &data["properties"][0];
    assert_eq!(property["type_ref"]["namespace"], "urn:remote");
    assert_eq!(
        property["retrievals"][0]["message_path"],
        json!({
            "text":" /data/id ", "language":"http://www.w3.org/1999/XPath"
        })
    );
    assert!(catalogue(&xml.replace("id=\"Inner\"", "id=\"Outer\""), 4).is_err());
    assert!(catalogue(&format!("<!DOCTYPE definitions>{xml}"), 4).is_err());
}
