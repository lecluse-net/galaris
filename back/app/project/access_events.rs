//! Compare the catalogue before and after the domain command, independently
//! of the number of paths to each reader. Neither snapshot leaves Project.
use super::*;
use crate::core::dbadmin::model::Object;
use std::collections::BTreeMap;

pub(super) const OBJECTS: &[&Object] = &[&Object::function(
    "project_file_readers",
    "integer, integer, uuid[]",
    include_str!("file_readers.sql"),
)];

type Grant = (bool, i32, bool, bool, bool, bool);
#[derive(serde::Deserialize)]
pub(super) struct Snapshot(Vec<(Uuid, Option<String>, Vec<Grant>)>);
pub(super) type Capture = sqlx::types::Json<Snapshot>;

pub(super) fn linked_files(payload: &Value) -> Vec<Uuid> {
    payload["resource_uris"]
        .as_array()
        .into_iter()
        .flatten()
        .take(100)
        .chain(std::iter::once(&payload["resource_uri"]))
        .filter_map(|v| v.as_str().and_then(crate::app::file_share::managed::file_id))
        .collect()
}

impl Snapshot {
    pub(super) fn files(&self) -> Vec<Uuid> {
        self.0.iter().map(|(id, ..)| *id).collect()
    }

    pub(super) fn compare(&self, after: &Snapshot, operation: Uuid, batch: &mut events::Batch) {
        let mut previous = BTreeMap::new();
        for (file, _, readers) in &self.0 {
            for &(agent, id, task, document, chat, owned) in readers {
                previous.insert((*file, agent, id), (task, document, chat, owned));
            }
        }
        for (file, pdf, readers) in &after.0 {
            for &(agent, id, task, document, chat, owned) in readers {
                let kind = match previous.remove(&(*file, agent, id)) {
                    None => events::GAINED,
                    Some(old) if old != (task, document, chat, owned) => events::CHANGED,
                    _ => continue,
                };
                if agent {
                    batch.record_agent(kind, operation, *file, id);
                } else {
                    batch.record_access(kind, operation, *file, id, pdf.as_deref());
                }
            }
        }
        for (file, agent, id) in previous.into_keys() {
            if agent {
                batch.record_agent(events::LOST, operation, file, id);
            } else {
                batch.record(events::LOST, "project", operation, Some(file), Some(id));
            }
        }
    }
}
