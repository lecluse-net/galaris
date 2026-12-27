//! Same coordinate system, golden-angle branches and depth rules as graph3dLayout.ts.
//! Work is bounded by the current page and its directly connected fixed anchors.
mod repulsion;
use super::{HashMap, HashSet, Points, Uuid, Value, id};
use std::collections::{BTreeMap, VecDeque};

type XY = [f64; 2];
type Anchors = HashMap<Uuid, XY>;

pub(super) struct Node {
    key: Uuid,
    level: i32,
    structural: bool,
    degree: usize,
    memory: bool,
}
impl From<&Value> for Node {
    fn from(node: &Value) -> Self {
        let kind = node["entity_kind"].as_str().unwrap_or_default();
        let root = node["resource_root"] == true;
        let level = match kind {
            "topic" | "contact" => 0,
            "directory" if root => 0,
            "directory" | "folder" => 1,
            "document" => 2,
            _ => 3,
        };
        Self {
            key: id(&node["id"]),
            level,
            structural: level <= 1 || kind == "conversation",
            degree: node["relation_count"].as_u64().unwrap_or_default() as usize,
            memory: kind == "memory",
        }
    }
}
pub(super) struct Edge {
    pub source: Uuid,
    pub target: Uuid,
    kind: String,
    suggested: bool,
}
impl From<&Value> for Edge {
    fn from(edge: &Value) -> Self {
        Self {
            source: id(&edge["source_item_id"]),
            target: id(&edge["target_item_id"]),
            kind: edge["relation_type"].as_str().unwrap_or_default().into(),
            suggested: edge["suggested"] == true,
        }
    }
}

fn seed(key: Uuid) -> f64 {
    let hash = key.to_string().bytes().fold(2166136261_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(16777619)
    });
    f64::from(hash) / f64::from(u32::MAX) - 0.5
}

pub(super) fn place(
    mut nodes: Vec<Node>,
    edges: Vec<Edge>,
    mut xy: Anchors,
    mut points: Points,
    mut levels: HashMap<Uuid, i32>,
    prior: usize,
) -> Points {
    nodes.sort_by_key(|n| n.key);
    levels.extend(nodes.iter().map(|n| (n.key, n.level)));
    let groups = branches(&nodes, &edges);
    let mut parents = BTreeMap::new();
    for edge in &edges {
        let (a, b) = (edge.source, edge.target);
        let (Some(&source), Some(&target)) = (levels.get(&a), levels.get(&b)) else {
            continue;
        };
        let secondary = edge.kind != "parent_of";
        if edge.suggested || a == b || points.contains_key(&b) || secondary && source >= target {
            continue;
        }
        let rank = (secondary, source, a);
        let best = parents.entry(b).or_insert(rank);
        *best = rank.min(*best);
    }
    // A confirmed group of peers can also have a display parent, even
    // when the underlying relation points from the leaf to the hub.
    for (&anchor, members) in &groups {
        for &member in members {
            if !points.contains_key(&member) {
                parents
                    .entry(member)
                    .or_insert((true, levels[&anchor], anchor));
            }
        }
    }
    if nodes.iter().any(|n| !xy.contains_key(&n.key)) {
        lateral(&nodes, &edges, &mut xy, prior, groups);
    }
    let mut children: HashMap<_, Vec<_>> = HashMap::new();
    for (&child, &(_, _, parent)) in &parents {
        children.entry(parent).or_default().push(child);
    }
    let mut queue: VecDeque<_> = levels
        .keys()
        .copied()
        .filter(|k| !parents.contains_key(k))
        .collect();
    // A cycle without a root keeps the seeded depth for each of its nodes.
    for node in nodes {
        let [x, y] = xy[&node.key];
        let level = f64::from(node.level);
        let spread = (x.hypot(y) * 1.4).max(240.);
        points
            .entry(node.key)
            .or_insert([x, y, -320. * level + seed(node.key) * spread]);
    }
    while let Some(parent) = queue.pop_front() {
        let [px, py, pz] = points[&parent];
        let Some(siblings) = children.remove(&parent) else {
            continue;
        };
        // Uniform projected disk lifted onto the rear hemisphere. Rotate
        // each incoming batch independently so later pages do not repeat it.
        let phase = seed(siblings[0]) * std::f64::consts::TAU;
        let count = siblings.len() as f64;
        let radius = 220. + 55. * count.sqrt();
        for (i, child) in siblings.into_iter().enumerate() {
            let area = (i as f64 + 0.5) / count;
            let angle = phase + i as f64 * std::f64::consts::PI * (3. - 5_f64.sqrt());
            let lateral = radius * area.sqrt();
            let point = [
                px + lateral * angle.cos(),
                py + lateral * angle.sin(),
                pz - radius * (1. - area).sqrt(),
            ];
            points.insert(child, point);
            queue.push_back(child);
        }
    }
    points
}

fn spiral(center: XY, index: usize, radius: f64) -> XY {
    let angle = index as f64 * std::f64::consts::PI * (3. - 5_f64.sqrt());
    [
        center[0] + radius * angle.cos(),
        center[1] + radius * angle.sin(),
    ]
}

// Use only complete, confirmed neighborhoods for compact branches. Membership
// and folding remain a presentation decision of the filtered client view.
fn branches(nodes: &[Node], edges: &[Edge]) -> BTreeMap<Uuid, Vec<Uuid>> {
    let by_id: HashMap<_, _> = nodes.iter().map(|n| (n.key, n)).collect();
    let mut signatures: HashMap<_, Vec<_>> = HashMap::new();
    for e in edges {
        if e.source == e.target {
            continue;
        }
        for (key, other) in [(e.source, e.target), (e.target, e.source)] {
            signatures.entry(key).or_default().push((
                other,
                e.kind.as_str(),
                key == e.source,
                e.suggested,
            ));
        }
    }
    let mut groups: BTreeMap<_, Vec<_>> = BTreeMap::new();
    let mut shared: HashMap<_, Vec<_>> = HashMap::new();
    for node in nodes {
        if node.structural {
            continue;
        }
        let Some(mut links) = signatures.remove(&node.key) else {
            continue;
        };
        links.sort_unstable();
        links.dedup();
        let neighbors: HashSet<_> = links.iter().map(|l| l.0).collect();
        if neighbors.len() != node.degree {
            continue;
        }
        let anchor = links[0].0;
        if node.degree == 1
            && links.iter().any(|l| !l.3)
            && by_id.get(&anchor).is_some_and(|n| n.degree > 1)
        {
            groups.entry(anchor).or_default().push(node.key);
        } else if node.memory
            && node.degree > 1
            && links
                .iter()
                .all(|l| !l.3 && by_id.get(&l.0).is_some_and(|n| n.structural))
        {
            shared.entry(links).or_default().push(node.key);
        }
    }
    for ids in shared.into_values().filter(|ids| ids.len() > 8) {
        groups.insert(ids[0], ids[1..].to_vec());
    }
    groups.retain(|_, ids| ids.len() >= 8);
    groups
}

fn lateral(
    nodes: &[Node],
    edges: &[Edge],
    xy: &mut Anchors,
    prior: usize,
    groups: BTreeMap<Uuid, Vec<Uuid>>,
) {
    let leaves: HashSet<_> = groups.values().flatten().copied().collect();
    let regions: Vec<_> = nodes.iter().filter(|n| !leaves.contains(&n.key)).collect();
    let indices: HashMap<_, _> = regions
        .iter()
        .enumerate()
        .map(|(i, n)| (n.key, i))
        .collect();
    let mut adjacent = vec![Vec::new(); regions.len()];
    let mut springs = Vec::new();
    let mut pairs = HashSet::new();
    let hub = |i: usize| regions[i].degree >= 8 || regions[i].structural && regions[i].degree >= 2;
    for suggested in [false, true] {
        for edge in edges.iter().filter(|e| e.suggested == suggested) {
            let (a, b) = (edge.source, edge.target);
            if a == b
                || leaves.contains(&a)
                || leaves.contains(&b)
                || !pairs.insert((a.min(b), a.max(b)))
            {
                continue;
            }
            for (key, other) in [(a, b), (b, a)] {
                if let (Some(&i), Some(&point)) = (indices.get(&key), xy.get(&other)) {
                    adjacent[i].push(point);
                }
            }
            if let (Some(&i), Some(&j)) = (indices.get(&a), indices.get(&b)) {
                springs.push((
                    i,
                    j,
                    if suggested {
                        0.012
                    } else if hub(i) && hub(j) {
                        0.004
                    } else {
                        0.08
                    },
                ));
            }
        }
    }
    let mut bodies = Vec::new();
    for (i, n) in regions.iter().enumerate() {
        let neighbors = &adjacent[i];
        let slot = prior + i;
        let point = xy.get(&n.key).copied().unwrap_or_else(|| {
            if neighbors.is_empty() {
                return spiral([0., 0.], slot, (slot as f64 + 0.5).sqrt() * 100.);
            }
            let mean = |axis: usize| {
                let center = neighbors
                    .iter()
                    .map(|p| p[axis] / neighbors.len() as f64)
                    .sum::<f64>();
                if center.is_finite() {
                    center
                } else {
                    neighbors[0][axis]
                }
            };
            spiral([mean(0), mean(1)], slot, 140.)
        });
        let radius = groups
            .get(&n.key)
            .map_or(0., |ids| 120. + 28. * ((ids.len() - 1) as f64).sqrt());
        bodies.push(Body {
            point,
            radius,
            mass: ((n.degree + 1) as f64).sqrt().min(5.),
            fixed: xy.contains_key(&n.key),
        });
    }
    settle(&mut bodies, &springs, prior);
    for (node, body) in regions.iter().zip(bodies) {
        xy.insert(node.key, body.point);
    }
    for (anchor, ids) in groups {
        let center = xy[&anchor];
        let reserved: HashSet<_> = ids
            .iter()
            .filter_map(|k| xy.get(k))
            .map(|p| {
                (((p[0] - center[0]).hypot(p[1] - center[1]) - 120.) / 28.)
                    .powi(2)
                    .round() as usize
            })
            .collect();
        let mut slot = prior;
        for key in ids {
            xy.entry(key).or_insert_with(|| {
                while reserved.contains(&slot) {
                    slot += 1;
                }
                let point = spiral(center, slot, 120. + 28. * (slot as f64).sqrt());
                slot += 1;
                point
            });
        }
    }
}

struct Body {
    point: XY,
    radius: f64,
    mass: f64,
    fixed: bool,
}
fn settle(bodies: &mut [Body], springs: &[(usize, usize, f64)], prior: usize) {
    if bodies.iter().all(|b| b.fixed) {
        return;
    }
    // Keep tree traversal bounded on a large initial window. The spiral already
    // separates the regions; fixed points never participate in relaxation.
    let iterations = if bodies.len() > 500 {
        (30_000 / bodies.len()).max(2)
    } else if prior == 0 {
        (90_000 / bodies.len()).clamp(60, 180)
    } else {
        60
    };
    let mut forces = vec![[0.; 2]; bodies.len()];
    for step in 0..iterations {
        for (i, b) in bodies.iter().enumerate() {
            // Once a map exists, avoid dragging an unrelated page back to the origin.
            let gravity = if prior == 0 { 0.008 } else { 0. };
            forces[i] = b.point.map(|v| -v * gravity);
        }
        repulsion::apply(bodies, &mut forces);
        for &(i, j, strength) in springs {
            let (a, b) = (&bodies[i], &bodies[j]);
            let dx = b.point[0] - a.point[0];
            let dy = b.point[1] - a.point[1];
            let d = dx.hypot(dy).max(1.);
            let force = (d - 140. - a.radius - b.radius) * strength / d;
            forces[i][0] += dx * force;
            forces[i][1] += dy * force;
            forces[j][0] -= dx * force;
            forces[j][1] -= dy * force;
        }
        let max_step = 70. * (1. - step as f64 / iterations as f64) + 2.;
        for (b, &[dx, dy]) in bodies.iter_mut().zip(&forces) {
            if b.fixed {
                continue;
            }
            let scale = (max_step / dx.hypot(dy).max(1.)).min(1.);
            let next = [b.point[0] + dx * scale, b.point[1] + dy * scale];
            if next.iter().all(|coordinate| coordinate.is_finite()) {
                b.point = next;
            }
        }
    }
}

#[test]
fn graph_roots_hemispheres_preserve_parent_and_separate_successive_pages() {
    let root = Uuid::from_u128(1);
    let center = [20., 40., 60.];
    let mut points = Points::from([(root, center)]);
    for start in [2, 66] {
        let ids = (start..start + 64).map(Uuid::from_u128);
        let nodes = ids
            .clone()
            .map(|key| Node {
                key,
                level: 1,
                structural: true,
                degree: 1,
                memory: false,
            })
            .collect();
        let edges = ids
            .clone()
            .map(|target| Edge {
                source: root,
                target,
                kind: "parent_of".into(),
                suggested: false,
            })
            .collect();
        let anchors = ids.clone().map(|k| (k, [0., 0.])).collect();
        let previous = points.clone();
        points = place(nodes, edges, anchors, points, HashMap::from([(root, 0)]), 0);
        for (key, point) in previous {
            assert_eq!(points[&key], point);
        }
        let mut radii = ids.map(|id| {
            let [x, y, z] = points[&id];
            assert!(z < center[2]);
            (x - center[0]).hypot(y - center[1]).hypot(z - center[2])
        });
        let radius = radii.next().unwrap();
        assert!(radii.all(|r| (r - radius).abs() < 1e-6));
    }
    let mut seen = HashSet::new();
    for [x, y, _] in points.values() {
        assert!(seen.insert((x.to_bits(), y.to_bits())));
    }
}
