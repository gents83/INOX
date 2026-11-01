use std::hash::Hash;

use crate::{Graph, GraphError, GraphValidation};

/// Resource accesses declared by a render-pass graph node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PassResources<R> {
    pub reads: Vec<R>,
    pub writes: Vec<R>,
}

impl<R> PassResources<R> {
    pub fn new(reads: Vec<R>, writes: Vec<R>) -> Self {
        Self { reads, writes }
    }
}

impl<K, R> Graph<K, PassResources<R>, R>
where
    K: Clone + Eq + Hash,
    R: Eq + Hash,
{
    /// Validates the DAG and each declared resource handoff.
    pub fn validate_pass_resources(&self) -> Result<GraphValidation<K>, GraphError<K>> {
        self.validate_structure_with(|dependency, predecessor, successor| {
            if !predecessor
                .metadata
                .writes
                .iter()
                .any(|resource| resource == &dependency.metadata)
            {
                return Err(GraphError::ResourceNotProduced {
                    predecessor: dependency.predecessor.clone(),
                    successor: dependency.successor.clone(),
                });
            }

            if !successor
                .metadata
                .reads
                .iter()
                .any(|resource| resource == &dependency.metadata)
            {
                return Err(GraphError::ResourceNotConsumed {
                    predecessor: dependency.predecessor.clone(),
                    successor: dependency.successor.clone(),
                });
            }
            Ok(())
        })?;
        self.validate()
    }
}
