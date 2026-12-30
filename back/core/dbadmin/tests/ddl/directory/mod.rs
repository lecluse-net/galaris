use std::{sync::Barrier, thread};

use serde_json::json;
use uuid::Uuid;

use super::*;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("ddl-directory-test-{}", Uuid::new_v4()));
        create_directory(&path).unwrap();
        Self(path)
    }

    fn assert_single_export(&self) {
        let names: Vec<_> = fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [OsString::from("export")]);
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn snapshot(schema: &str, table: &str) -> Ddl {
    serde_json::from_value(json!({
        "schemas": {(schema): {
            "tables": {(table): {"persistence": "p", "columns": []}},
            "objects": {}
        }}
    }))
    .unwrap()
}

#[test]
fn preserves_ddl_fields_that_do_not_belong_to_individual_fragments() {
    let ddl: Ddl = serde_json::from_str(
        r#"{
            "schemas": {
                "archive": {
                    "tables": {},
                    "objects": {},
                    "access": {"owner":"operator","comment":"Synthetic fixture","grants":[]}
                }
            },
            "filters": {"schema": {"includes": ["archive"]}},
            "migrations": [{
                "name":"remove-obsolete-column",
                "schema":"archive",
                "when":{"change":"remove-column","table":"samples","column":"obsolete"},
                "before":["SELECT 1"],
                "after":["SELECT 2"]
            }],
            "datasets": [{
                "schema":"archive","table":"samples","key":["id"],
                "rows":[{"id":1,"measure":9007199254740993.00000000001}]
            }],
            "event_triggers": {
                "fixture": {
                    "event":"ddl_command_end",
                    "function":{"schema":"archive","name":"capture"},
                    "tags":["CREATE TABLE"],"mode":"disabled","comment":"Fixture"
                }
            }
        }"#,
    )
    .unwrap();
    let destination =
        std::env::temp_dir().join(format!("ddl-directory-test-{}", Uuid::new_v4()));
    ddl.clone().write_directory(&destination).unwrap();
    let result = Ddl::read_directory(&destination);
    fs::remove_dir_all(&destination).unwrap();
    assert_eq!(result.unwrap(), ddl);
}

#[test]
fn updates_owned_exports_and_refuses_foreign_contents() {
    let scratch = Scratch::new();
    let destination = scratch.0.join("export");
    let first = snapshot("old schema", "table");
    let second = snapshot("new schema", "table");
    assert!(second.clone().update_directory(&destination).is_err());
    first.clone().write_directory(&destination).unwrap();
    let old_schema = destination.join("schemas").join(component("old schema"));
    let notes = old_schema.join("operator-notes.txt");
    fs::write(&notes, "keep this file").unwrap();

    let failure = second.clone().update_directory(&destination).unwrap_err();
    assert!(failure.to_string().contains("operator-notes.txt"));
    assert_eq!(fs::read_to_string(&notes).unwrap(), "keep this file");
    assert_eq!(Ddl::read_directory(&destination).unwrap(), first);
    scratch.assert_single_export();

    fs::remove_file(notes).unwrap();
    second.clone().update_directory(&destination).unwrap();
    assert_eq!(Ddl::read_directory(&destination).unwrap(), second);
    assert!(!old_schema.exists());
    scratch.assert_single_export();
}

#[test]
fn an_interrupted_update_rolls_back_without_removing_a_concurrent_foreign_file() {
    let scratch = Scratch::new();
    let destination = scratch.0.join("export");
    let first = snapshot("existing", "table");
    let second = snapshot("replacement", "table");
    first.clone().write_directory(&destination).unwrap();
    let inspect =
        |path: &Path| Ddl::read_directory_unlocked(path).map(|ddl| ddl.managed_entries());

    let failure = directory::update(&destination, "DDL export", inspect, |staging| {
        second.clone().write_fragments_in(staging)?;
        Err(DbAdminError::Message(
            "fixture interrupted before publication",
        ))
    })
    .unwrap_err();
    assert!(failure.to_string().contains("fixture interrupted"));
    assert_eq!(Ddl::read_directory(&destination).unwrap(), first);
    scratch.assert_single_export();

    // Simulate an editor which does not hold a DbAdmin lock and adds a
    // file after the initial ownership check but before the exchange.
    let notes = destination.join("late-notes.txt");
    let failure = directory::update(&destination, "DDL export", inspect, |staging| {
        second.write_fragments_in(staging)?;
        fs::write(&notes, "concurrent edit").unwrap();
        Ok(())
    })
    .unwrap_err();
    assert!(failure.to_string().contains("late-notes.txt"));
    assert_eq!(Ddl::read_directory(&destination).unwrap(), first);
    assert_eq!(fs::read_to_string(notes).unwrap(), "concurrent edit");
    scratch.assert_single_export();
}

#[test]
fn concurrent_updates_and_readers_observe_whole_generations() {
    let scratch = Scratch::new();
    let destination = scratch.0.join("export");
    let first = snapshot("first", "entries");
    let left = snapshot("left", "records");
    let right = snapshot("right", "rows");
    first.clone().write_directory(&destination).unwrap();
    let barrier = Barrier::new(3);

    thread::scope(|scope| {
        for new in [&left, &right] {
            let barrier = &barrier;
            let destination = &destination;
            scope.spawn(move || {
                barrier.wait();
                (*new).clone().update_directory(destination).unwrap();
            });
        }
        barrier.wait();
        for _ in 0..12 {
            let observed = Ddl::read_directory(&destination).unwrap();
            assert!(observed == first || observed == left || observed == right);
        }
    });

    let final_snapshot = Ddl::read_directory(&destination).unwrap();
    assert!(final_snapshot == left || final_snapshot == right);
    scratch.assert_single_export();
}
