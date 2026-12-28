//! Dynamic programming tables of upper bounds, and what a search needs to build and use them. Nothing
//! here depends on crafting.
mod atomic_flag;
pub mod label_list;
pub mod memory;
pub mod reach;
pub mod row;
pub mod strip;
pub mod table;

pub use atomic_flag::AtomicFlag;

/// The index of a node. Each table can number its nodes in its own way.
#[derive(Clone, Copy, Debug, Default, PartialOrd, Ord, PartialEq, Eq)]
#[repr(transparent)]
pub struct NodeId(pub usize);
