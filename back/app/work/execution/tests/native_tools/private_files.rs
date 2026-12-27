use super::*;

pub(super) async fn exercise(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    context: &Context,
    role: i32,
    account: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut tx = tx.begin().await?;
    let root = crate::core::storage::configured_file_root()
        .filter(|root| root.starts_with(std::env::temp_dir()))
        .expect("isolated file store");
    std::fs::create_dir_all(&root)?;
    // DbAdmin can already have assigned an identity to this disposable store.
    let store: Uuid = sqlx::query_scalar(
        "INSERT INTO file_stores(id,code) VALUES(gen_random_uuid(),'disk')
         ON CONFLICT(code) DO UPDATE SET code=excluded.code RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    std::fs::write(root.join(".store-uuid"), store.to_string())?;
    sqlx::query("INSERT INTO role_privileges(role_id,privilege_id) SELECT $1,id FROM privileges WHERE code='FILE_EDIT'")
        .bind(role).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO connection_function_state(connection_id,function_name,enabled,state) VALUES($1,'file_create',true,'enabled')")
        .bind(account).execute(&mut *tx).await?;
    let tools = catalogue(&mut tx, context).await?;
    let call = |name: &str, args: Value| {
        let def = tools.iter().find(|d| d.name == name).expect(name);
        (
            &def.binding,
            EffectCall {
                turn_id: Uuid::new_v4(),
                operation_id: Uuid::new_v4(),
                tool_call_id: name.into(),
                tool_name: name.into(),
                policy: def.policy,
                arguments: args.as_object().unwrap().clone(),
            },
        )
    };
    let (binding, create) = call(
        "file_create",
        json!({"path":"file://","name":"Flint.txt","content":"Tuesday archive"}),
    );
    let Outcome::Completed(created) = invoke(&mut tx, context, binding, &create).await? else {
        panic!("private creation failed")
    };
    verify_receipt(&mut tx, context, binding, &create, &created).await?;
    let result: Value = serde_json::from_str(created.as_str().unwrap())?;
    let uri = result["uri"].as_str().unwrap();
    assert!(uri.starts_with("file://"));
    let mut reads = Vec::new();
    for (name, args, expected) in [
        ("file_schemes", json!({}), "file://"),
        ("file_list", json!({"uri":"file://"}), uri),
        (
            "file_search",
            json!({"uri":"file://","query":"FLINT","mode":"name"}),
            uri,
        ),
        (
            "file_search",
            json!({"uri":uri,"query":"Tuesday","mode":"text"}),
            "Tuesday",
        ),
        ("file_read", json!({"uri":uri}), "Tuesday archive"),
    ] {
        let (def, read) = call(name, args);
        let Outcome::Completed(value) = invoke(&mut tx, context, def, &read).await? else {
            panic!("{name} failed without Document access")
        };
        assert!(value.as_str().unwrap().contains(expected), "{value}");
        verify_receipt(&mut tx, context, def, &read, &value).await?;
        reads.push((def, read, value));
    }
    // A private revision is a new immutable URI. Discovery before writing
    // remains verifiable, including a search matching both versions.
    let (writer, second) = call(
        "file_create",
        json!({"path":"file://","name":"Flint.txt","content":"Thursday archive"}),
    );
    let Outcome::Completed(copy) = invoke(&mut tx, context, writer, &second).await? else {
        panic!("second private creation failed")
    };
    assert_ne!(
        serde_json::from_str::<Value>(copy.as_str().unwrap())?["uri"],
        uri
    );
    for (def, read, value) in &reads {
        verify_receipt(&mut tx, context, def, read, value).await?;
    }
    // Multibyte names must not force an early page boundary below max_entries.
    let agent: i32 = sqlx::query_scalar("SELECT agent_id FROM connections WHERE id=$1")
        .bind(account)
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("WITH sample AS (SELECT gen_random_uuid() id, repeat('🌱',180)||i AS label FROM generate_series(1,105) i),
        records AS (INSERT INTO files(id,name,original_name,media_type,size_bytes,sha256,backend,storage_key)
        SELECT id,label,label,'text/plain',1,repeat('a',64),'disk',left(id::text,2)||'/'||substr(id::text,3,2)||'/'||id FROM sample RETURNING id)
        INSERT INTO file_owners(id,file_id,agent_id) SELECT gen_random_uuid(),id,$1 FROM records")
        .bind(agent).execute(&mut *tx).await?;
    let mut seen = std::collections::BTreeSet::new();
    let mut cursor = String::new();
    loop {
        let (def, read) = call(
            "file_list",
            json!({"uri":"file://","max_entries":100,"cursor":cursor}),
        );
        let Outcome::Completed(value) = invoke(&mut tx, context, def, &read).await? else {
            panic!("listing failed")
        };
        if cursor.is_empty() {
            assert!(value.as_str().unwrap().len() > 41_000);
        }
        let page: Value = serde_json::from_str(value.as_str().unwrap())?;
        let entries = page["entries"].as_array().unwrap();
        assert_eq!(entries.len(), if cursor.is_empty() { 100 } else { 7 });
        for entry in entries {
            assert!(seen.insert(entry["uri"].as_str().unwrap().to_owned()));
        }
        verify_receipt(&mut tx, context, def, &read, &value).await?;
        if page["truncated"] == false {
            break;
        }
        cursor = page["next_cursor"].as_str().unwrap().to_owned();
    }
    assert_eq!(seen.len(), 107);
    sqlx::query("DELETE FROM role_privileges WHERE role_id=$1 AND privilege_id IN (SELECT id FROM privileges WHERE code='FILE_EDIT')")
        .bind(role).execute(&mut *tx).await?;
    assert!(
        verify_receipt(&mut tx, context, binding, &create, &created)
            .await
            .is_err()
    );
    for (def, read, value) in reads {
        assert!(
            verify_receipt(&mut tx, context, def, &read, &value)
                .await
                .is_err(),
            "{} remained visible without the file grant", read.tool_name
        );
    }
    tx.rollback().await?;
    Ok(())
}
