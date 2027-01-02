//! Dynamic programming tables of upper bounds, and what a search needs to build and use them. Nothing
//! here depends on crafting.
//!
//! A graph has nodes, and moves between them. A move spends budget, covers demand and earns score. A
//! position is a node with the budget and the demand that are left. A walk is a series of moves that
//! stays within the budget, and it is complete when it covers the demand. A table has a bound for each
//! position: no complete walk from there earns more.
//!
//! Use [all] or [from_root] to [write the recurrence](recurrence) over the graph. Record the rule
//! once, then reuse the layout for different scores:
//!
//! `Graph` -> `Recurrence` -> `Shape` -> `Plan` -> `Reserved` -> `Table`

#![warn(unreachable_pub)]

mod atomic_flag;
mod buffers;
mod cells;
mod fill;
mod graph;
mod layout;
pub mod memory;
mod most_cover;
mod packed_moves;
#[cfg(test)]
mod plain;
mod plan;
mod reach;
pub mod recurrence;
mod rows;
mod schedule;
mod shape;
mod table;
#[cfg(test)]
mod tests;

use std::{error::Error, fmt};

pub use atomic_flag::AtomicFlag;
pub use cells::{BLOCK, Capped, Encoding, FourPoints, OneScore, Points};
pub use graph::{
    Graph, KnownNode, Moves, Node, NodeMap, Outcomes, Position, Walk,
    builder::{Batch, GraphBuilder},
};
pub use plan::{Estimate, Plan};
pub use reach::MayHaveWalk;
pub use recurrence::{Recurrence, Transition, all, done_if, from_root, one};
pub use rows::Place;
pub use schedule::Cost;
pub(crate) use schedule::{Complete, Scope, Time};
pub use shape::{Cover, End, MoveStorage, Scratch, Shape};
pub use table::{Bound, Bounds, Growing, Reserved, Table};

pub type X8 = [i32; 8];

/// Why there is no table. The error of every stage converts to this type, so a solver needs one
/// `match`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildError {
    Interrupted,
    /// The root has no complete walk.
    NoWalk(NoWalk),
    /// Another plan may still work.
    Refused(Refusal),
    Invalid(InvalidRecurrence),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Interrupted => Interrupted.fmt(f),
            Self::NoWalk(_) => write!(f, "the root has no complete walk"),
            Self::Refused(refusal) => refusal.fmt(f),
            Self::Invalid(error) => error.fmt(f),
        }
    }
}

impl Error for BuildError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    TooManyNodes,
    /// A move does not lead to an earlier layer of the fill order. These are the places of its nodes in
    /// `Graph::nodes`.
    WrongOrder {
        from: usize,
        to: usize,
    },
    /// The whole budget must be spent, but a move costs nothing or gives budget back.
    RefundWithExactBudget,
    /// `Graph::may_have_walk` found a cycle that gives budget back.
    CheapCycle,
    /// The scores are so large that the cell of a position without a walk could look like a score.
    NoHeadroom,
    TooLarge,
    OutOfMemory,
}

/// The recurrence itself is wrong, so no other plan works either.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidRecurrence {
    /// A rule used another outcome's reward, changed its destination, or tested a different position.
    Rule { node: usize },
    /// The whole budget must be spent, but the fill order adds an offset to it. The fill ends such a walk
    /// in layer 0, which is budget 0 only if the offset is 0.
    OffsetWithExactBudget,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyNodes => write!(f, "the graph has more nodes than the limit"),
            Self::WrongOrder { from, to } => write!(
                f,
                "a move from node {from} to node {to} does not lead to an earlier layer"
            ),
            Self::RefundWithExactBudget => write!(
                f,
                "the whole budget must be spent, but a move costs nothing or gives budget back"
            ),
            Self::CheapCycle => write!(f, "a cycle gives budget back"),
            Self::NoHeadroom => write!(f, "the scores are too large for the cells"),
            Self::TooLarge => write!(f, "the graph or the table is too large"),
            Self::OutOfMemory => memory::OutOfMemory.fmt(f),
        }
    }
}

impl Error for Refusal {}

impl fmt::Display for InvalidRecurrence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rule { node } => write!(f, "the rule is invalid at node {node}"),
            Self::OffsetWithExactBudget => write!(
                f,
                "the whole budget must be spent, but the fill order adds an offset to it"
            ),
        }
    }
}

impl Error for InvalidRecurrence {}

/// A proof that a position has no complete walk. Only this crate can create one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoWalk(());

impl fmt::Display for NoWalk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the position has no complete walk")
    }
}

impl Error for NoWalk {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interrupted;

impl fmt::Display for Interrupted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "interrupted")
    }
}

impl Error for Interrupted {}

impl From<memory::OutOfMemory> for Refusal {
    fn from(memory::OutOfMemory: memory::OutOfMemory) -> Self {
        Self::OutOfMemory
    }
}

impl From<memory::OutOfMemory> for BuildError {
    fn from(error: memory::OutOfMemory) -> Self {
        Self::Refused(error.into())
    }
}

impl From<Interrupted> for BuildError {
    fn from(Interrupted: Interrupted) -> Self {
        Self::Interrupted
    }
}

impl From<NoWalk> for BuildError {
    fn from(proof: NoWalk) -> Self {
        Self::NoWalk(proof)
    }
}

impl From<Refusal> for BuildError {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<InvalidRecurrence> for BuildError {
    fn from(error: InvalidRecurrence) -> Self {
        Self::Invalid(error)
    }
}
