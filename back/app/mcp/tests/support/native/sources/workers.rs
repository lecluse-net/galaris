use super::Snapshots;
use std::{collections::BTreeMap, sync::Mutex};
static LIVE: Mutex<BTreeMap<i32, Snapshots>> = Mutex::new(BTreeMap::new());
pub(crate) struct Registry(i32);
impl Drop for Registry {
    fn drop(&mut self) {
        LIVE.lock().unwrap().remove(&self.0);
    }
}
pub(crate) fn install(agent: i32, snapshot: Snapshots) -> Registry {
    let previous = LIVE.lock().unwrap().insert(agent, snapshot);
    assert!(previous.is_none());
    Registry(agent)
}
pub(super) fn snapshot(agent: i32) -> Option<Snapshots> {
    LIVE.lock().unwrap().get(&agent).cloned()
}
