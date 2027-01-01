use super::*;
use crate::app::mcp::native;

#[tokio::test]
#[ignore = "requires the synchronized disposable Rust integration database"]
async fn postgres_work_external_mcp_catalogue() -> Result<(), Box<dyn std::error::Error>> {
    let settings = Settings::from_env()?;
    assert_eq!(settings.app_env, "test");
    assert_eq!(settings.database.name, "rust_test");
    let pool = database::pool(&settings.database);
    let key = Encryption::from_master_key(Some("synthetic services work key for testing"), false)?;
    for driver in [WorkDriver::Internal, WorkDriver::ClaudeEmbedded] {
        let mut tx = pool.begin().await?;
        let (claim, lease_token) = seed_work(&mut tx, driver).await?;
        let agent = claim.agent_id;
        let ctx = Context::Work { claim, lease_token };
        without_inherited_skills(&mut tx, &ctx, agent).await?;
        let account: i32 = sqlx::query_scalar(
            "WITH service AS (
                INSERT INTO services(code,label,description,connection_schema,mcp_config,can_disable)
                VALUES('observatory','Observatory','','{}',$1,true) RETURNING id
             ) INSERT INTO connections(agent_id,service_id,active)
             SELECT $2,id,true FROM service RETURNING id",
        )
        .bind(json!({"type":"http","url":"http://127.0.0.1:8080/rpc"}))
        .bind(agent)
        .fetch_one(&mut *tx).await?;
        let tools = if driver == WorkDriver::ClaudeEmbedded {
            native::console::work::Grant::resolve(&mut tx, &ctx, &key).await?.1
        } else {
            native::execution_catalogue(None, &mut tx, &ctx, Some(&key)).await?
        };
        for name in ["mcp_list_tools", "mcp_call_tool"] {
            let tool = tools.iter().find(|t| t.name == name).expect("connected MCP tool");
            assert!(tool.description.contains("observatory"));
            let args = if name == "mcp_list_tools" {
                json!({"service_code":"observatory"})
            } else {
                json!({"service_code":"observatory","name":"observatory_visible","arguments":{}})
            };
            let call = EffectCall {
                operation_id: Uuid::new_v4(),
                turn_id: Uuid::new_v4(),
                tool_call_id: name.into(),
                tool_name: name.into(),
                policy: tool.policy,
                arguments: args.as_object().unwrap().clone(),
            };
            let mut binding = tool.binding.clone();
            native::probe::bind_mcp(&mut tx, &ctx, Some(&key), &mut binding, &call).await?;
            assert!(!binding.requires_approval());
            let plan = native::probe::Probe::admit(&mut tx, &ctx, &binding, &call, &key).await?;
            assert_eq!(plan.external_effect(), name == "mcp_call_tool");
            if name == "mcp_call_tool" {
                sqlx::query("INSERT INTO connection_function_state(connection_id,function_name,enabled,state)
                    VALUES($1,'visible',true,'ask')")
                    .bind(account).execute(&mut *tx).await?;
                assert!(native::probe::Probe::admit(&mut tx, &ctx, &binding, &call, &key).await.is_err());
                native::probe::bind_mcp(&mut tx, &ctx, Some(&key), &mut binding, &call).await?;
                assert!(binding.requires_approval());
                let Outcome::ApprovalRequired(ticket) =
                    native::invoke_with_approval(&mut tx, &ctx, &binding, &call, &key).await?
                else { panic!("missing MCP approval") };
                assert!(native::pending(&mut tx, ticket).await?);
                sqlx::query("UPDATE connection_function_state SET enabled=false,state='disabled'
                    WHERE connection_id=$1 AND function_name='visible'")
                    .bind(account).execute(&mut *tx).await?;
                assert!(native::probe::bind_mcp(&mut tx, &ctx, Some(&key), &mut binding, &call).await.is_err());
            }
        }
        sqlx::query("UPDATE connections SET active=false WHERE id=$1")
            .bind(account).execute(&mut *tx).await?;
        let tools = native::execution_catalogue(None, &mut tx, &ctx, Some(&key)).await?;
        assert!(!tools.iter().any(|t| t.description.contains("observatory")));
        tx.rollback().await?;
    }
    Ok(())
}
