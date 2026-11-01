use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::hash::Hash;

use crate::{Dependency, GraphError, GraphValidation, Node};

#[derive(Clone, Debug)]
struct GraphIndex<K, E> {
    node_indices: HashMap<K, usize>,
    incoming: Vec<Vec<usize>>,
    outgoing: Vec<Vec<usize>>,
    edge_keys: HashSet<(K, K, E)>,
    order_labels: Vec<u128>,
    max_order_label: u128,
}

impl<K, E> GraphIndex<K, E>
where
    K: Clone + Eq + Hash,
    E: Clone + Eq + Hash,
{
    fn build<N>(
        nodes: &[Node<K, N>],
        dependencies: &[Dependency<K, E>],
        topological_order: &[K],
    ) -> Self {
        let node_indices: HashMap<K, usize> = nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (node.id.clone(), index))
            .collect();
        let mut incoming = vec![Vec::new(); nodes.len()];
        let mut outgoing = vec![Vec::new(); nodes.len()];
        let mut edge_keys = HashSet::with_capacity(dependencies.len());
        for dependency in dependencies {
            let Some(&predecessor) = node_indices.get(&dependency.predecessor) else {
                continue;
            };
            let Some(&successor) = node_indices.get(&dependency.successor) else {
                continue;
            };
            incoming[successor].push(predecessor);
            outgoing[predecessor].push(successor);
            edge_keys.insert((
                dependency.predecessor.clone(),
                dependency.successor.clone(),
                dependency.metadata.clone(),
            ));
        }

        let mut order_labels = vec![u128::MAX; nodes.len()];
        let spacing = u128::MAX / (topological_order.len() as u128 + 1);
        for (position, id) in topological_order.iter().enumerate() {
            if let Some(&index) = node_indices.get(id) {
                order_labels[index] = spacing * (position as u128 + 1);
            }
        }
        let max_order_label = order_labels
            .iter()
            .copied()
            .filter(|&label| label != u128::MAX)
            .max()
            .unwrap_or(0);

        Self {
            node_indices,
            incoming,
            outgoing,
            edge_keys,
            order_labels,
            max_order_label,
        }
    }
}

impl<K, E> GraphIndex<K, E> {
    fn rebalance_order_labels(&mut self) {
        let mut ordered: Vec<usize> = self
            .order_labels
            .iter()
            .enumerate()
            .filter_map(|(index, &label)| (label != u128::MAX).then_some(index))
            .collect();
        ordered.sort_by_key(|&index| self.order_labels[index]);
        let spacing = u128::MAX / (ordered.len() as u128 + 1);
        let count = ordered.len();
        for (position, index) in ordered.into_iter().enumerate() {
            self.order_labels[index] = spacing * (position as u128 + 1);
        }
        self.max_order_label = spacing * count as u128;
    }
}

/// A declaration-order-stable directed graph.
#[derive(Clone, Debug)]
pub struct Graph<K, N = (), E = ()> {
    nodes: Vec<Node<K, N>>,
    dependencies: Vec<Dependency<K, E>>,
    index: Option<GraphIndex<K, E>>,
}

impl<K: PartialEq, N: PartialEq, E: PartialEq> PartialEq for Graph<K, N, E> {
    fn eq(&self, other: &Self) -> bool {
        self.nodes == other.nodes && self.dependencies == other.dependencies
    }
}

impl<K: Eq, N: Eq, E: Eq> Eq for Graph<K, N, E> {}

impl<K, N, E> Graph<K, N, E> {
    pub fn new(nodes: Vec<Node<K, N>>, dependencies: Vec<Dependency<K, E>>) -> Self {
        Self {
            nodes,
            dependencies,
            index: None,
        }
    }

    pub fn from_parts(
        nodes: impl IntoIterator<Item = Node<K, N>>,
        dependencies: impl IntoIterator<Item = Dependency<K, E>>,
    ) -> Self {
        Self::new(
            nodes.into_iter().collect(),
            dependencies.into_iter().collect(),
        )
    }

    pub fn nodes(&self) -> &[Node<K, N>] {
        &self.nodes
    }

    pub fn dependencies(&self) -> &[Dependency<K, E>] {
        &self.dependencies
    }

    /// Adds nodes and dependencies only when the resulting graph is valid.
    pub fn try_extend(
        &mut self,
        nodes: impl IntoIterator<Item = Node<K, N>>,
        dependencies: impl IntoIterator<Item = Dependency<K, E>>,
    ) -> Result<(), GraphError<K>>
    where
        K: Clone + Eq + Hash,
        N: Clone,
        E: Clone + Eq + Hash,
    {
        let mut nodes = nodes.into_iter();
        let dependencies = dependencies.into_iter();
        if nodes.size_hint() == (1, Some(1))
            && dependencies.size_hint() == (0, Some(0))
            && self.index.is_some()
        {
            return self.try_append_isolated_node(nodes.next().unwrap());
        }

        let nodes: Vec<_> = nodes.collect();
        let dependencies: Vec<_> = dependencies.collect();
        if dependencies.is_empty() && self.index.is_some() {
            return self.try_extend_isolated_nodes(nodes);
        }
        if nodes.len() == 1 {
            return self.try_insert_node(nodes.into_iter().next().unwrap(), dependencies);
        }
        self.try_extend_validated(nodes, dependencies)
    }

    fn try_append_isolated_node(&mut self, node: Node<K, N>) -> Result<(), GraphError<K>>
    where
        K: Clone + Eq + Hash,
        N: Clone,
        E: Clone + Eq + Hash,
    {
        if self.index.is_none() {
            return self.try_extend_validated(vec![node], Vec::new());
        }

        let node_index = self.nodes.len();
        let index = self.index.as_mut().expect("index checked above");
        match index.node_indices.entry(node.id.clone()) {
            std::collections::hash_map::Entry::Occupied(_) => {
                return Err(GraphError::DuplicateNodeId { id: node.id });
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(node_index);
            }
        }
        index.incoming.push(Vec::new());
        index.outgoing.push(Vec::new());
        let order_label = if node.enabled {
            if u128::MAX - index.max_order_label <= 1 {
                index.rebalance_order_labels();
            }
            index.max_order_label + (u128::MAX - index.max_order_label) / 2
        } else {
            u128::MAX
        };
        index.order_labels.push(order_label);
        if node.enabled {
            index.max_order_label = order_label;
        }
        self.nodes.push(node);
        Ok(())
    }

    fn try_extend_isolated_nodes(&mut self, nodes: Vec<Node<K, N>>) -> Result<(), GraphError<K>>
    where
        K: Clone + Eq + Hash,
        E: Clone + Eq + Hash,
    {
        let index = self
            .index
            .as_ref()
            .expect("indexed graph uses fast extension");
        let mut added = HashSet::with_capacity(nodes.len());
        for node in &nodes {
            if index.node_indices.contains_key(&node.id) || !added.insert(node.id.clone()) {
                return Err(GraphError::DuplicateNodeId {
                    id: node.id.clone(),
                });
            }
        }

        let index = self
            .index
            .as_mut()
            .expect("indexed graph uses fast extension");
        let mut latest = index.max_order_label;
        for node in nodes {
            let node_index = self.nodes.len();
            index.node_indices.insert(node.id.clone(), node_index);
            index.incoming.push(Vec::new());
            index.outgoing.push(Vec::new());
            let order_label = if node.enabled {
                if u128::MAX - latest <= 1 {
                    index.rebalance_order_labels();
                    latest = index.max_order_label;
                }
                latest + (u128::MAX - latest) / 2
            } else {
                u128::MAX
            };
            if node.enabled {
                latest = order_label;
            }
            index.order_labels.push(order_label);
            self.nodes.push(node);
        }
        index.max_order_label = latest;
        Ok(())
    }

    fn try_extend_validated(
        &mut self,
        nodes: Vec<Node<K, N>>,
        dependencies: Vec<Dependency<K, E>>,
    ) -> Result<(), GraphError<K>>
    where
        K: Clone + Eq + Hash,
        N: Clone,
        E: Clone + Eq + Hash,
    {
        let mut candidate = self.clone();
        candidate.nodes.extend(nodes);
        candidate.dependencies.extend(dependencies);
        let validation = candidate.validate()?;
        candidate.index = Some(GraphIndex::build(
            &candidate.nodes,
            &candidate.dependencies,
            &validation.order,
        ));
        *self = candidate;
        Ok(())
    }

    /// Adds one node and its incident edges while preserving the cached topological order.
    pub fn try_insert_node(
        &mut self,
        node: Node<K, N>,
        dependencies: impl IntoIterator<Item = Dependency<K, E>>,
    ) -> Result<(), GraphError<K>>
    where
        K: Clone + Eq + Hash,
        N: Clone,
        E: Clone + Eq + Hash,
    {
        let dependencies: Vec<_> = dependencies.into_iter().collect();
        let Some(index) = self.index.as_ref() else {
            return self.try_extend_validated(vec![node], dependencies);
        };
        if index.node_indices.contains_key(&node.id) {
            return Err(GraphError::DuplicateNodeId { id: node.id });
        }
        if dependencies
            .iter()
            .any(|dependency| dependency.predecessor != node.id && dependency.successor != node.id)
        {
            return self.try_extend_validated(vec![node], dependencies);
        }
        if !node.enabled {
            return self.try_extend_validated(vec![node], dependencies);
        }

        let node_index = self.nodes.len();
        let (latest_predecessor, earliest_successor, requires_full_validation) = {
            let index = self.index.as_ref().expect("index checked above");
            let mut seen_edges: Option<HashSet<(K, K, E)>> = None;
            let mut latest_predecessor: Option<usize> = None;
            let mut earliest_successor: Option<usize> = None;
            let mut requires_full_validation = false;

            for (dependency_index, dependency) in dependencies.iter().enumerate() {
                let predecessor = if dependency.predecessor == node.id {
                    node_index
                } else {
                    *index
                        .node_indices
                        .get(&dependency.predecessor)
                        .ok_or_else(|| GraphError::UnknownPredecessor {
                            id: dependency.predecessor.clone(),
                        })?
                };
                let successor = if dependency.successor == node.id {
                    node_index
                } else {
                    *index
                        .node_indices
                        .get(&dependency.successor)
                        .ok_or_else(|| GraphError::UnknownSuccessor {
                            id: dependency.successor.clone(),
                        })?
                };

                if predecessor == successor {
                    return Err(GraphError::Cycle {
                        nodes: vec![node.id.clone()],
                    });
                }
                let predecessor_enabled = if predecessor == node_index {
                    node.enabled
                } else {
                    self.nodes[predecessor].enabled
                };
                let successor_enabled = if successor == node_index {
                    node.enabled
                } else {
                    self.nodes[successor].enabled
                };
                if !predecessor_enabled && successor_enabled {
                    return Err(GraphError::DisabledPredecessor {
                        predecessor: dependency.predecessor.clone(),
                        successor: dependency.successor.clone(),
                    });
                }
                let duplicate_in_batch = if dependencies.len() <= 4 {
                    dependencies[..dependency_index].iter().any(|previous| {
                        previous.predecessor == dependency.predecessor
                            && previous.successor == dependency.successor
                            && previous.metadata == dependency.metadata
                    })
                } else {
                    !seen_edges
                        .get_or_insert_with(|| HashSet::with_capacity(dependencies.len()))
                        .insert((
                            dependency.predecessor.clone(),
                            dependency.successor.clone(),
                            dependency.metadata.clone(),
                        ))
                };
                if index.edge_keys.contains(&(
                    dependency.predecessor.clone(),
                    dependency.successor.clone(),
                    dependency.metadata.clone(),
                )) || duplicate_in_batch
                {
                    return Err(GraphError::DuplicateDependency {
                        predecessor: dependency.predecessor.clone(),
                        successor: dependency.successor.clone(),
                    });
                }

                if predecessor != node_index {
                    let label = index.order_labels[predecessor];
                    if label == u128::MAX {
                        requires_full_validation = true;
                    } else {
                        latest_predecessor =
                            Some(latest_predecessor.map_or(predecessor, |current| {
                                if label > index.order_labels[current] {
                                    predecessor
                                } else {
                                    current
                                }
                            }));
                    }
                }
                if successor != node_index {
                    let label = index.order_labels[successor];
                    if label == u128::MAX {
                        requires_full_validation = true;
                    } else {
                        earliest_successor =
                            Some(earliest_successor.map_or(successor, |current| {
                                if label < index.order_labels[current] {
                                    successor
                                } else {
                                    current
                                }
                            }));
                    }
                }
            }
            (
                latest_predecessor,
                earliest_successor,
                requires_full_validation,
            )
        };

        if requires_full_validation {
            return self.try_extend_validated(vec![node], dependencies);
        }
        let order_label = {
            let index = self.index.as_mut().expect("index checked above");
            let mut lower =
                latest_predecessor.map_or(0, |predecessor| index.order_labels[predecessor]);
            let mut upper =
                earliest_successor.map_or(u128::MAX, |successor| index.order_labels[successor]);
            if upper.saturating_sub(lower) <= 1 {
                index.rebalance_order_labels();
                lower = latest_predecessor.map_or(0, |predecessor| index.order_labels[predecessor]);
                upper =
                    earliest_successor.map_or(u128::MAX, |successor| index.order_labels[successor]);
            }
            (upper.saturating_sub(lower) > 1).then(|| lower + (upper - lower) / 2)
        };
        let Some(order_label) = order_label else {
            return self.try_extend_validated(vec![node], dependencies);
        };

        self.nodes.push(node);
        let index = self.index.as_mut().expect("index checked above");
        index
            .node_indices
            .insert(self.nodes[node_index].id.clone(), node_index);
        index.incoming.push(Vec::new());
        index.outgoing.push(Vec::new());
        index.order_labels.push(order_label);
        index.max_order_label = index.max_order_label.max(order_label);

        for dependency in dependencies {
            let predecessor = index.node_indices[&dependency.predecessor];
            let successor = index.node_indices[&dependency.successor];
            index.outgoing[predecessor].push(successor);
            index.incoming[successor].push(predecessor);
            index.edge_keys.insert((
                dependency.predecessor.clone(),
                dependency.successor.clone(),
                dependency.metadata.clone(),
            ));
            self.dependencies.push(dependency);
        }
        Ok(())
    }

    /// Retains matching nodes and dependencies, rebuilding cached indexes once.
    pub fn retain_graph(
        &mut self,
        mut keep_node: impl FnMut(&Node<K, N>) -> bool,
        mut keep_dependency: impl FnMut(&Dependency<K, E>) -> bool,
    ) where
        K: Clone + Eq + Hash,
        E: Clone + Eq + Hash,
    {
        let retained: HashSet<K> = self
            .nodes
            .iter()
            .filter(|node| keep_node(node))
            .map(|node| node.id.clone())
            .collect();
        let topological_ids = self.index.as_ref().map(|index| {
            let mut ordered: Vec<(u128, K)> = index
                .order_labels
                .iter()
                .enumerate()
                .filter(|&(node_index, &label)| {
                    label != u128::MAX && retained.contains(&self.nodes[node_index].id)
                })
                .map(|(node_index, &label)| (label, self.nodes[node_index].id.clone()))
                .collect();
            ordered.sort_by_key(|(label, _)| *label);
            ordered.into_iter().map(|(_, id)| id).collect::<Vec<_>>()
        });
        self.nodes.retain(|node| retained.contains(&node.id));
        self.dependencies.retain(|dependency| {
            retained.contains(&dependency.predecessor)
                && retained.contains(&dependency.successor)
                && keep_dependency(dependency)
        });
        self.index = topological_ids.map(|topological_ids| {
            GraphIndex::build(&self.nodes, &self.dependencies, &topological_ids)
        });
    }

    /// Removes nodes that do not satisfy `keep`, along with their incident edges.
    pub fn retain_nodes(&mut self, mut keep: impl FnMut(&Node<K, N>) -> bool)
    where
        K: Clone + Eq + Hash,
        E: Clone + Eq + Hash,
    {
        let retained: HashSet<K> = self
            .nodes
            .iter()
            .filter(|node| keep(node))
            .map(|node| node.id.clone())
            .collect();
        let topological_ids = self.index.as_ref().map(|index| {
            let mut ordered: Vec<(u128, K)> = index
                .order_labels
                .iter()
                .enumerate()
                .filter(|&(node_index, &label)| {
                    label != u128::MAX && retained.contains(&self.nodes[node_index].id)
                })
                .map(|(node_index, &label)| (label, self.nodes[node_index].id.clone()))
                .collect();
            ordered.sort_by_key(|(label, _)| *label);
            ordered.into_iter().map(|(_, id)| id).collect::<Vec<_>>()
        });
        self.nodes.retain(|node| retained.contains(&node.id));
        self.dependencies.retain(|dependency| {
            retained.contains(&dependency.predecessor) && retained.contains(&dependency.successor)
        });
        self.index = topological_ids.map(|topological_ids| {
            GraphIndex::build(&self.nodes, &self.dependencies, &topological_ids)
        });
    }

    /// Removes dependencies that do not satisfy `keep` and updates cached indexes.
    pub fn retain_dependencies(&mut self, mut keep: impl FnMut(&Dependency<K, E>) -> bool)
    where
        K: Clone + Eq + Hash,
        E: Clone + Eq + Hash,
    {
        self.dependencies.retain(|dependency| keep(dependency));
        if let Some(index) = &mut self.index {
            let mut incoming = vec![Vec::new(); self.nodes.len()];
            let mut outgoing = vec![Vec::new(); self.nodes.len()];
            let mut edge_keys = HashSet::with_capacity(self.dependencies.len());
            for dependency in &self.dependencies {
                let Some(&predecessor) = index.node_indices.get(&dependency.predecessor) else {
                    continue;
                };
                let Some(&successor) = index.node_indices.get(&dependency.successor) else {
                    continue;
                };
                incoming[successor].push(predecessor);
                outgoing[predecessor].push(successor);
                edge_keys.insert((
                    dependency.predecessor.clone(),
                    dependency.successor.clone(),
                    dependency.metadata.clone(),
                ));
            }
            index.incoming = incoming;
            index.outgoing = outgoing;
            index.edge_keys = edge_keys;
        }
    }
}

impl<K, N, E> Graph<K, N, E>
where
    K: Clone + Eq + Hash,
    E: Eq + Hash,
{
    /// Validates node IDs and dependency declarations without checking for cycles.
    pub(crate) fn validate_structure(&self) -> Result<HashMap<K, usize>, GraphError<K>> {
        self.validate_structure_with(|_, _, _| Ok(()))
    }

    /// Validates each dependency before invoking its caller-specific checks.
    pub(crate) fn validate_structure_with(
        &self,
        mut validate_edge: impl FnMut(
            &Dependency<K, E>,
            &Node<K, N>,
            &Node<K, N>,
        ) -> Result<(), GraphError<K>>,
    ) -> Result<HashMap<K, usize>, GraphError<K>> {
        let mut indices = HashMap::with_capacity(self.nodes.len());
        for (index, node) in self.nodes.iter().enumerate() {
            if indices.insert(node.id.clone(), index).is_some() {
                return Err(GraphError::DuplicateNodeId {
                    id: node.id.clone(),
                });
            }
        }

        let mut seen_dependencies = HashSet::with_capacity(self.dependencies.len());
        for dependency in &self.dependencies {
            let predecessor_index =
                indices
                    .get(&dependency.predecessor)
                    .copied()
                    .ok_or_else(|| GraphError::UnknownPredecessor {
                        id: dependency.predecessor.clone(),
                    })?;
            let successor_index = indices.get(&dependency.successor).copied().ok_or_else(|| {
                GraphError::UnknownSuccessor {
                    id: dependency.successor.clone(),
                }
            })?;

            let predecessor = &self.nodes[predecessor_index];
            let successor = &self.nodes[successor_index];
            if !predecessor.enabled && successor.enabled {
                return Err(GraphError::DisabledPredecessor {
                    predecessor: dependency.predecessor.clone(),
                    successor: dependency.successor.clone(),
                });
            }

            if !seen_dependencies.insert((
                &dependency.predecessor,
                &dependency.successor,
                &dependency.metadata,
            )) {
                return Err(GraphError::DuplicateDependency {
                    predecessor: dependency.predecessor.clone(),
                    successor: dependency.successor.clone(),
                });
            }
            validate_edge(dependency, predecessor, successor)?;
        }
        Ok(indices)
    }

    /// Validates declarations and returns enabled nodes in stable topological order.
    pub fn validate(&self) -> Result<GraphValidation<K>, GraphError<K>> {
        let indices = self.validate_structure()?;
        let active_indices: Vec<usize> = self
            .nodes
            .iter()
            .enumerate()
            .filter_map(|(index, node)| node.enabled.then_some(index))
            .collect();
        let mut indegree = vec![0usize; self.nodes.len()];
        let mut successors = vec![Vec::<usize>::new(); self.nodes.len()];
        for dependency in &self.dependencies {
            let predecessor = indices[&dependency.predecessor];
            let successor = indices[&dependency.successor];
            if self.nodes[predecessor].enabled && self.nodes[successor].enabled {
                indegree[successor] += 1;
                successors[predecessor].push(successor);
            }
        }

        let mut ready = BinaryHeap::with_capacity(active_indices.len());
        ready.extend(
            active_indices
                .iter()
                .copied()
                .filter(|&index| indegree[index] == 0)
                .map(Reverse),
        );
        let mut order = Vec::with_capacity(active_indices.len());
        while let Some(Reverse(index)) = ready.pop() {
            order.push(self.nodes[index].id.clone());
            for successor in successors[index].iter().copied() {
                indegree[successor] -= 1;
                if indegree[successor] == 0 {
                    ready.push(Reverse(successor));
                }
            }
        }

        if order.len() != active_indices.len() {
            let scheduled: HashSet<&K> = order.iter().collect();
            let mut candidates = vec![false; self.nodes.len()];
            for &index in &active_indices {
                candidates[index] = !scheduled.contains(&self.nodes[index].id);
            }
            let cycle_indices = cycle_members(&successors, &candidates);
            let nodes = active_indices
                .iter()
                .filter_map(|&index| cycle_indices[index].then_some(self.nodes[index].id.clone()))
                .collect();
            return Err(GraphError::Cycle { nodes });
        }

        Ok(GraphValidation { order })
    }

    pub fn topological_order(&self) -> Result<Vec<K>, GraphError<K>> {
        Ok(self.validate()?.order)
    }

    pub fn contains_node(&self, id: &K) -> bool {
        self.index.as_ref().map_or_else(
            || self.nodes.iter().any(|node| &node.id == id),
            |index| index.node_indices.contains_key(id),
        )
    }

    pub fn node(&self, id: &K) -> Option<&Node<K, N>> {
        if let Some(index) = &self.index {
            index
                .node_indices
                .get(id)
                .map(|&node_index| &self.nodes[node_index])
        } else {
            self.nodes.iter().find(|node| &node.id == id)
        }
    }

    /// Checks readiness using the indexed incoming edges when the graph is validated.
    pub fn is_ready(&self, id: &K, completed: &HashSet<K>) -> Result<bool, GraphError<K>> {
        let node_index = if let Some(index) = &self.index {
            *index
                .node_indices
                .get(id)
                .ok_or_else(|| GraphError::UnknownNodeId { id: id.clone() })?
        } else {
            self.nodes
                .iter()
                .position(|node| &node.id == id)
                .ok_or_else(|| GraphError::UnknownNodeId { id: id.clone() })?
        };
        let node = &self.nodes[node_index];
        if !node.enabled || completed.contains(id) {
            return Ok(false);
        }
        if let Some(index) = &self.index {
            Ok(index.incoming[node_index]
                .iter()
                .all(|&predecessor| completed.contains(&self.nodes[predecessor].id)))
        } else {
            Ok(self.dependencies.iter().all(|dependency| {
                dependency.successor != node.id || completed.contains(&dependency.predecessor)
            }))
        }
    }

    /// Returns enabled nodes whose enabled predecessors are all completed.
    pub fn ready_nodes<'a>(&'a self, completed: &HashSet<K>) -> Vec<&'a Node<K, N>> {
        if let Some(index) = &self.index {
            return self
                .nodes
                .iter()
                .enumerate()
                .filter(|(node_index, node)| {
                    node.enabled
                        && !completed.contains(&node.id)
                        && index.incoming[*node_index]
                            .iter()
                            .all(|&predecessor| completed.contains(&self.nodes[predecessor].id))
                })
                .map(|(_, node)| node)
                .collect();
        }
        self.nodes
            .iter()
            .filter(|node| {
                node.enabled
                    && !completed.contains(&node.id)
                    && self.dependencies.iter().all(|dependency| {
                        dependency.successor != node.id
                            || completed.contains(&dependency.predecessor)
                    })
            })
            .collect()
    }

    /// Returns ready nodes for the requested IDs in comparator order.
    /// Comparator ties use graph declaration order, regardless of candidate order.
    pub fn ready_nodes_by_ids<'a>(
        &'a self,
        candidate_ids: &[K],
        completed: &HashSet<K>,
        mut compare: impl FnMut(&Node<K, N>, &Node<K, N>) -> Ordering,
    ) -> Result<Vec<&'a Node<K, N>>, GraphError<K>> {
        let mut seen = HashSet::with_capacity(candidate_ids.len());
        let mut ready = Vec::with_capacity(candidate_ids.len());
        if let Some(index) = &self.index {
            for id in candidate_ids {
                let node_index = *index
                    .node_indices
                    .get(id)
                    .ok_or_else(|| GraphError::UnknownNodeId { id: id.clone() })?;
                if !seen.insert(node_index) {
                    continue;
                }
                let node = &self.nodes[node_index];
                if node.enabled
                    && !completed.contains(id)
                    && index.incoming[node_index]
                        .iter()
                        .all(|&predecessor| completed.contains(&self.nodes[predecessor].id))
                {
                    ready.push((node_index, node));
                }
            }
        } else {
            self.validate()?;
            for id in candidate_ids {
                let node_index = self
                    .nodes
                    .iter()
                    .position(|node| &node.id == id)
                    .ok_or_else(|| GraphError::UnknownNodeId { id: id.clone() })?;
                if !seen.insert(node_index) {
                    continue;
                }
                let node = &self.nodes[node_index];
                if node.enabled
                    && !completed.contains(id)
                    && self.dependencies.iter().all(|dependency| {
                        dependency.successor != node.id
                            || completed.contains(&dependency.predecessor)
                    })
                {
                    ready.push((node_index, node));
                }
            }
        }
        ready.sort_by(|(left_index, left), (right_index, right)| {
            compare(left, right).then_with(|| left_index.cmp(right_index))
        });
        Ok(ready.into_iter().map(|(_, node)| node).collect())
    }

    /// Returns ready nodes in comparator order, preserving declaration order for ties.
    pub fn ready_nodes_by<'a>(
        &'a self,
        completed: &HashSet<K>,
        mut compare: impl FnMut(&Node<K, N>, &Node<K, N>) -> Ordering,
    ) -> Vec<&'a Node<K, N>> {
        let mut ready = self.ready_nodes(completed);
        ready.sort_by(|left, right| compare(left, right));
        ready
    }
}

/// Finds nodes belonging to cyclic strongly connected components.
fn cycle_members(successors: &[Vec<usize>], candidates: &[bool]) -> Vec<bool> {
    struct Tarjan<'a> {
        successors: &'a [Vec<usize>],
        candidates: &'a [bool],
        next_index: usize,
        indices: Vec<Option<usize>>,
        lowlinks: Vec<usize>,
        stack: Vec<usize>,
        on_stack: Vec<bool>,
        cyclic: Vec<bool>,
    }

    impl Tarjan<'_> {
        fn visit(&mut self, vertex: usize) {
            self.indices[vertex] = Some(self.next_index);
            self.lowlinks[vertex] = self.next_index;
            self.next_index += 1;
            self.stack.push(vertex);
            self.on_stack[vertex] = true;

            for successor in self.successors[vertex].iter().copied() {
                if !self.candidates[successor] {
                    continue;
                }
                match self.indices[successor] {
                    None => {
                        self.visit(successor);
                        self.lowlinks[vertex] = self.lowlinks[vertex].min(self.lowlinks[successor]);
                    }
                    Some(successor_index) if self.on_stack[successor] => {
                        self.lowlinks[vertex] = self.lowlinks[vertex].min(successor_index);
                    }
                    Some(_) => {}
                }
            }

            if self.lowlinks[vertex] != self.indices[vertex].expect("vertex indexed on entry") {
                return;
            }

            let mut component = Vec::new();
            while let Some(member) = self.stack.pop() {
                self.on_stack[member] = false;
                component.push(member);
                if member == vertex {
                    break;
                }
            }
            if component.len() > 1 || self.successors[vertex].contains(&vertex) {
                for member in component {
                    self.cyclic[member] = true;
                }
            }
        }
    }

    let mut tarjan = Tarjan {
        successors,
        candidates,
        next_index: 0,
        indices: vec![None; successors.len()],
        lowlinks: vec![0; successors.len()],
        stack: Vec::new(),
        on_stack: vec![false; successors.len()],
        cyclic: vec![false; successors.len()],
    };
    for (vertex, &candidate) in candidates.iter().enumerate() {
        if candidate && tarjan.indices[vertex].is_none() {
            tarjan.visit(vertex);
        }
    }
    tarjan.cyclic
}
