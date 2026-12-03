use super::*;
use serde_json::json;

const GUIDE: &str = "# Synthetic guide\nUse the fixture greenhouse records.";
const LAB: &str = "# Fixture reference\n\n## Records\nIndigo leaf.\n### Source\nTray two.\n## Later\nNot included.";
const LOAD: &str = "load_capability";
const READ: &str = "skill_galaris_lab_read_file";
const KNOWLEDGE: &str = "skill_galaris_knowledge_read_file";

fn journal() -> Journal {
    Journal::new(Binding {
        agent: 17,
        // The real binding is returned by Skill admission under a live Agent
        // scope. This fixture isolates the compact receipt/replay contract.
        witness: serde_json::from_value(json!({"packages":[]})).unwrap(),
    })
}

fn entries() -> [Manifest<'static>; 4] {
    [
        Manifest {
            id: "galaris",
            description: "Synthetic usage catalogue",
            eager: false,
        },
        Manifest {
            id: "galaris-knowledge",
            description: "Synthetic documentation index",
            eager: true,
        },
        Manifest {
            id: "galaris-lab",
            description: "Synthetic greenhouse methods",
            eager: false,
        },
        Manifest {
            id: "galaris-plugin-development",
            description: "Synthetic package reference",
            eager: false,
        },
    ]
}

fn resources(id: &str) -> Option<Vec<Resource<'static>>> {
    let catalogue = entries();
    let target = catalogue.iter().find(|entry| entry.id == id)?;
    let guide = if target.eager {
        "# Synthetic knowledge index"
    } else {
        GUIDE
    };
    let mut files = vec![Resource {
        path: "SKILL.md",
        text: guide,
        size: guide.len() as u64,
    }];
    if id == "galaris-lab" {
        files.push(Resource {
            path: "references/fictional.md",
            text: LAB,
            size: LAB.len() as u64,
        });
    }
    Some(files)
}

fn request(slot: u32, name: &str, arguments: Value) -> Request {
    Request {
        slot,
        ledger_id: format!("ledger-{slot}"),
        item_id: format!("item-{slot}"),
        call_id: format!("call-{slot}"),
        name: name.into(),
        arguments,
    }
}

fn prepare(
    replay: &mut Replay,
    journal: &Journal,
    base: &[Value],
    request: Request,
) -> Result<Effect, &'static str> {
    replay.prepare(journal.digest()?, base, request, resources)
}

fn names(tools: &[Value]) -> Vec<&str> {
    tools.iter().map(|tool| tool_name(tool).unwrap()).collect()
}

fn reopen(journal: &Journal) -> Replay {
    Replay::new(entries(), journal.records_before(None).unwrap(), resources).unwrap()
}

#[test]
fn scope_and_receipt_reopen_without_suppressing_another_domain() {
    let base_definition = json!({
        "name":"documentation_catalog",
        "description":"Use the live documented corpus.",
        "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
    });
    let base = [base_definition];
    let mut journal = journal();
    let mut replay = reopen(&journal);
    let tools = joined(&replay.projection, &base).unwrap();
    assert_eq!(&tools[..1], &base);
    assert_eq!(names(&tools), ["documentation_catalog", LOAD, KNOWLEDGE]);
    assert!(
        tools[1]["parameters"]["properties"]["id"]
            .get("enum")
            .is_none()
    );
    let start = replay.projection.instructions("Base profile.");
    assert!(start.starts_with("Base profile."));
    assert!(start.contains("# Synthetic knowledge index"));
    assert!(start.contains("- galaris-lab: Synthetic greenhouse methods"));
    assert!(!start.contains(GUIDE));

    let discovery = request(0, "documentation_catalog", json!({}));
    assert!(matches!(
        prepare(&mut replay, &journal, &base, discovery.clone()),
        Ok(Effect::Other(other)) if other == discovery
    ));

    let load = request(1, LOAD, json!({"id":"galaris-lab"}));
    let Effect::Skill(prepared) = prepare(&mut replay, &journal, &base, load.clone()).unwrap()
    else {
        panic!("the mounted lazy Skill has to be handled by the Skill owner");
    };
    assert!(!reopen(&journal).projection.instructions("").contains(GUIDE));
    journal.append(prepared).unwrap();

    let encoded = serde_json::to_string(&journal).unwrap();
    assert!(!encoded.contains(GUIDE));
    let mut journal: Journal = serde_json::from_str(&encoded).unwrap();
    assert_eq!(journal.requests().collect::<Vec<_>>(), vec![&load]);
    let mut replay = reopen(&journal);
    let receipt = replay.output(&load).unwrap();
    assert!(receipt.content.contains(GUIDE.split('\n').next().unwrap()));
    assert_eq!(receipt.model_content(), "{}");
    assert!(
        replay
            .projection
            .instructions("Base profile.")
            .contains(GUIDE)
    );
    let after = joined(&replay.projection, &base).unwrap();
    assert_eq!(&after[..1], &base);
    assert_eq!(
        names(&after),
        ["documentation_catalog", LOAD, KNOWLEDGE, READ]
    );
    assert!(after[3]["parameters"]["properties"].get("id").is_none());
    // Reconstruct the physical slot that requested load from its own prefix,
    // not the later catalogue that grants the Lab reader.
    let before_load = journal.records_before(Some(load.slot)).unwrap();
    let initial = Replay::new(entries(), before_load, resources).unwrap();
    assert_eq!(joined(&initial.projection, &base).unwrap(), tools);
    assert_eq!(initial.projection.instructions("Base profile."), start);
    assert!(initial.output(&load).is_none());
    assert_ne!(
        journal.digest_prefix(before_load).unwrap(),
        journal.digest().unwrap()
    );

    let read = request(
        2,
        READ,
        json!({
            "path":"references/fictional.md", "section":"Records"
        }),
    );
    let Effect::Skill(prepared) = prepare(&mut replay, &journal, &base, read.clone()).unwrap()
    else {
        panic!("the loaded Skill's mounted read must be handled locally");
    };
    journal.append(prepared).unwrap();
    let replay = reopen(&journal);
    let output = replay.output(&read).unwrap();
    assert!(output.success);
    assert_eq!(
        output.model_content(),
        "## Records\nIndigo leaf.\n### Source\nTray two.\n"
    );
    let mut altered = read;
    altered.call_id.push_str("-other");
    assert!(replay.output(&altered).is_none());
}

#[test]
fn scope_mismatch_collision_and_nonmounted_invocation_fail_closed() {
    let journal = journal();
    let mut replay = reopen(&journal);
    assert!(joined(&replay.projection, &[json!({"name":LOAD})]).is_err());
    assert!(
        joined(
            &replay.projection,
            &[json!({"name":"doc"}), json!({"name":"doc"})]
        )
        .is_err()
    );
    assert!(
        prepare(
            &mut replay,
            &journal,
            &[],
            request(0, "unmounted", json!({}))
        )
        .is_err()
    );
    let hidden = request(0, READ, json!({"path":"references/fictional.md"}));
    assert!(
        replay
            .prepare(journal.digest().unwrap(), &[], hidden, |_id| {
                panic!("a still-deferred Skill must not open a file")
            })
            .is_err()
    );
    assert!(joined(&replay.projection, &[json!({"name":READ})]).is_err());
}

#[test]
fn stale_writers_and_changed_receipts_cannot_be_replayed() {
    let mut journal = journal();
    let mut left = reopen(&journal);
    let mut right = reopen(&journal);
    let call = request(0, LOAD, json!({"id":"galaris-lab"}));
    let Effect::Skill(stale) = prepare(&mut left, &journal, &[], call.clone()).unwrap() else {
        unreachable!();
    };
    let Effect::Skill(current) = prepare(&mut right, &journal, &[], call.clone()).unwrap() else {
        unreachable!();
    };
    journal.append(current).unwrap();
    assert!(journal.append(stale).is_err());
    let mut replay = reopen(&journal);
    let mut duplicate = request(1, LOAD, json!({"id":"galaris"}));
    duplicate.call_id = call.call_id;
    assert!(prepare(&mut replay, &journal, &[], duplicate).is_err());

    assert!(matches!(
        Replay::new(entries(), &journal.records, |id| {
            let mut files = resources(id)?;
            files[0].text = "# Revoked or replaced guide";
            Some(files)
        }),
        Err("Chat Skill receipt has changed")
    ));
    journal.records[0].model_sha256[0] ^= 0xff;
    assert!(matches!(
        Replay::new(entries(), &journal.records, resources),
        Err("Chat Skill receipt has changed")
    ));
}
