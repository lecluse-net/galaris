use super::*;

#[tokio::test]
#[ignore = "requires the isolated OpenSSH fixture"]
async fn official_ssh_standard_console_drains_both_streams_and_refuses_sessions() {
    let root = PathBuf::from(std::env::var("GALARIS_TEST_SFTP_FIXTURE").unwrap());
    let read = |file: &str| std::fs::read_to_string(root.join(file)).unwrap();
    let plan = |op, input| CommandPlan {
        account: BoundConsole::from_parameters(43, |name| {
            Ok(match name {
                "host" => Some("127.0.0.1".into()),
                "port" => Some(read("port").trim().into()),
                "username" => Some("fixture-code".into()),
                "private_key" => Some(read("client")),
                "private_key_passphrase" => Some("synthetic-secret".into()),
                "known_host_key" => Some(read("server.pub")),
                _ => None,
            })
        })
        .unwrap(),
        installation: None,
        work: Uuid::new_v4(),
        operation: Uuid::new_v4(),
        request: CommandRequest::parse(op, &input).unwrap(),
    };
    let token = CancellationToken::new();
    let marker = root.join("code-home/forbidden-marker");
    for (op, input, failure) in [
        (
            Operation::Start,
            json!({"command":"printf bad > forbidden-marker"}),
            "enhanced_console_required",
        ),
        (
            Operation::Exec,
            json!({"command":"printf bad > forbidden-marker","cwd":"missing"}),
            "cwd_unavailable",
        ),
        (
            Operation::Exec,
            json!({"command":"printf bad > forbidden-marker","cwd":"/"}),
            "cwd_unavailable",
        ),
    ] {
        let reply = plan(op, input).execute(&token).await.unwrap();
        assert_eq!(reply["failure_code"], failure);
    }
    assert!(!marker.exists());
    let result = plan(
        Operation::Exec,
        json!({
            "command": "head -c 2097152 /dev/zero | tr '\\0' e >&2; printf '%s' \"a'b\"; exit 9",
            "cwd": "projet d'atelier", "timeout_s":15,
        }),
    )
    .execute(&token)
    .await
    .unwrap();
    assert_eq!(result["cwd"], "projet d'atelier");
    assert_eq!(result["status"], "failed");
    assert_eq!(result["exit_code"], 9);
    assert_eq!(result["stdout"], "a'b");
    assert_eq!(result["stderr"], "e".repeat(32 * 1024));
    assert_eq!(result["stderr_truncated"], true);
    assert_eq!(result["stdout_truncated"], false);
    assert!(result["run_id"].is_null());
}

#[tokio::test]
#[ignore = "requires the account provisioned in the isolated Console administration journey"]
async fn embedded_ssh_console_preserves_command_identity() {
    assert_eq!(std::env::var("APP_ENV").as_deref(), Ok("test"));
    let pool =
        sqlx::PgPool::connect(&std::env::var("GALARIS_INFERENCE_TEST_DATABASE_URL").unwrap())
            .await
            .unwrap();
    let key = Encryption::from_master_key(
        Some(&std::env::var("ENCRYPTION_MASTER_KEY").unwrap()),
        false,
    )
    .unwrap();
    let (agent, connection): (i32, i32) = sqlx::query_as(
        "SELECT a.id,c.id FROM agents a JOIN connections c ON a.id=c.agent_id
        JOIN services s ON s.id=c.service_id WHERE current_database()='rust_test'
        AND a.code='console-fixture' AND s.code='console' AND c.active",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let work = Uuid::new_v4();
    let launch = Uuid::new_v4();
    let token = CancellationToken::new();
    let run = async |owner, operation, op, args| {
        let plan = {
            let mut db = pool.acquire().await.unwrap();
            CommandPlan::prepare(
                &mut db,
                &key,
                agent,
                connection,
                owner,
                operation,
                CommandRequest::parse(op, &args).unwrap(),
            )
            .await
            .unwrap()
        };
        assert!(plan.account.embedded());
        assert!(plan.installation.is_none());
        plan.execute(&token).await
    };
    let file = format!("echo-{launch}");
    let command =
        json!({"command": format!("printf x >> {file}; printf 'recorded'"), "timeout_s":8});
    for _ in 0..2 {
        let result = run(work, launch, Operation::Exec, command.clone())
            .await
            .unwrap();
        assert_eq!(result["run_id"], json!(launch));
        assert_eq!(result["status"], "completed");
        assert_eq!(result["stdout"], "recorded");
    }
    assert!(
        run(
            Uuid::new_v4(),
            Uuid::new_v4(),
            Operation::Poll,
            json!({"run_id":launch})
        )
        .await
        .is_err()
    );
    let observed = run(
        work,
        Uuid::new_v4(),
        Operation::Exec,
        json!({"command":format!("cat {file}")}),
    )
    .await
    .unwrap();
    assert_eq!(observed["stdout"], "x");
    let timed = run(
        work,
        Uuid::new_v4(),
        Operation::Exec,
        json!({"command":"sleep 30", "timeout_s":1}),
    )
    .await
    .unwrap();
    assert_eq!(timed["status"], "timed_out");
    let stopped = run(
        work,
        Uuid::new_v4(),
        Operation::Stop,
        json!({"run_id":timed["run_id"]}),
    )
    .await
    .unwrap();
    assert_eq!(stopped["status"], "cancelled");
}
