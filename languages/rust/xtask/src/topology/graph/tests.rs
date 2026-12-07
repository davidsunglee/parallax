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
