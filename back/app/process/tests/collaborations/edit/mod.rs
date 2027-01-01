use super::*;
#[cfg(galaris_server)]
use uuid::Uuid;

fn original() -> String {
    format!(
        r#"<b:definitions xmlns:b="{BPMN}" xmlns:tns="urn:desk" targetNamespace="urn:desk">
        <b:message id="Letter"/><b:process id="Desk"/>
        <!-- untouched -->
        <b:collaboration id="Delivery"><b:participant id="Sender" processRef="tns:Desk"/></b:collaboration>
    </b:definitions>"#
    )
}

fn patch() -> Value {
    json!({"expected_revision":1,"name":"Delivery & tracking",
        "participants":[{"id":"Sender","name":"Desk <A>"},{"id":"Receiver"}],
        "message_flows":[{"id":"Notice","source_ref":"Sender","target_ref":"Receiver","message_ref":"tns:Letter"}]})
}

#[test]
fn edits_preserve_namespaces_omitted_fields_and_unrelated_markup() {
    let xml = original();
    let result = update(&xml, "Delivery", &patch()).unwrap();
    assert!(result.contains("<!-- untouched -->"));
    assert_eq!(update(&result, "Delivery", &patch()).unwrap(), result);
    let response = catalogue(&result, 2).unwrap();
    let delivery = &response["collaborations"][0];
    assert_eq!(
        delivery["participants"][0],
        json!({"id":"Sender","name":"Desk <A>","process_ref":"tns:Desk"})
    );
    assert_eq!(delivery["message_flows"][0]["message_ref"], "tns:Letter");
    let cleared = update(
        &result,
        "Delivery",
        &json!({"participants":[{"id":"Sender","name":null}]}),
    )
    .unwrap();
    assert!(
        catalogue(&cleared, 3).unwrap()["collaborations"][0]["participants"][0]["name"].is_null()
    );
    let created = update(
        &xml,
        "Réception",
        &json!({"participants":[{"id":"A"},{"id":"B"}],
        "message_flows":[{"id":"Flow","source_ref":"A","target_ref":"B"}]}),
    )
    .unwrap();
    assert_eq!(
        catalogue(&created, 2).unwrap()["collaborations"][1]["participants"][1]["id"],
        "B"
    );
    assert!(update(&xml, "Desk", &patch()).is_err());
    assert!(update(&xml, "bad:id", &patch()).is_err());
}

#[test]
fn retargeting_detaches_only_the_changed_end_of_a_diagram_edge() {
    let xml = update(&original(), "Delivery", &patch()).unwrap().replace(
        "</b:definitions>",
        &format!(
            r#"<di:BPMNDiagram xmlns:di="{DI}"><di:BPMNPlane bpmnElement="Delivery">
        <di:BPMNEdge bpmnElement="tns:Notice" sourceElement="First" targetElement="Last"/>
        </di:BPMNPlane></di:BPMNDiagram></b:definitions>"#
        ),
    );
    let result = update(
        &xml,
        "Delivery",
        &json!({
            "participants":[{"id":"Other"}],
            "message_flows":[{"id":"Notice","source_ref":"tns:Sender","target_ref":"Other"}]
        }),
    )
    .unwrap();
    let doc = parse(&result).unwrap();
    let edge = doc
        .descendants()
        .find(|n| n.has_tag_name((DI, "BPMNEdge")))
        .unwrap();
    assert_eq!(edge.attribute("sourceElement"), Some("First"));
    assert!(!edge.has_attribute("targetElement"));
}

#[test]
fn unresolved_imports_cannot_supply_a_new_message_endpoint() {
    let xml=original().replace("<b:message ",&format!(r#"<b:import namespace="urn:remote" importType="{BPMN}" location="remote.bpmn"/><b:message "#))
        .replace("xmlns:tns=",r#"xmlns:r="urn:remote" xmlns:tns="#);
    let mut edit = patch();
    edit["participants"][1]["process_ref"] = json!("r:Desk");
    let before = parse(&xml).unwrap();
    let result = update(&xml, "Delivery", &edit).unwrap();
    check_references(
        parse(&result).unwrap().root_element(),
        before.root_element(),
        "Delivery",
    )
    .unwrap();
    edit["message_flows"][0]["target_ref"] = json!("r:Receive");
    let rejected = update(&xml, "Delivery", &edit).unwrap();
    assert!(
        check_references(
            parse(&rejected).unwrap().root_element(),
            before.root_element(),
            "Delivery"
        )
        .is_err()
    );
}

#[test]
fn malformed_edits_and_repeated_targets_are_rejected() {
    for edit in [
        json!({"expected_revision":0}),
        json!({"expected_revision":1,"remove_participants":["Sender"],"participants":[{"id":"Sender"}]}),
        json!({"expected_revision":1,"message_flows":[{"id":"Notice","source_ref":"Sender"}]}),
        json!({"expected_revision":1,"participants":[{"id":"Sender","processRef":"Desk"}]}),
        json!({"expected_revision":1,"unknown":true}),
    ] {
        assert!(request(&edit).is_err(), "{edit}");
    }
}

#[cfg(galaris_server)]
pub(in crate::app::process::collaborations) async fn verify(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    base: &str,
    code: &str,
    owner: &str,
    editor: &str,
    editor_id: i32,
) {
    let share = Uuid::new_v4();
    let target = format!("collaboration-{share}");
    let xml = original();
    let id:i32=sqlx::query_scalar(
        "WITH config AS (INSERT INTO share_configs(id,resource_kind) VALUES($1,'process') RETURNING id)
         INSERT INTO process_definitions(service_id,engine_process_id,label,code,bpmn_xml,owner_user_id,share_id,share_kind)
         SELECT d.service_id,$2,'Synthetic Delivery',$2,$3,d.owner_user_id,config.id,'process'
         FROM process_definitions d CROSS JOIN config WHERE d.code=$4 RETURNING id"
    ).bind(share).bind(&target).bind(&xml).bind(code).fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO process_definition_revisions(id,process_id,revision,bpmn_xml) VALUES(gen_random_uuid(),$1,1,$2)")
        .bind(id).bind(&xml).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO share_grants(id,share_id,user_id,can_write) VALUES(gen_random_uuid(),$1,$2,false)")
        .bind(share).bind(editor_id).execute(pool).await.unwrap();
    let url = base.replace(code, &target);
    let send = |token: &str, input: Value| {
        client
            .patch(format!("{url}/Delivery"))
            .bearer_auth(token)
            .json(&input)
            .send()
    };
    assert_eq!(
        send(editor, patch()).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE share_grants SET can_write=true WHERE share_id=$1")
        .bind(share)
        .execute(pool)
        .await
        .unwrap();
    let (a, b) = tokio::join!(send(editor, patch()), send(editor, patch()));
    let mut statuses = [a.unwrap().status(), b.unwrap().status()];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT]);
    let mut replay = patch();
    replay["expected_revision"] = json!(2);
    let response = send(owner, replay)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(response["revision"], 2);
    let removal = json!({"expected_revision":2,"remove_participants":["Receiver"]});
    assert_eq!(
        send(owner, removal).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let view = client
        .get(&url)
        .bearer_auth(editor)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(view, response);
    let versions:(i32,i32,i64,bool)=sqlx::query_as(
        "SELECT revision,lock_version,(SELECT count(*) FROM process_definition_revisions WHERE process_id=d.id),
        d.bpmn_xml=(SELECT bpmn_xml FROM process_definition_revisions WHERE process_id=d.id AND revision=2)
        FROM process_definitions d WHERE id=$1"
    ).bind(id).fetch_one(pool).await.unwrap();
    assert_eq!(versions, (2, 2, 2, true));
}
