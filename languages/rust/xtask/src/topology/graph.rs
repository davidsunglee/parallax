//! Core's behavioral-module graph, read from the `dependency-graph` fence of
//! `core/spec/modules.md`.

use std::collections::{BTreeMap, BTreeSet};

use super::InputError;
use super::markdown;

/// Each module the graph names, and the modules each one depends on directly.
#[derive(Debug, Default)]
pub(crate) struct CoreGraph {
    edges: BTreeMap<String, BTreeSet<String>>,
}

impl CoreGraph {
    /// The graph the one `dependency-graph` fence of `text` declares.
    pub(crate) fn parse(text: &str) -> Result<Self, InputError> {
        let blocks = markdown::fenced_blocks(text, "dependency-graph");
        let [block] = blocks.as_slice() else {
            return Err(InputError::new(format!(
                "modules.md holds {} `dependency-graph` fences rather than one",
                blocks.len()
            )));
        };
        block
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .try_fold(Self::default(), |mut graph, line| {
                let (from, to) = line
                    .split_once(" --> ")
                    .filter(|(from, to)| is_module(from) && is_module(to))
                    .ok_or_else(|| InputError::new(format!("`{line}` is no `m-a --> m-b` edge")))?;
                graph.edges.entry(to.to_owned()).or_default();
                graph
                    .edges
                    .entry(from.to_owned())
                    .or_default()
                    .insert(to.to_owned());
                Ok(graph)
            })
    }

    /// Whether the graph names `module`.
    pub(crate) fn has(&self, module: &str) -> bool {
        self.edges.contains_key(module)
    }

    /// The modules `module` depends on directly.
    pub(crate) fn targets(&self, module: &str) -> impl Iterator<Item = &str> {
        self.edges
            .get(module)
            .into_iter()
            .flatten()
            .map(String::as_str)
    }
}

fn is_module(name: &str) -> bool {
    name.strip_prefix("m-").is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .chars()
                .all(|character| character.is_ascii_lowercase() || character == '-')
    })
}

#[cfg(test)]
mod tests {
    use super::CoreGraph;

    #[test]
    fn reads_each_edge_and_names_every_module() {
        let graph = CoreGraph::parse("```dependency-graph\nm-a --> m-b\n\nm-a --> m-c\n```\n")
            .expect("a graph");

        assert_eq!(graph.targets("m-a").collect::<Vec<_>>(), ["m-b", "m-c"]);
        assert!(graph.has("m-c"));
        assert_eq!(graph.targets("m-c").count(), 0);
        assert!(!graph.has("m-d"));
    }

    #[test]
    fn refuses_a_malformed_edge_or_a_missing_fence() {
        for text in [
            "```dependency-graph\nm-a -> m-b\n```\n",
            "```dependency-graph\nm-a --> b\n```\n",
            "no fence",
        ] {
            assert!(CoreGraph::parse(text).is_err(), "{text}");
        }
    }
}
