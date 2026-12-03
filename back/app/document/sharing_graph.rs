//! Owner-authorized placements transmit the least fixed point of their own ACLs.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Agent,
    Team,
    User,
}

pub(super) type Principal = (Kind, i32);
pub(super) type Grants = BTreeMap<Principal, bool>;

pub(super) struct Node {
    pub id: String,
    pub owner_user: Option<i32>,
    pub shareable: bool,
    pub own: Grants,
    pub inherited: Grants,
    pub effective: Grants,
    pub public: i32,
}

impl Node {
    fn merge(&mut self, source: &Self) -> bool {
        let mut changed = source.public > self.public;
        self.public = self.public.max(source.public);
        for (&key, &write) in &source.effective {
            *self.inherited.entry(key).or_default() |= write;
            match self.effective.entry(key) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(write);
                    changed = true;
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    if write && !slot.get() {
                        slot.insert(true);
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    pub fn projected_grants(&self) -> Grants {
        let mut grants = self.own.clone();
        for (&key, &write) in &self.inherited {
            *grants.entry(key).or_default() |= write;
        }
        grants
    }
}

pub(super) type Placements = BTreeMap<(i32, String), Vec<String>>;

fn authorized_edges(nodes: &[Node], placements: &Placements) -> Result<Vec<BTreeSet<usize>>, String> {
    let indices: BTreeMap<_, _> = nodes.iter().enumerate()
        .map(|(index, node)| (node.id.as_str(), index)).collect();
    if indices.len() != nodes.len() {
        return Err("ambiguous Document inheritance node identity".into());
    }
    let mut edges = vec![BTreeSet::new(); nodes.len()];
    for ((user, parent), children) in placements {
        let Some(&parent_index) = indices.get(parent.as_str()) else { continue; };
        let parent_node = &nodes[parent_index];
        if !parent_node.shareable || parent_node.owner_user != Some(*user) {
            continue;
        }
        let mut pending = children.clone();
        let mut seen = BTreeSet::from([parent.clone()]);
        while let Some(child) = pending.pop() {
            if !seen.insert(child.clone()) {
                continue;
            }
            if let Some(&child_index) = indices.get(child.as_str())
                && nodes[child_index].shareable && nodes[child_index].owner_user == Some(*user)
            {
                edges[parent_index].insert(child_index);
            } else if let Some(deeper) = placements.get(&(*user, child)) {
                // Skip received, read-only and unsupported nodes, without
                // hiding an owned descendant in the same personal tree.
                pending.extend(deeper.iter().cloned());
            }
        }
    }
    Ok(edges)
}

pub(super) fn propagate(nodes: &mut [Node], placements: &Placements) -> Result<(), String> {
    let edges = authorized_edges(nodes, placements)?;
    let mut pending: VecDeque<_> = (0..nodes.len()).collect();
    let mut queued = vec![true; nodes.len()];
    while let Some(parent) = pending.pop_front() {
        queued[parent] = false;
        for &child in &edges[parent] {
            let (source, target) = if parent < child {
                let (left, right) = nodes.split_at_mut(child);
                (&left[parent], &mut right[0])
            } else {
                let (left, right) = nodes.split_at_mut(parent);
                (&right[0], &mut left[child])
            };
            if target.merge(source) && !queued[child] {
                pending.push_back(child);
                queued[child] = true;
            }
        }
    }
    Ok(())
}
