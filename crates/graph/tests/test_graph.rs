use inox_graph::{Dependency, Graph, GraphError, GraphValidation, Node, PassResources};

fn node(
    name: &str,
    enabled: bool,
    reads: &[u32],
    writes: &[u32],
) -> Node<String, PassResources<u32>> {
    Node::new(
        name.to_owned(),
        enabled,
        PassResources::new(reads.to_vec(), writes.to_vec()),
    )
}

fn dependency(predecessor: &str, successor: &str, resource: u32) -> Dependency<String, u32> {
    Dependency::new(predecessor.to_owned(), successor.to_owned(), resource)
}

fn graph(
    nodes: Vec<Node<String, PassResources<u32>>>,
    dependencies: Vec<Dependency<String, u32>>,
) -> Graph<String, PassResources<u32>, u32> {
    Graph::new(nodes, dependencies)
}

#[test]
fn empty_graph_validates() {
    assert_eq!(
        Graph::<u32>::new(Vec::new(), Vec::new())
            .topological_order()
            .unwrap(),
        Vec::<u32>::new()
    );
}

#[test]
fn stable_order_uses_declaration_order_for_ready_nodes() {
    let graph = graph(
        vec![
            node("join", true, &[1, 2], &[3]),
            node("first", true, &[], &[1]),
            node("second", true, &[], &[2]),
        ],
        vec![
            dependency("first", "join", 1),
            dependency("second", "join", 2),
        ],
    );

    assert_eq!(
        graph.validate_pass_resources().unwrap().topological_order(),
        ["first", "second", "join"]
    );
}

#[test]
fn duplicate_node_ids_are_rejected() {
    let graph = graph(
        vec![node("same", true, &[], &[]), node("same", false, &[], &[])],
        Vec::new(),
    );

    assert!(matches!(
        graph.validate(),
        Err(GraphError::DuplicateNodeId { id }) if id == "same"
    ));
}

#[test]
fn unknown_endpoints_are_rejected() {
    let predecessor_unknown = graph(
        vec![node("consumer", true, &[1], &[])],
        vec![dependency("producer", "consumer", 1)],
    );
    assert!(matches!(
        predecessor_unknown.validate(),
        Err(GraphError::UnknownPredecessor { id }) if id == "producer"
    ));

    let successor_unknown = graph(
        vec![node("producer", true, &[], &[1])],
        vec![dependency("producer", "consumer", 1)],
    );
    assert!(matches!(
        successor_unknown.validate(),
        Err(GraphError::UnknownSuccessor { id }) if id == "consumer"
    ));
}

#[test]
fn cycles_are_rejected_with_deterministic_members() {
    let graph = graph(
        vec![
            node("a", true, &[2], &[1]),
            node("b", true, &[1], &[2]),
            node("independent", true, &[], &[]),
        ],
        vec![dependency("a", "b", 1), dependency("b", "a", 2)],
    );

    assert!(matches!(
        graph.validate(),
        Err(GraphError::Cycle { nodes }) if nodes == ["a", "b"]
    ));
}

#[test]
fn cycle_diagnostics_exclude_nodes_downstream_of_cycle() {
    let graph = graph(
        vec![
            node("a", true, &[2], &[1]),
            node("b", true, &[1], &[2, 3]),
            node("downstream", true, &[3], &[]),
        ],
        vec![
            dependency("a", "b", 1),
            dependency("b", "a", 2),
            dependency("b", "downstream", 3),
        ],
    );

    assert!(matches!(
        graph.validate(),
        Err(GraphError::Cycle { nodes }) if nodes == ["a", "b"]
    ));
}

#[test]
fn duplicate_dependencies_are_rejected() {
    let graph = graph(
        vec![
            node("producer", true, &[], &[1]),
            node("consumer", true, &[1], &[]),
        ],
        vec![
            dependency("producer", "consumer", 1),
            dependency("producer", "consumer", 1),
        ],
    );

    assert!(matches!(
        graph.validate(),
        Err(GraphError::DuplicateDependency { predecessor, successor })
            if predecessor == "producer" && successor == "consumer"
    ));
}

#[test]
fn disabled_nodes_are_retained_but_not_scheduled() {
    let graph = graph(
        vec![
            node("disabled", false, &[], &[1]),
            node("active", true, &[], &[]),
        ],
        Vec::new(),
    );

    let validation = graph.validate_pass_resources().unwrap();
    assert_eq!(validation.order, ["active"]);
    assert_eq!(graph.nodes()[0].id, "disabled");
}

#[test]
fn resource_handoff_errors_precede_cycle_diagnostics() {
    let graph = graph(
        vec![node("a", true, &[], &[]), node("b", true, &[], &[])],
        vec![dependency("a", "b", 1), dependency("b", "a", 2)],
    );

    assert!(matches!(
        graph.validate_pass_resources(),
        Err(GraphError::ResourceNotProduced { predecessor, successor })
            if predecessor == "a" && successor == "b"
    ));
}

#[test]
fn earlier_resource_error_precedes_a_later_unknown_endpoint() {
    let graph = graph(
        vec![
            node("producer", true, &[], &[]),
            node("consumer", true, &[1], &[]),
        ],
        vec![
            dependency("producer", "consumer", 1),
            dependency("producer", "missing", 2),
        ],
    );

    assert!(matches!(
        graph.validate_pass_resources(),
        Err(GraphError::ResourceNotProduced { predecessor, successor })
            if predecessor == "producer" && successor == "consumer"
    ));
}

#[test]
fn earlier_resource_error_precedes_a_later_duplicate_edge() {
    let graph = graph(
        vec![
            node("producer", true, &[], &[]),
            node("consumer", true, &[1], &[]),
        ],
        vec![
            dependency("producer", "consumer", 1),
            dependency("producer", "consumer", 1),
        ],
    );

    assert!(matches!(
        graph.validate_pass_resources(),
        Err(GraphError::ResourceNotProduced { predecessor, successor })
            if predecessor == "producer" && successor == "consumer"
    ));
}

#[test]
fn resource_handoff_requires_producer_and_consumer_metadata() {
    let not_produced = graph(
        vec![
            node("producer", true, &[], &[]),
            node("consumer", true, &[1], &[]),
        ],
        vec![dependency("producer", "consumer", 1)],
    );
    assert!(matches!(
        not_produced.validate_pass_resources(),
        Err(GraphError::ResourceNotProduced { .. })
    ));

    let not_consumed = graph(
        vec![
            node("producer", true, &[], &[1]),
            node("consumer", true, &[], &[]),
        ],
        vec![dependency("producer", "consumer", 1)],
    );
    assert!(matches!(
        not_consumed.validate_pass_resources(),
        Err(GraphError::ResourceNotConsumed { .. })
    ));
}

#[test]
fn disabled_dependency_to_enabled_consumer_is_rejected() {
    let graph = graph(
        vec![
            node("disabled", false, &[], &[1]),
            node("active", true, &[1], &[]),
        ],
        vec![dependency("disabled", "active", 1)],
    );

    assert!(matches!(
        graph.validate(),
        Err(GraphError::DisabledPredecessor { predecessor, successor })
            if predecessor == "disabled" && successor == "active"
    ));
}

#[test]
fn graph_validation_exposes_topological_order() {
    let validation = GraphValidation {
        order: vec!["earlier", "later"],
    };
    assert_eq!(validation.topological_order(), ["earlier", "later"]);
}

#[test]
fn pass_resource_validation_accepts_non_string_node_ids() {
    let graph: Graph<u32, PassResources<u16>, u16> = Graph::new(
        vec![
            Node::new(1, true, PassResources::new(vec![], vec![7])),
            Node::new(2, true, PassResources::new(vec![7], vec![])),
        ],
        vec![Dependency::new(1, 2, 7)],
    );

    assert_eq!(graph.validate_pass_resources().unwrap().order, [1, 2]);
}
