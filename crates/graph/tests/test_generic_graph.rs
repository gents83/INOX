use std::collections::HashSet;

use inox_graph::{Dependency, Graph, GraphError, Node};

#[test]
fn generic_graph_orders_ready_nodes_stably() {
    let graph = Graph::new(
        vec![
            Node::new(10_u32, true, ()),
            Node::new(20_u32, true, ()),
            Node::new(30_u32, true, ()),
        ],
        vec![Dependency::new(10, 30, ())],
    );

    assert_eq!(graph.validate().unwrap().order, [10, 20, 30]);
    assert_eq!(
        graph
            .ready_nodes(&HashSet::new())
            .iter()
            .map(|node| node.id)
            .collect::<Vec<_>>(),
        [10, 20]
    );

    let completed = HashSet::from([10]);
    assert_eq!(
        graph
            .ready_nodes(&completed)
            .iter()
            .map(|node| node.id)
            .collect::<Vec<_>>(),
        [20, 30]
    );
}

#[test]
fn generic_graph_allows_distinct_metadata_on_parallel_edges() {
    let graph = Graph::new(
        vec![
            Node::new("producer", true, ()),
            Node::new("consumer", true, ()),
        ],
        vec![
            Dependency::new("producer", "consumer", "color"),
            Dependency::new("producer", "consumer", "depth"),
        ],
    );

    assert_eq!(graph.validate().unwrap().order, ["producer", "consumer"]);
}

#[test]
fn generic_graph_rejects_an_exact_duplicate_edge() {
    let graph = Graph::new(
        vec![
            Node::new("producer", true, ()),
            Node::new("consumer", true, ()),
        ],
        vec![
            Dependency::new("producer", "consumer", "color"),
            Dependency::new("producer", "consumer", "color"),
        ],
    );

    assert!(matches!(
        graph.validate(),
        Err(GraphError::DuplicateDependency { .. })
    ));
}

#[test]
fn generic_graph_reports_cycle_members_without_downstream_nodes() {
    let graph = Graph::new(
        vec![
            Node::new("a", true, ()),
            Node::new("b", true, ()),
            Node::new("downstream", true, ()),
        ],
        vec![
            Dependency::new("a", "b", ()),
            Dependency::new("b", "a", ()),
            Dependency::new("b", "downstream", ()),
        ],
    );

    assert!(matches!(
        graph.validate(),
        Err(GraphError::Cycle { nodes }) if nodes == ["a", "b"]
    ));
}

#[test]
fn generic_graph_reports_a_self_edge_as_a_cycle() {
    let graph = Graph::new(
        vec![Node::new("self", true, ())],
        vec![Dependency::new("self", "self", ())],
    );

    assert!(matches!(
        graph.validate(),
        Err(GraphError::Cycle { nodes }) if nodes == ["self"]
    ));
}

#[test]
fn graph_extension_commits_a_valid_batch_and_rolls_back_invalid_batches() {
    let mut graph = Graph::from_parts([Node::new("root", true, ())], []);
    graph
        .try_extend(
            [Node::new("first", true, ()), Node::new("second", true, ())],
            [
                Dependency::new("root", "first", ()),
                Dependency::new("first", "second", ()),
            ],
        )
        .unwrap();
    assert_eq!(
        graph.topological_order().unwrap(),
        ["root", "first", "second"]
    );

    let original_nodes = graph.nodes().to_vec();
    let original_dependencies = graph.dependencies().to_vec();
    assert!(matches!(
        graph.try_extend(
            [Node::new("uncommitted", true, ())],
            [Dependency::new("missing", "uncommitted", ())],
        ),
        Err(GraphError::UnknownPredecessor { id }) if id == "missing"
    ));
    assert_eq!(graph.nodes(), original_nodes);
    assert_eq!(graph.dependencies(), original_dependencies);
}

#[test]
fn graph_extension_rejects_cycles_without_committing_nodes() {
    let mut graph = Graph::from_parts([Node::new("root", true, ())], []);
    assert!(matches!(
        graph.try_extend(
            [Node::new("a", true, ()), Node::new("b", true, ())],
            [
                Dependency::new("root", "a", ()),
                Dependency::new("a", "b", ()),
                Dependency::new("b", "a", ()),
            ],
        ),
        Err(GraphError::Cycle { nodes }) if nodes == ["a", "b"]
    ));
    assert_eq!(
        graph.nodes().iter().map(|node| node.id).collect::<Vec<_>>(),
        ["root"]
    );
    assert!(graph.dependencies().is_empty());
}

#[test]
fn graph_extension_rejects_duplicate_node_ids_and_edges() {
    let mut graph = Graph::from_parts(
        [Node::new("root", true, ()), Node::new("leaf", true, ())],
        [Dependency::new("root", "leaf", ())],
    );
    assert!(matches!(
        graph.try_extend([Node::new("root", true, ())], []),
        Err(GraphError::DuplicateNodeId { id }) if id == "root"
    ));
    assert!(matches!(
        graph.try_extend(
            [],
            [
                Dependency::new("root", "leaf", ()),
                Dependency::new("root", "leaf", ())
            ],
        ),
        Err(GraphError::DuplicateDependency { .. })
    ));
    assert_eq!(graph.nodes().len(), 2);
    assert_eq!(graph.dependencies().len(), 1);
}

#[test]
fn retaining_nodes_removes_incident_edges_and_preserves_other_edges() {
    let mut graph = Graph::from_parts(
        [
            Node::new("a", true, ()),
            Node::new("b", true, ()),
            Node::new("c", true, ()),
            Node::new("d", true, ()),
        ],
        [
            Dependency::new("a", "b", ()),
            Dependency::new("b", "c", ()),
            Dependency::new("c", "d", ()),
        ],
    );
    graph.retain_nodes(|node| node.id != "b");

    assert_eq!(
        graph.nodes().iter().map(|node| node.id).collect::<Vec<_>>(),
        ["a", "c", "d"]
    );
    assert_eq!(graph.dependencies(), [Dependency::new("c", "d", ())]);
    assert_eq!(graph.topological_order().unwrap(), ["a", "c", "d"]);
}

#[test]
fn retaining_indexed_nodes_preserves_incremental_insertability() {
    let mut graph = Graph::from_parts(
        [Node::new("start", true, ()), Node::new("end", true, ())],
        [Dependency::new("start", "end", ())],
    );
    graph
        .try_extend([Node::new("transient", true, ())], [])
        .unwrap();
    graph.retain_nodes(|node| node.id != "transient");
    graph
        .try_insert_node(
            Node::new("job", true, ()),
            [
                Dependency::new("start", "job", ()),
                Dependency::new("job", "end", ()),
            ],
        )
        .unwrap();

    assert_eq!(graph.topological_order().unwrap(), ["start", "job", "end"]);
}

#[test]
fn ready_node_comparator_orders_only_ready_nodes_and_keeps_stable_ties() {
    let graph = Graph::from_parts(
        [
            Node::new("low", true, 2_u8),
            Node::new("high-first", true, 0_u8),
            Node::new("high-second", true, 0_u8),
            Node::new("dependent", true, 1_u8),
        ],
        [Dependency::new("low", "dependent", ())],
    );
    let order_by_priority =
        |left: &Node<&str, u8>, right: &Node<&str, u8>| left.metadata.cmp(&right.metadata);

    assert_eq!(
        graph
            .ready_nodes_by(&HashSet::new(), order_by_priority)
            .iter()
            .map(|node| node.id)
            .collect::<Vec<_>>(),
        ["high-first", "high-second", "low"]
    );
    assert_eq!(
        graph
            .ready_nodes_by(&HashSet::from(["low"]), order_by_priority)
            .iter()
            .map(|node| node.id)
            .collect::<Vec<_>>(),
        ["high-first", "high-second", "dependent"]
    );
}

#[test]
fn candidate_ready_view_checks_only_requested_nodes_and_keeps_graph_order_for_ties() {
    let graph = Graph::from_parts(
        [
            Node::new("low", true, 2_u8),
            Node::new("high-first", true, 0_u8),
            Node::new("high-second", true, 0_u8),
            Node::new("dependent", true, 1_u8),
            Node::new("not-requested", true, 0_u8),
        ],
        [Dependency::new("low", "dependent", ())],
    );
    let candidates = ["dependent", "high-second", "low", "high-first", "low"];
    let order_by_priority =
        |left: &Node<&str, u8>, right: &Node<&str, u8>| left.metadata.cmp(&right.metadata);

    assert_eq!(
        graph
            .ready_nodes_by_ids(&candidates, &HashSet::new(), order_by_priority)
            .unwrap()
            .iter()
            .map(|node| node.id)
            .collect::<Vec<_>>(),
        ["high-first", "high-second", "low"]
    );
}

#[test]
fn candidate_ready_view_rejects_unknown_node_ids() {
    let graph = Graph::<&str>::from_parts([Node::new("known", true, ())], []);

    assert!(matches!(
        graph.ready_nodes_by_ids(&["missing"], &HashSet::new(), |_, _| std::cmp::Ordering::Equal),
        Err(GraphError::UnknownNodeId { id }) if id == "missing"
    ));
}

#[test]
fn incremental_node_insertion_preserves_order_and_rolls_back_cycles() {
    let mut graph = Graph::from_parts(
        [Node::new("start", true, ()), Node::new("end", true, ())],
        [Dependency::new("start", "end", ())],
    );
    graph
        .try_insert_node(
            Node::new("job", true, ()),
            [
                Dependency::new("start", "job", ()),
                Dependency::new("job", "end", ()),
            ],
        )
        .unwrap();
    assert_eq!(graph.topological_order().unwrap(), ["start", "job", "end"]);

    assert!(matches!(
        graph.try_insert_node(
            Node::new("cycle", true, ()),
            [
                Dependency::new("end", "cycle", ()),
                Dependency::new("cycle", "start", ()),
            ],
        ),
        Err(GraphError::Cycle { .. })
    ));
    assert_eq!(graph.nodes().len(), 3);
    assert_eq!(graph.dependencies().len(), 3);
    assert_eq!(graph.topological_order().unwrap(), ["start", "job", "end"]);
}

#[test]
fn incremental_topological_labels_rebalance_without_losing_edges() {
    let mut graph = Graph::from_parts(
        [
            Node::new("start".to_owned(), true, ()),
            Node::new("end".to_owned(), true, ()),
        ],
        [Dependency::new("start".to_owned(), "end".to_owned(), ())],
    );

    for index in 0..300 {
        let job = format!("job-{index}");
        graph
            .try_insert_node(
                Node::new(job.clone(), true, ()),
                [
                    Dependency::new("start".to_owned(), job.clone(), ()),
                    Dependency::new(job, "end".to_owned(), ()),
                ],
            )
            .unwrap();
    }

    let order = graph.topological_order().unwrap();
    assert_eq!(order.len(), 302);
    assert_eq!(order.first().map(String::as_str), Some("start"));
    assert_eq!(order.last().map(String::as_str), Some("end"));
}

#[test]
fn combined_retention_rebuilds_indexes_and_preserves_incremental_updates() {
    let mut graph = Graph::from_parts(
        [
            Node::new("a", true, ()),
            Node::new("b", true, ()),
            Node::new("c", true, ()),
            Node::new("removed", true, ()),
        ],
        [
            Dependency::new("a", "b", "frame"),
            Dependency::new("b", "c", "job"),
            Dependency::new("c", "removed", "frame"),
        ],
    );
    graph
        .try_extend([Node::new("extra", true, ())], [])
        .unwrap();

    graph.retain_graph(
        |node| node.id != "removed",
        |dependency| dependency.metadata != "frame",
    );

    assert_eq!(
        graph.nodes().iter().map(|node| node.id).collect::<Vec<_>>(),
        ["a", "b", "c", "extra"]
    );
    assert_eq!(graph.dependencies(), [Dependency::new("b", "c", "job")]);
    assert_eq!(
        graph
            .ready_nodes_by_ids(&["extra", "c", "b", "a"], &HashSet::new(), |_, _| {
                std::cmp::Ordering::Equal
            },)
            .unwrap()
            .iter()
            .map(|node| node.id)
            .collect::<Vec<_>>(),
        ["a", "b", "extra"]
    );

    graph
        .try_insert_node(
            Node::new("tail", true, ()),
            [Dependency::new("c", "tail", "next")],
        )
        .unwrap();
    assert_eq!(
        graph.topological_order().unwrap(),
        ["a", "b", "c", "extra", "tail"]
    );
}

#[test]
fn retaining_dependencies_updates_ready_queries_after_indexing() {
    let mut graph = Graph::from_parts(
        [
            Node::new("a", true, ()),
            Node::new("b", true, ()),
            Node::new("c", true, ()),
            Node::new("d", true, ()),
        ],
        [
            Dependency::new("a", "b", "frame"),
            Dependency::new("b", "c", "job"),
        ],
    );
    graph
        .try_extend([Node::new("indexed", true, ())], [])
        .unwrap();
    graph.retain_dependencies(|dependency| dependency.metadata != "frame");

    assert_eq!(graph.dependencies(), [Dependency::new("b", "c", "job")]);
    assert_eq!(
        graph
            .ready_nodes_by_ids(&["a", "b", "c", "d"], &HashSet::new(), |_, _| {
                std::cmp::Ordering::Equal
            })
            .unwrap()
            .iter()
            .map(|node| node.id)
            .collect::<Vec<_>>(),
        ["a", "b", "d"]
    );
}
