//! Deterministic scheduling and file-to-target invalidation for explicit build DAGs.
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fmt,
};

type Node = usize;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Manifest { line: usize, cause: String },
    Cycle(Vec<String>),
    UnknownGoal(String),
    InvalidPath(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Manifest { line, cause } => write!(f, "line {line}: {cause}"),
            Self::Cycle(path) => write!(f, "dependency cycle: {}", path.join(" -> ")),
            Self::UnknownGoal(goal) => write!(f, "unknown goal: {goal}"),
            Self::InvalidPath(path) => write!(f, "invalid workspace-relative path: {path:?}"),
        }
    }
}
impl std::error::Error for Error {}

#[derive(Debug)]
struct Entry {
    line: usize,
    dependencies: BTreeSet<String>,
    inputs: BTreeSet<String>,
}

#[derive(Debug)]
pub struct Graph {
    ids: BTreeMap<String, Node>,
    names: Vec<String>,
    dependencies: Vec<Vec<Node>>,
    consumers: Vec<Vec<Node>>,
    input_owners: BTreeMap<String, Vec<Node>>,
}

#[derive(Clone, Copy, Debug)]
pub enum Changes<'a> {
    Full,
    Changed(&'a [String]),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Reason {
    Input(String),
    Dependency(String),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Step {
    pub target: String,
    pub reason: Option<Reason>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub waves: Vec<Vec<Step>>,
    pub unmatched_inputs: Vec<String>,
}

fn valid_name(s: &str) -> bool {
    s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-/".contains(&c))
}

fn valid_path(s: &str) -> bool {
    !s.is_empty()
        && !s.contains(|c: char| c.is_whitespace() || c.is_control() || "\\:#|".contains(c))
        && s.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

impl Graph {
    /// Manifest syntax: "target: dep dep | path path". Comments start with '#'.
    pub fn parse(source: &str) -> Result<Self, Error> {
        let mut entries = BTreeMap::new();
        for (i, line) in source.lines().enumerate() {
            let fail = |cause| Error::Manifest { line: i + 1, cause };
            let body = line.split('#').next().unwrap_or("").trim();
            if body.is_empty() {
                continue;
            }
            let (name, rest) = body
                .split_once(':')
                .ok_or_else(|| fail("expected ':'".into()))?;
            let name = name.trim();
            if !valid_name(name) {
                return Err(fail(format!("invalid target name {name:?}")));
            }
            let (deps, inputs) = rest
                .split_once('|')
                .ok_or_else(|| fail("expected '|'".into()))?;
            let mut dependencies = BTreeSet::new();
            for dependency in deps.split_whitespace() {
                if !valid_name(dependency) || !dependencies.insert(dependency.to_owned()) {
                    return Err(fail(format!(
                        "invalid or duplicate dependency {dependency:?}"
                    )));
                }
            }
            let mut paths = BTreeSet::new();
            for input in inputs.split_whitespace() {
                if !valid_path(input) || !paths.insert(input.to_owned()) {
                    return Err(fail(format!("invalid or duplicate input {input:?}")));
                }
            }
            if entries
                .insert(
                    name.to_owned(),
                    Entry {
                        line: i + 1,
                        dependencies,
                        inputs: paths,
                    },
                )
                .is_some()
            {
                return Err(fail(format!("duplicate target {name:?}")));
            }
        }
        let names: Vec<_> = entries.keys().cloned().collect();
        let ids: BTreeMap<_, _> = names
            .iter()
            .cloned()
            .enumerate()
            .map(|(id, name)| (name, id))
            .collect();
        let mut dependencies = vec![vec![]; names.len()];
        let mut consumers = vec![vec![]; names.len()];
        let mut input_owners: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (id, (_, entry)) in entries.into_iter().enumerate() {
            for dep in entry.dependencies {
                let dep_id = *ids.get(&dep).ok_or_else(|| Error::Manifest {
                    line: entry.line,
                    cause: format!("unknown dependency {dep:?}"),
                })?;
                dependencies[id].push(dep_id);
                consumers[dep_id].push(id);
            }
            for path in entry.inputs {
                input_owners.entry(path).or_default().push(id);
            }
        }
        let graph = Self {
            ids,
            names,
            dependencies,
            consumers,
            input_owners,
        };
        graph.validate_acyclic()?;
        Ok(graph)
    }

    fn validate_acyclic(&self) -> Result<(), Error> {
        // Iterative DFS: an edge to an active stack position identifies a real
        // closed cycle, not an unrelated node merely blocked by the cycle.
        let mut finished = vec![false; self.names.len()];
        let mut active = vec![None; self.names.len()];
        let mut stack: Vec<(Node, usize)> = Vec::new();
        for start in 0..self.names.len() {
            if finished[start] {
                continue;
            }
            active[start] = Some(0);
            stack.push((start, 0));
            while let Some((node, edge)) = stack.last_mut() {
                let id = *node;
                let Some(&next) = self.dependencies[id].get(*edge) else {
                    finished[id] = true;
                    active[id] = None;
                    stack.pop();
                    continue;
                };
                *edge += 1;
                if let Some(index) = active[next] {
                    let cycle = stack[index..]
                        .iter()
                        .map(|(n, _)| self.names[*n].clone())
                        .chain(std::iter::once(self.names[next].clone()))
                        .collect();
                    return Err(Error::Cycle(cycle));
                }
                if !finished[next] {
                    active[next] = Some(stack.len());
                    stack.push((next, 0));
                }
            }
        }
        Ok(())
    }

    pub fn plan(&self, changes: Changes<'_>, goals: &[String]) -> Result<Plan, Error> {
        let count = self.names.len();
        let mut in_scope = vec![goals.is_empty(); count];
        let mut stack = Vec::new();
        for goal in goals {
            let id = *self
                .ids
                .get(goal)
                .ok_or_else(|| Error::UnknownGoal(goal.clone()))?;
            stack.push(id);
        }
        while let Some(id) = stack.pop() {
            if !in_scope[id] {
                in_scope[id] = true;
                stack.extend(self.dependencies[id].iter().copied());
            }
        }

        let mut reasons = (0..count).map(|_| None).collect::<Vec<_>>();
        let mut unmatched_inputs = Vec::new();
        let mut selected = in_scope;
        if let Changes::Changed(inputs) = changes {
            // All direct owners seed the queue before traversal. First visit
            // tracks one shortest invalidation path, tie-broken deterministically.
            let mut queue = VecDeque::new();
            for input in inputs.iter().collect::<BTreeSet<_>>() {
                if !valid_path(input) {
                    return Err(Error::InvalidPath(input.clone()));
                }
                let Some(owners) = self.input_owners.get(input) else {
                    unmatched_inputs.push(input.clone());
                    continue;
                };
                for &id in owners {
                    if selected[id] && reasons[id].is_none() {
                        reasons[id] = Some(Reason::Input(input.clone()));
                        queue.push_back(id);
                    }
                }
            }
            while let Some(id) = queue.pop_front() {
                for &consumer in &self.consumers[id] {
                    if selected[consumer] && reasons[consumer].is_none() {
                        reasons[consumer] = Some(Reason::Dependency(self.names[id].clone()));
                        queue.push_back(consumer);
                    }
                }
            }
            for (id, entry) in selected.iter_mut().enumerate() {
                *entry &= reasons[id].is_some();
            }
        }

        // Kahn's algorithm, releasing a node only after the current wave ends.
        let mut pending = vec![0; count];
        let mut ready = Vec::new();
        for id in 0..count {
            if selected[id] {
                pending[id] = self.dependencies[id]
                    .iter()
                    .filter(|&&dep| selected[dep])
                    .count();
                if pending[id] == 0 {
                    ready.push(id);
                }
            }
        }
        let mut waves = Vec::new();
        while !ready.is_empty() {
            let mut next = Vec::new();
            let mut wave = Vec::with_capacity(ready.len());
            for id in ready.drain(..) {
                wave.push(Step {
                    target: self.names[id].clone(),
                    reason: reasons[id].take(),
                });
                for &consumer in &self.consumers[id] {
                    if selected[consumer] {
                        pending[consumer] -= 1;
                        if pending[consumer] == 0 {
                            next.push(consumer);
                        }
                    }
                }
            }
            next.sort_unstable();
            ready = next;
            waves.push(wave);
        }
        debug_assert_eq!(
            waves.iter().map(Vec::len).sum::<usize>(),
            selected.into_iter().filter(|s| *s).count()
        );
        Ok(Plan {
            waves,
            unmatched_inputs,
        })
    }
}
