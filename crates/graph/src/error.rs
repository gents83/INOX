use std::fmt;

/// Structural or pass-resource validation errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraphError<K = String> {
    DuplicateNodeId { id: K },
    UnknownNodeId { id: K },
    UnknownPredecessor { id: K },
    UnknownSuccessor { id: K },
    DuplicateDependency { predecessor: K, successor: K },
    ResourceNotProduced { predecessor: K, successor: K },
    ResourceNotConsumed { predecessor: K, successor: K },
    DisabledPredecessor { predecessor: K, successor: K },
    Cycle { nodes: Vec<K> },
}

impl<K: fmt::Debug> fmt::Display for GraphError<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateNodeId { id } => write!(f, "duplicate graph node id: {id:?}"),
            Self::UnknownNodeId { id } => write!(f, "unknown graph node id: {id:?}"),
            Self::UnknownPredecessor { id } => {
                write!(f, "unknown dependency predecessor: {id:?}")
            }
            Self::UnknownSuccessor { id } => write!(f, "unknown dependency successor: {id:?}"),
            Self::DuplicateDependency {
                predecessor,
                successor,
            } => write!(f, "duplicate dependency: {predecessor:?} -> {successor:?}"),
            Self::ResourceNotProduced {
                predecessor,
                successor,
            } => write!(
                f,
                "dependency resource is not produced by predecessor {predecessor:?} for {successor:?}"
            ),
            Self::ResourceNotConsumed {
                predecessor,
                successor,
            } => write!(
                f,
                "dependency resource is not consumed by successor {successor:?} from {predecessor:?}"
            ),
            Self::DisabledPredecessor {
                predecessor,
                successor,
            } => write!(
                f,
                "enabled successor {successor:?} depends on disabled predecessor {predecessor:?}"
            ),
            Self::Cycle { nodes } => {
                write!(f, "graph contains a cycle involving: {nodes:?}")
            }
        }
    }
}

impl<K: fmt::Debug> std::error::Error for GraphError<K> {}

/// The enabled node IDs in deterministic topological order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphValidation<K = String> {
    pub order: Vec<K>,
}

impl<K> GraphValidation<K> {
    pub fn topological_order(&self) -> &[K] {
        &self.order
    }
}
