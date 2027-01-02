use super::*;

#[test]
fn command_arguments_follow_the_request_without_arbitrary_cutoffs() {
    let path = "dir\\".repeat(1_100);
    let command = format!("echo {}", "a".repeat(32_769));
    let input = json!({"command":command, "cwd":path, "timeout_s":86400.5});
    let CommandRequest::Launch {
        command: actual,
        cwd,
        timeout,
        ..
    } = CommandRequest::parse(Operation::Exec, &input).unwrap()
    else {
        panic!("Expected a launch");
    };
    assert_eq!(actual, command);
    assert_eq!(cwd, path.replace('\\', "/"));
    assert_eq!(timeout, Some(Duration::from_millis(86_400_500)));
    let input = json!({"command":"true", "cwd":"", "timeout_s":0.5});
    assert!(matches!(
        CommandRequest::parse(Operation::Exec, &input),
        Ok(CommandRequest::Launch { cwd, timeout, .. })
            if cwd == "." && timeout == Some(Duration::from_millis(500))
    ));
    for input in [
        json!({"command":"echo\0x"}),
        json!({"command":"true","cwd":"dir\\..\\outside"}),
    ] {
        assert!(matches!(CommandRequest::parse(Operation::Start, &input), Err(CommandError::InvalidArguments)));
    }
    let id = Uuid::nil().urn().to_string();
    for data in [String::new(), "a\0b".repeat(20_000)] {
        let input = json!({"run_id":id,"data":data});
        assert!(matches!(
            CommandRequest::parse(Operation::Write, &input),
            Ok(CommandRequest::Write { run, data: bytes }) if run.is_nil() && bytes == data
        ));
    }
    for (cursor, expected) in [(json!(-1), 0), (json!(1.0e24), u64::MAX)] {
        let input = json!({"run_id":id,"cursor":cursor});
        assert!(matches!(
            CommandRequest::parse(Operation::Poll, &input),
            Ok(CommandRequest::Poll { cursor, .. }) if cursor == expected
        ));
    }
    let input = json!({"run_id":"unknown","cursor":0});
    assert!(CommandRequest::parse(Operation::Poll, &input).is_err());
}

#[test]
fn receipts_preserve_output_and_enforce_identity_and_directory() {
    let run = Uuid::new_v4();
    let home = Path::new("/home/test");
    let mut reply = json!({
        "run_id":run, "status":"completed", "exit_code":null, "cursor":0,
        "duration_ms":0, "cwd":"/home/test/folder",
        "stdout":"x".repeat(600_000), "stderr":"y".repeat(100_000),
        "stdout_truncated":false, "stderr_truncated":false
    });
    let parse = |value: &Value, id| decode_reply(&serde_json::to_vec(value).unwrap(), id, home);
    let completed = parse(&reply, run).unwrap();
    assert_eq!(completed["stdout"], reply["stdout"]);
    assert_eq!(completed["stderr"], reply["stderr"]);
    assert_eq!(completed["cwd"], "folder");
    assert_eq!(completed["status"], "completed");
    assert!(parse(&reply, Uuid::new_v4()).is_err());
    reply["exit_code"] = json!(1);
    assert_eq!(parse(&reply, run).unwrap()["status"], "failed");
    for path in ["/home/test-other", "../test", "dir\\..\\private"] {
        reply["cwd"] = json!(path);
        assert!(parse(&reply, run).is_err());
    }
}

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
    assert_eq!(result["stderr"], "e".repeat(2_097_152));
    assert_eq!(result["stderr_truncated"], false);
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
    let interactive = Uuid::new_v4();
    let input = "x\0".repeat(5_000);
    let started = run(
        work,
        interactive,
        Operation::Start,
        json!({"command":format!("head -c {} | wc -c", input.len())}),
    )
    .await
    .unwrap();
    assert_eq!(started["status"], "running");
    let mut response = run(
        work,
        Uuid::new_v4(),
        Operation::Write,
        json!({"run_id": interactive, "data":input}),
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while response["status"] == "running" {
            response = run(
                work,
                Uuid::new_v4(),
                Operation::Poll,
                json!({"run_id":interactive}),
            )
            .await
            .unwrap();
        }
    })
    .await
    .unwrap();
    assert_eq!(response["status"], "completed");
    assert_eq!(response["stdout"].as_str().unwrap().trim(), "10000");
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
