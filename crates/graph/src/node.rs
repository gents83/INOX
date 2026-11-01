/// A graph vertex with a stable identifier, scheduling state, and caller-owned metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node<K, N = ()> {
    pub id: K,
    pub enabled: bool,
    pub metadata: N,
}

impl<K, N> Node<K, N> {
    pub fn new(id: K, enabled: bool, metadata: N) -> Self {
        Self {
            id,
            enabled,
            metadata,
        }
    }
}
