/// A directed edge with optional caller-owned metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dependency<K, E = ()> {
    pub predecessor: K,
    pub successor: K,
    pub metadata: E,
}

impl<K, E> Dependency<K, E> {
    pub fn new(predecessor: K, successor: K, metadata: E) -> Self {
        Self {
            predecessor,
            successor,
            metadata,
        }
    }
}
