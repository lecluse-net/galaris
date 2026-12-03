//! Committed facts only. Reading them does not renew or consume an approval.

use std::io::{BufRead, Write};

use galaris_database::{Settings, query_scalar};
use galaris_runtime_protocol::{receive, send};
use serde::Deserialize;
use serde_json::json;

const DISPATCH: &str = "
SELECT coalesce((
    SELECT CASE WHEN agent_id <> $3 OR tool_name <> $4 THEN 'conflicting'
                WHEN acknowledged THEN 'acknowledged' ELSE 'claimed' END
      FROM public.service_task_mcp_receipts
     WHERE task_id = $1::text::uuid AND operation_uuid = $2::text::uuid
), 'unclaimed')";

const AUTHORIZATION: &str = "
SELECT coalesce((
    SELECT CASE WHEN status IN ('pending', 'approved') AND expires_at <= clock_timestamp()
                THEN 'expired' ELSE status END
      FROM public.service_action_authorizations
     WHERE id = $1::text::uuid AND agent_id = $2
       AND context_key = $3
), 'invalidated')";

#[derive(Deserialize)]
struct Startup {
    database: Settings,
}

#[derive(Deserialize)]
#[serde(tag = "fact", rename_all = "snake_case")]
enum Request {
    Dispatch {
        task: String,
        operation: String,
        agent: i32,
        tool: String,
    },
    Authorization {
        task: String,
        request: String,
        agent: i32,
    },
    ConversationAuthorization {
        context: String,
        request: String,
        agent: i32,
    },
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let startup: Startup = serde_json::from_value(receive(input)?)
        .map_err(|_| "invalid Task effect evidence configuration")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "could not start Task effect evidence reader")?;
    let mut db = match runtime.block_on(
        startup
            .database
            .connect_read_only("galaris-task-effect-evidence"),
    ) {
        Ok(db) => db,
        Err(message) => {
            send(output, json!({"kind":"error","message":message}))?;
            return Ok(());
        }
    };
    send(output, json!({"kind":"ready"}))?;
    while !input
        .fill_buf()
        .map_err(|_| "could not read Task effect evidence request")?
        .is_empty()
    {
        let request: Request = serde_json::from_value(receive(input)?)
            .map_err(|_| "invalid Task effect evidence request")?;
        let result: Result<String, _> = match request {
            Request::Dispatch {
                task,
                operation,
                agent,
                tool,
            } => runtime.block_on(
                query_scalar(DISPATCH)
                    .bind(task)
                    .bind(operation)
                    .bind(agent)
                    .bind(tool)
                    .fetch_one(&mut db),
            ),
            Request::Authorization {
                task,
                request,
                agent,
            } => runtime.block_on(
                query_scalar(AUTHORIZATION)
                    .bind(request)
                    .bind(agent)
                    .bind(format!("task:{task}"))
                    .fetch_one(&mut db),
            ),
            Request::ConversationAuthorization {
                context,
                request,
                agent,
            } => runtime.block_on(
                query_scalar(AUTHORIZATION)
                    .bind(request)
                    .bind(agent)
                    .bind(context)
                    .fetch_one(&mut db),
            ),
        };
        match result {
            Ok(state) => send(output, json!({"kind":"evidence","state":state}))?,
            Err(error) => {
                send(
                    output,
                    json!({"kind":"error","message":startup.database.diagnostic(&error)}),
                )?;
                return Ok(());
            }
        }
    }
    Ok(())
}
