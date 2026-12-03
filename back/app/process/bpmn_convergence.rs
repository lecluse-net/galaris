//! Decide convergence from one locked marking, without mutating Process state.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};

use galaris_runtime_protocol::{receive, send};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Parallel,
    Inclusive,
    Implicit,
    ComplexReset,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Flow {
    pub(super) id: String,
    pub(super) source: String,
    pub(super) target: String,
    pub(super) loop_return: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Token {
    node: String,
    incoming_flow: Option<String>,
    converged: bool,
    order: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Marking {
    mode: Mode,
    target: String,
    boundaries: HashSet<String>,
    flows: Vec<Flow>,
    links: HashMap<String, String>,
    tokens: Vec<Token>,
    #[serde(default)]
    occupied_flows: HashSet<String>,
    #[serde(default)]
    include_shared_paths: bool,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Decision {
    Wait,
    Join { arrivals: Vec<usize>, canonical: usize },
    Reset,
    Invalid { message: &'static str },
}

impl Marking {
    fn incoming(&self) -> impl Iterator<Item = &Flow> {
        self.flows.iter().filter(|flow| flow.target == self.target)
    }

    fn upstream(&self) -> HashMap<&str, Vec<&str>> {
        let exclude = |flow: &Flow| match self.mode {
            Mode::Implicit => flow.loop_return,
            _ => flow.source == self.target || flow.target == self.target,
        };
        let mut upstream: HashMap<&str, Vec<&str>> = HashMap::new();
        for flow in &self.flows {
            if !exclude(flow) && !self.boundaries.contains(&flow.target) {
                upstream.entry(&flow.target).or_default().push(&flow.source);
            }
        }
        for (source, target) in &self.links {
            upstream.entry(target).or_default().push(source);
        }
        upstream
    }

    fn inclusive_blocked(&self, occupied: &HashSet<&str>, include_shared_paths: bool) -> bool {
        let (filled, empty): (Vec<_>, Vec<_>) = self.incoming()
            .partition(|flow| occupied.contains(flow.id.as_str()));
        if empty.is_empty() {
            return false;
        }
        let upstream = self.upstream();
        let empty = predecessors(&upstream, empty.into_iter().map(|flow| flow.source.as_str()).collect());
        let filled = if include_shared_paths {
            HashSet::new()
        } else {
            predecessors(&upstream, filled.into_iter().map(|flow| flow.source.as_str()).collect())
        };
        self.tokens.iter().any(|token| {
            (!matches!(self.mode, Mode::ComplexReset) || token.node != self.target)
                && empty.contains(token.node.as_str()) && !filled.contains(token.node.as_str())
        })
    }

    fn decide(&self) -> Result<Decision, &'static str> {
        if matches!(self.mode, Mode::ComplexReset) {
            let occupied = self.occupied_flows.iter().map(String::as_str).collect();
            return Ok(if self.inclusive_blocked(&occupied, self.include_shared_paths) {
                Decision::Wait
            } else {
                Decision::Reset
            });
        }

        let mut arrivals = Vec::new();
        let mut occupied = HashSet::new();
        for (index, token) in self.tokens.iter().enumerate() {
            if token.node != self.target || token.converged {
                continue;
            }
            let flow = token.incoming_flow.as_deref().ok_or("missing admitted incoming flow")?;
            // The input is ordered by the existing admission order within one scope.
            if occupied.insert(flow) {
                arrivals.push(index);
            }
        }
        let blocked = match self.mode {
            Mode::Parallel => self.incoming().any(|flow| !occupied.contains(flow.id.as_str())),
            Mode::Inclusive => self.inclusive_blocked(&occupied, false),
            Mode::Implicit => {
                let reaches_target = predecessors(&self.upstream(), vec![&self.target]);
                self.tokens.iter().any(|token| {
                    token.node != self.target && reaches_target.contains(token.node.as_str())
                })
            }
            Mode::ComplexReset => unreachable!(),
        };
        if blocked {
            return Ok(Decision::Wait);
        }
        let mut ordered = arrivals.iter().copied();
        let mut canonical = ordered.next().ok_or("no eligible convergence arrivals")?;
        for index in ordered {
            // Preserve the first selected arrival for ties in historical rows.
            if self.tokens[index].order > self.tokens[canonical].order {
                canonical = index;
            }
        }
        Ok(Decision::Join { arrivals, canonical })
    }
}

fn predecessors<'a>(upstream: &HashMap<&str, Vec<&'a str>>, mut pending: Vec<&'a str>) -> HashSet<&'a str> {
    let mut seen = HashSet::new();
    while let Some(node) = pending.pop() {
        if seen.insert(node) {
            pending.extend(upstream.get(node).into_iter().flatten().copied());
        }
    }
    seen
}

pub fn run(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), &'static str> {
    let marking: Marking = serde_json::from_value(receive(input)?).map_err(|_| "invalid Process marking")?;
    let decision = marking.decide().unwrap_or_else(|message| Decision::Invalid { message });
    let result = serde_json::to_value(decision).map_err(|_| "could not encode Process convergence")?;
    send(output, result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(id: &str, source: &str, target: &str) -> Flow {
        Flow { id: id.into(), source: source.into(), target: target.into(), loop_return: false }
    }

    fn token(node: &str, incoming: Option<&str>, order: i64) -> Token {
        Token { node: node.into(), incoming_flow: incoming.map(str::to_owned), converged: false, order }
    }

    fn marking(mode: Mode) -> Marking {
        Marking {
            mode,
            target: "join".into(),
            boundaries: HashSet::new(),
            flows: vec![flow("a", "left", "join"), flow("b", "right", "join")],
            links: HashMap::new(),
            tokens: vec![token("join", Some("a"), 1)],
            occupied_flows: HashSet::new(),
            include_shared_paths: false,
        }
    }

    #[test]
    fn parallel_consumes_one_oldest_arrival_per_flow() {
        let mut mark = marking(Mode::Parallel);
        mark.tokens.push(token("join", Some("a"), 2));
        assert_eq!(mark.decide(), Ok(Decision::Wait));
        mark.tokens.push(token("join", Some("b"), 3));
        assert_eq!(mark.decide(), Ok(Decision::Join { arrivals: vec![0, 2], canonical: 2 }));
        mark.tokens[2].converged = true;
        assert_eq!(mark.decide(), Ok(Decision::Wait));
    }

    #[test]
    fn inclusive_waits_on_the_empty_side_through_a_link_but_not_for_a_shared_ancestor() {
        let mut mark = marking(Mode::Inclusive);
        mark.flows.extend([flow("c", "both", "left"), flow("d", "both", "right")]);
        mark.links.insert("throw".into(), "right".into());
        mark.tokens.push(token("both", None, 2));
        assert_eq!(mark.decide(), Ok(Decision::Join { arrivals: vec![0], canonical: 0 }));
        mark.tokens.push(token("throw", None, 3));
        assert_eq!(mark.decide(), Ok(Decision::Wait));
        mark.tokens.push(token("join", Some("b"), 4));
        assert_eq!(mark.decide(), Ok(Decision::Join { arrivals: vec![0, 3], canonical: 3 }));
    }

    #[test]
    fn implicit_convergence_excludes_boundary_ingress_and_loop_returns() {
        let mut mark = marking(Mode::Implicit);
        mark.boundaries.insert("right".into());
        mark.flows.extend([flow("c", "with_boundary", "right"), Flow {
            loop_return: true,
            ..flow("d", "later", "left")
        }]);
        mark.tokens.extend([token("with_boundary", None, 2), token("later", None, 3)]);
        assert_eq!(mark.decide(), Ok(Decision::Join { arrivals: vec![0], canonical: 0 }));
        mark.links.insert("throw".into(), "left".into());
        mark.tokens.push(token("throw", None, 4));
        assert_eq!(mark.decide(), Ok(Decision::Wait));
    }

    #[test]
    fn complex_reset_can_wait_for_a_shared_ancestor() {
        let mut mark = marking(Mode::ComplexReset);
        mark.flows.extend([flow("c", "both", "left"), flow("d", "both", "right")]);
        mark.occupied_flows.insert("a".into());
        mark.tokens.push(token("both", None, 2));
        assert_eq!(mark.decide(), Ok(Decision::Reset));
        mark.include_shared_paths = true;
        assert_eq!(mark.decide(), Ok(Decision::Wait));
    }
}
