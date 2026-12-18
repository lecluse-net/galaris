//! Barnes-Hut repulsion with the same opening criterion as the legacy worker.
use super::{Body, XY};
struct Cell {
    center: XY,
    width: f64,
    mass: f64,
    radius: f64,
    members: Vec<usize>,
    children: Vec<Cell>,
}

impl Cell {
    fn new(bodies: &[Body], members: Vec<usize>, origin: XY, width: f64, depth: u8) -> Self {
        let mut center = [0.; 2];
        let mut mass = 0.;
        let mut radius = 0_f64;
        for &i in &members {
            let b = &bodies[i];
            mass += b.mass;
            radius = radius.max(b.radius);
            center[0] += b.mass * b.point[0];
            center[1] += b.mass * b.point[1];
        }
        let mut cell = Self {
            center: center.map(|v| v / mass),
            width,
            mass,
            radius,
            members,
            children: Vec::new(),
        };
        if cell.members.len() <= 4 || depth >= 20 {
            return cell;
        }
        let half = width / 2.;
        let mut quadrants: [Vec<usize>; 4] = Default::default();
        for i in std::mem::take(&mut cell.members) {
            let [x, y] = bodies[i].point;
            let index = usize::from(x >= origin[0] + half) + 2 * usize::from(y >= origin[1] + half);
            quadrants[index].push(i);
        }
        for (i, group) in quadrants.into_iter().enumerate() {
            if group.is_empty() {
                continue;
            }
            let corner = [
                origin[0] + (i % 2) as f64 * half,
                origin[1] + (i / 2) as f64 * half,
            ];
            cell.children
                .push(Self::new(bodies, group, corner, half, depth + 1));
        }
        cell
    }

    fn visit(&self, bodies: &[Body], i: usize, force: &mut XY) {
        let body = &bodies[i];
        let mut repel = |point: XY, mass: f64, radius: f64| {
            let dx = body.point[0] - point[0];
            let dy = body.point[1] - point[1];
            let d = (dx * dx + dy * dy).sqrt().max(1.);
            let strength = (12_000. * mass * body.mass / (d * d)
                + (body.radius + radius + 65. - d).max(0.) * 0.3)
                / d;
            force[0] += dx * strength;
            force[1] += dy * strength;
        };
        if self.children.is_empty() {
            for &j in &self.members {
                if i != j {
                    let other = &bodies[j];
                    repel(other.point, other.mass, other.radius);
                }
            }
        } else if (body.point[0] - self.center[0]).powi(2)
            + (body.point[1] - self.center[1]).powi(2)
            > (self.width * 1.5 + body.radius + self.radius).powi(2)
        {
            repel(self.center, self.mass, 0.);
        } else {
            for child in &self.children {
                child.visit(bodies, i, force);
            }
        }
    }
}

pub(super) fn apply(bodies: &[Body], forces: &mut [XY]) {
    let mut min = [f64::INFINITY; 2];
    let mut max = [f64::NEG_INFINITY; 2];
    for b in bodies {
        for axis in 0..2 {
            min[axis] = min[axis].min(b.point[axis]);
            max[axis] = max[axis].max(b.point[axis]);
        }
    }
    let width = (max[0] - min[0]).max(max[1] - min[1]).max(1.);
    let tree = Cell::new(bodies, (0..bodies.len()).collect(), min, width, 0);
    for (i, b) in bodies.iter().enumerate() {
        if !b.fixed {
            tree.visit(bodies, i, &mut forces[i]);
        }
    }
}
