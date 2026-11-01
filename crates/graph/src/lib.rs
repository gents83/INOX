//! A portable dependency graph for pass and job scheduling.
//!
//! The graph stores identifiers and caller-owned metadata only. It has no
//! renderer, operating-system, GPU, or execution dependencies.

pub use self::dependency::Dependency;
pub use self::error::{GraphError, GraphValidation};
pub use self::graph::Graph;
pub use self::node::Node;
pub use self::pass::PassResources;

pub mod dependency;
pub mod error;
pub mod graph;
pub mod node;
pub mod pass;
