use super::*;
#[cfg(galaris_server)]
use crate::core::{database, settings::Settings};
#[cfg(galaris_server)]
use uuid::Uuid;

#[test]
fn process_directory_summary_omits_configuration_and_hidden_values() {
    let mut metadata = json!({});
    launch_schema(
        &mut metadata,
        &json!({
            "schema_version":"galaris.bpmn/v2",
            "variables":[{"name":"amount","type":"int","nullable":false,"default":{"value":"private-marker"}}],
            "nodes":[
                {"id":"in","kind":"start","inputs":["amount"]},
                {"id":"validate","kind":"human","title":"Review","inputs":["amount"],"outputs":[],
                    "config":{"actor":"reviewer","instructions":"private-marker"}},
                {"id":"out","kind":"end","outputs":["amount"]}],
            "actors":[{"id":"reviewer","kind":"human","name":"Reviewer"}]
        }),
    );
    assert_eq!(metadata["inputs"], json!(["amount"]));
    assert_eq!(metadata["outputs"], json!(["amount"]));
    assert_eq!(metadata["roles_to_assign"][0]["id"], "reviewer");
    assert_eq!(metadata["activities"][0]["title"], "Review");
    assert!(!metadata.to_string().contains("private-marker"));
}

#[cfg(galaris_server)]
#[tokio::test]
#[ignore = "requires synchronized disposable PostgreSQL"]
async fn postgres_process_directory_definitions_recheck_grants_and_assignment()
-> Result<(), Box<dyn std::error::Error>> {
    crate::subscribe_process_events();
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let mut tx = pool.begin().await?;
    let (owner, viewer, _, share) = runs::fixture(&mut tx).await?;
    let xml = r#"<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:private-marker">
       <process id="example" isExecutable="true">
        <startEvent id="start"/><endEvent id="end"/>
        <sequenceFlow id="link" sourceRef="start" targetRef="end"/>
       </process></definitions>"#;
    let code:String=sqlx::query_scalar(
        "UPDATE public.process_definitions SET bpmn_xml=$2,description='Token=private-marker',global_access=2
         WHERE share_id=$1 RETURNING code",
    ).bind(share).bind(xml).fetch_one(&mut *tx).await?;
    let granted = fetch(&mut tx, viewer, &code, true).await.unwrap();
    assert_eq!(
        granted["resource_uri"],
        format!("galaris://processes/{code}")
    );
    assert_eq!(granted["start_events"][0]["id"], "start");
    assert!(!granted.to_string().contains("private-marker"));
    let items = matching(&mut tx, viewer, &code, 0, 1).await.unwrap();
    assert_eq!(items[0]["native_code"], code);
    assert!(items[0].get("activities").is_none());
    sqlx::query("DELETE FROM public.share_grants WHERE share_id=$1")
        .bind(share)
        .execute(&mut *tx)
        .await?;
    assert_eq!(
        fetch(&mut tx, viewer, &code, true).await,
        Err(CapabilityError::Forbidden)
    );
    assert!(
        matching(&mut tx, viewer, &code, 0, 1)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(fetch(&mut tx, owner, &code, true).await.unwrap(), granted);

    let key = format!("external:50% {}", Uuid::new_v4());
    let inserted=sqlx::query(
        "WITH config AS (INSERT INTO public.share_configs(id,resource_kind)
             VALUES(gen_random_uuid(),'process') RETURNING id)
         INSERT INTO public.process_definitions(agent_id,service_id,engine_process_id,label,share_id,share_kind)
         SELECT $1,d.service_id,$2,'Synthetic workflow',config.id,'process'
         FROM public.process_definitions d,config WHERE d.share_id=$3"
    ).bind(owner).bind(&key).bind(share).execute(&mut *tx).await?;
    assert_eq!(inserted.rows_affected(), 1);
    assert_eq!(
        fetch(&mut tx, viewer, &key, false).await,
        Err(CapabilityError::Forbidden)
    );
    let external = fetch(&mut tx, owner, &key, false).await.unwrap();
    assert!(
        external["resource_uri"]
            .as_str()
            .unwrap()
            .starts_with("galaris://process/external:50%25%20")
    );
    assert_eq!(
        matching(&mut tx, owner, &key, 0, 1).await.unwrap(),
        vec![external]
    );
    tx.rollback().await?;
    Ok(())
}
