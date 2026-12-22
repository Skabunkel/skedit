//! Laying out the build graph: who needs whom, left to right.

use crate::workspace::{Label, Workspace};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Debug)]
pub struct Node {
    pub label: Label,
    /// Not a target in this workspace: from another cell, or a mistake.
    pub external: bool,
    pub column: usize,
    /// Position within the column, in rows. Fractional so columns can centre.
    pub row: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Graph {
    pub nodes: Vec<Node>,
    /// Indices into `nodes`: from the target that needs, to what it needs.
    pub edges: Vec<(usize, usize)>,
}

impl Graph {
    /// Everything `focus` reaches or is reached by, or the whole workspace.
    pub fn new(ws: &Workspace, focus: Option<&Label>) -> Graph {
        let mut deps: BTreeMap<&Label, Vec<&Label>> = ws
            .targets()
            .map(|(_, t)| (&t.label, t.deps.iter().map(|d| &d.label).collect()))
            .collect();
        if let Some(f) = focus {
            let down = ws.closure(f);
            let mut up = vec![f.clone()];
            let mut i = 0;
            while i < up.len() {
                for t in ws.dependents(&up[i]) {
                    if !up.contains(&t.label) {
                        up.push(t.label.clone());
                    }
                }
                i += 1;
            }
            deps.retain(|l, _| down.contains(l) || up.contains(l));
            for (l, d) in &mut deps {
                // Above the focus, show only the paths that lead to it.
                d.retain(|d| down.contains(l) || up.contains(d));
            }
        }

        let mut ids: HashMap<&Label, usize> = HashMap::new();
        let mut g = Graph::default();
        let known: Vec<&Label> = deps.keys().copied().collect();
        for (label, external) in known
            .iter()
            .map(|l| (*l, false))
            .chain(deps.values().flatten().filter(|l| !deps.contains_key(*l)).map(|l| (*l, true)))
        {
            if !ids.contains_key(label) {
                ids.insert(label, g.nodes.len());
                g.nodes.push(Node { label: label.clone(), external, column: 0, row: 0.0 });
            }
        }
        for (l, d) in &deps {
            g.edges.extend(d.iter().map(|d| (ids[l], ids[d])));
        }
        g.edges.sort_unstable();
        g.edges.dedup();
        g.place();
        g
    }

    fn place(&mut self) {
        // Each node goes one column right of the furthest thing that needs it.
        // Bounded, so a cycle someone wrote by hand cannot hang us.
        for _ in 0..self.nodes.len() {
            let mut moved = false;
            for &(a, b) in &self.edges {
                let want = self.nodes[a].column + 1;
                if self.nodes[b].column < want && want < self.nodes.len() {
                    self.nodes[b].column = want;
                    moved = true;
                }
            }
            if !moved {
                break;
            }
        }
        let mut columns: Vec<Vec<usize>> = Vec::new();
        for (i, n) in self.nodes.iter().enumerate() {
            columns.resize(columns.len().max(n.column + 1), vec![]);
            columns[n.column].push(i);
        }
        let set_rows = |nodes: &mut Vec<Node>, columns: &[Vec<usize>]| {
            let tallest = columns.iter().map(Vec::len).max().unwrap_or(0) as f32;
            for c in columns {
                let top = (tallest - c.len() as f32) / 2.0;
                for (r, &i) in c.iter().enumerate() {
                    nodes[i].row = top + r as f32;
                }
            }
        };
        set_rows(&mut self.nodes, &columns);
        // Pull nodes towards their neighbours to untangle the lines.
        for pass in 0..6 {
            for column in &mut columns {
                let pull = |i: usize| {
                    let near: Vec<f32> = self
                        .edges
                        .iter()
                        .filter_map(|&(a, b)| match pass % 2 {
                            0 if b == i => Some(self.nodes[a].row),
                            1 if a == i => Some(self.nodes[b].row),
                            _ => None,
                        })
                        .collect();
                    match near.len() {
                        0 => self.nodes[i].row,
                        n => near.iter().sum::<f32>() / n as f32,
                    }
                };
                let mut keyed: Vec<(f32, usize)> = column.iter().map(|&i| (pull(i), i)).collect();
                keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
                *column = keyed.into_iter().map(|(_, i)| i).collect();
            }
            set_rows(&mut self.nodes, &columns);
        }
    }
}
