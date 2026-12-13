//! Project saved BPMN collaborations and apply scoped edits without executing the model.
use std::{collections::HashSet, sync::LazyLock};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use roxmltree::{Document, Node};
use serde_json::{Value, json};

use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};

mod changes;
mod conversation;
mod edit;
mod flows;
mod removal;
mod schema;
use changes::{Changes, escape, ncname, qualified};

pub(super) async fn validate_xml(xml: &str, sources: Option<&Value>) -> Result<(), ApiError> {
    schema::validate(xml, sources).await.map(|_| ())
}

pub(super) fn edit_routes() -> Router<AppState> {
    Router::new().route(
        "/api/processes/internal/definitions/{code}/collaborations/{identity}",
        axum::routing::patch(edit::save),
    )
}

const BPMN: &str = "http://www.omg.org/spec/BPMN/20100524/MODEL";
const ID_NAMESPACES: &[&str] = &[
    BPMN,
    "http://www.omg.org/spec/BPMN/20100524/DI",
    "http://www.omg.org/spec/DD/20100524/DC",
    "http://www.omg.org/spec/DD/20100524/DI",
    "https://galaris.ai/bpmn/v1",
];

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/processes/internal/definitions/{code}/collaborations",
        get(read),
    )
}

async fn read(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(code): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (mut tx, id) = super::definition_history::snapshot(&state, &actor, &headers, &code).await?;
    let (xml, revision): (String, i32) =
        sqlx::query_as("SELECT bpmn_xml, revision FROM public.process_definitions WHERE id=$1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    catalogue(&xml, revision).map(Json)
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
}

fn catalogue(xml: &str, revision: i32) -> Result<Value, ApiError> {
    static DECLARATION: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?i)<!\s*(DOCTYPE|ENTITY)").unwrap());
    if xml.len() > 2_000_000 || DECLARATION.is_match(xml) {
        return Err(invalid(
            "BPMN exceeds the XML limit or contains forbidden entities",
        ));
    }
    let doc = Document::parse(xml).map_err(|_| invalid("Invalid BPMN XML"))?;
    let root = doc.root_element();
    if !root.has_tag_name((BPMN, "definitions")) {
        return Err(invalid("BPMN definitions namespace is required"));
    }
    let mut ids = HashSet::new();
    for node in root.descendants().filter(Node::is_element) {
        if node
            .tag_name()
            .namespace()
            .is_some_and(|ns| ID_NAMESPACES.contains(&ns))
            && let Some(id) = node.attribute("id")
            && !ids.insert(id)
        {
            return Err(invalid("BPMN XML identifiers must be globally unique"));
        }
    }
    let named = |n: Node<'_, '_>| json!({"id": n.attribute("id").unwrap_or_default(), "name": n.attribute("name")});
    let collaborations = children(root, &["collaboration", "globalConversation"])
        .map(collaboration)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({
        "revision":revision,
        "processes": children(root, &["process"]).map(named).collect::<Vec<_>>(),
        "messages": children(root, &["message"]).map(named).collect::<Vec<_>>(),
        "collaborations":collaborations,
        "correlation":correlation(root),
    }))
}

fn children<'a, 'input: 'a>(
    node: Node<'a, 'input>,
    tags: &'static [&'static str],
) -> impl Iterator<Item = Node<'a, 'input>> {
    node.children().filter(move |n| {
        n.tag_name().namespace() == Some(BPMN) && tags.contains(&n.tag_name().name())
    })
}

fn text(node: Node<'_, '_>) -> String {
    node.children()
        .filter(Node::is_text)
        .filter_map(|n| n.text())
        .collect()
}

fn conversations(parent: Node<'_, '_>, depth: usize) -> Result<Vec<Value>, ApiError> {
    let mut result = Vec::new();
    for node in children(
        parent,
        &["conversation", "subConversation", "callConversation"],
    ) {
        // Keep both projection and subsequent JSON serialization within a bounded stack.
        if depth >= 128 {
            return Err(invalid("BPMN conversation nesting exceeds the limit"));
        }
        let associations = children(node, &["participantAssociation"])
            .map(|a| {
                let first = |tag| {
                    children(a, tag)
                        .next()
                        .map(|n| text(n).trim().to_owned())
                        .unwrap_or_default()
                };
                json!({
                    "id":a.attribute("id"),
                    "inner_participant_ref":first(&["innerParticipantRef"]),
                    "outer_participant_ref":first(&["outerParticipantRef"]),
                })
            })
            .collect::<Vec<_>>();
        let refs = |tags| {
            children(node, tags)
                .map(|n| text(n).trim().to_owned())
                .collect::<Vec<_>>()
        };
        let mut item = json!({
            "kind":node.tag_name().name(),
            "id":node.attribute("id"),
            "name":node.attribute("name"),
            "participant_refs":refs(&["participantRef"]),
            "message_flow_refs":refs(&["messageFlowRef"]),
            "correlation_key_ids":children(node,&["correlationKey"]).map(|n| n.attribute("id")).collect::<Vec<_>>(),
            "called_collaboration_ref":node.attribute("calledCollaborationRef"),
            "participant_associations":associations,
        });
        item["children"] = Value::Array(conversations(node, depth + 1)?);
        result.push(item);
    }
    Ok(result)
}

fn collaboration(node: Node<'_, '_>) -> Result<Value, ApiError> {
    let participants = children(node, &["participant"])
        .map(|n| {
            json!({
                "id":n.attribute("id").unwrap_or_default(),
                "name":n.attribute("name"),
                "process_ref":n.attribute("processRef"),
            })
        })
        .collect::<Vec<_>>();
    let flows = children(node, &["messageFlow"])
        .map(|n| {
            json!({
                "id":n.attribute("id").unwrap_or_default(),
                "name":n.attribute("name"),
                "source_ref":n.attribute("sourceRef").unwrap_or_default(),
                "target_ref":n.attribute("targetRef").unwrap_or_default(),
                "message_ref":n.attribute("messageRef"),
            })
        })
        .collect::<Vec<_>>();
    let links = children(node, &["conversationLink"])
        .map(|n| {
            json!({
                "id":n.attribute("id"),
                "name":n.attribute("name"),
                "source_ref":n.attribute("sourceRef").unwrap_or_default(),
                "target_ref":n.attribute("targetRef").unwrap_or_default(),
            })
        })
        .collect::<Vec<_>>();
    let associations = children(node, &["conversationAssociation"]).map(|n| json!({
        "id":n.attribute("id"),
        "inner_conversation_node_ref":n.attribute("innerConversationNodeRef").unwrap_or_default(),
        "outer_conversation_node_ref":n.attribute("outerConversationNodeRef").unwrap_or_default(),
    })).collect::<Vec<_>>();
    Ok(json!({
        "id":node.attribute("id").unwrap_or_default(),
        "kind":node.tag_name().name(),
        "name":node.attribute("name"),
        "participants":participants,
        "message_flows":flows,
        "conversation_nodes":conversations(node, 0)?,
        "conversation_links":links,
        "conversation_associations":associations,
    }))
}

fn reference(node: Node<'_, '_>, raw: &str, fallback: Option<&str>) -> Value {
    let (id, namespace) = match raw.trim().rsplit_once(':') {
        Some((prefix, id)) => match node.lookup_namespace_uri(Some(prefix)) {
            Some(ns) => (id, Some(ns)),
            None => ("", None),
        },
        None => (raw.trim(), fallback),
    };
    json!({"id":id, "namespace":namespace})
}

fn correlation(root: Node<'_, '_>) -> Value {
    let namespace = root.attribute("targetNamespace");
    let language = root
        .attribute("expressionLanguage")
        .filter(|s| !s.is_empty())
        .unwrap_or("http://www.w3.org/1999/XPath");
    let expression =
        |element: Node<'_, '_>, tags| {
            children(element, tags).next().map(|n| json!({
            "text":text(n),
            "language":n.attribute("language").filter(|s| !s.is_empty()).unwrap_or(language),
        }))
        };
    let properties = children(root, &["correlationProperty"]).map(|property| {
        let retrievals = children(property, &["correlationPropertyRetrievalExpression"]).map(|n| json!({
            "message_ref": reference(n, n.attribute("messageRef").unwrap_or_default(), namespace),
            "message_path": expression(n, &["messagePath"]),
        })).collect::<Vec<_>>();
        json!({
            "id":property.attribute("id"),
            "name":property.attribute("name"),
            "type_ref":property.attribute("type").filter(|s| !s.is_empty()).map(|s| reference(property, s, None)),
            "retrievals":retrievals,
        })
    }).collect::<Vec<_>>();
    let keys = root
        .descendants()
        .filter(|n| n.has_tag_name((BPMN, "correlationKey")))
        .map(|key| {
            let refs = children(key, &["correlationPropertyRef"])
                .map(|n| reference(n, &text(n), namespace))
                .collect::<Vec<_>>();
            json!({
                "id":key.attribute("id"),
                "name":key.attribute("name"),
                "owner_ref":key.parent().and_then(|n| n.attribute("id")),
                "property_refs":refs,
            })
        })
        .collect::<Vec<_>>();
    let mut subscriptions = Vec::new();
    for process in children(root, &["process"]) {
        for sub in children(process, &["correlationSubscription"]) {
            let bindings = children(sub, &["correlationPropertyBinding"]).map(|n| json!({
                "property_ref":reference(n, n.attribute("correlationPropertyRef").unwrap_or_default(), namespace),
                "data_path":expression(n, &["dataPath"]),
            })).collect::<Vec<_>>();
            subscriptions.push(json!({
                "id":sub.attribute("id"),
                "process_ref":process.attribute("id"),
                "key_ref":reference(sub, sub.attribute("correlationKeyRef").unwrap_or_default(), namespace),
                "bindings":bindings,
            }));
        }
    }
    json!({"keys":keys,"properties":properties,"subscriptions":subscriptions})
}

#[cfg(test)]
pub(super) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    sharing_url: &str,
    owner: &str,
    outsider: &str,
    editor_id: i32,
    code: &str,
) {
    let url = sharing_url.replace("/sharing", "/collaborations");
    edit::tests::verify(pool, client, &url, code, owner, outsider, editor_id).await;
    // A structured edit can leave references to imported processes. The
    // catalogue exposes the saved QNames, without expanding the remote model.
    let xml = format!(
        r#"<definitions xmlns="{BPMN}" xmlns:lab="urn:synthetic:lab" targetNamespace="urn:synthetic:intake">
        <import namespace="urn:synthetic:lab" location="lab.bpmn" importType="{BPMN}"/>
        <message id="Request"/>
        <process id="Encounter"/><collaboration id="Registration" name="Intake &amp; analysis">
        <participant id="Desk" processRef="Encounter"/>
        <participant id="Lab" name="Laboratory" processRef="lab:Analysis"/>
        <messageFlow id="Transfer" sourceRef="Desk" targetRef="Lab" messageRef="Request"/>
        </collaboration></definitions>"#
    );
    sqlx::query("UPDATE public.process_definitions SET bpmn_xml=$2 WHERE code=$1")
        .bind(code)
        .bind(xml)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        client
            .get(&url)
            .bearer_auth(outsider)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let doc = client
        .get(&url)
        .bearer_auth(owner)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(doc["revision"], 1);
    assert_eq!(doc["processes"], json!([{"id":"Encounter", "name":null}]));
    let exchange = &doc["collaborations"][0];
    assert_eq!(exchange["name"], "Intake & analysis");
    assert_eq!(
        exchange["participants"],
        json!([
            {"id":"Desk", "name":null, "process_ref":"Encounter"},
            {"id":"Lab", "name":"Laboratory", "process_ref":"lab:Analysis"}
        ])
    );
    assert_eq!(
        exchange["message_flows"],
        json!([{
            "id":"Transfer", "name":null, "source_ref":"Desk", "target_ref":"Lab", "message_ref":"Request"
        }])
    );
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
