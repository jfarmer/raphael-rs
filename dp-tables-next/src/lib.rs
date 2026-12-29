//! Another API for `dp-tables`.
//!
//! A graph has nodes, and moves between them. A move spends budget, covers demand and earns score. A
//! position is a node with the budget and the demand that are left. A walk is a series of moves that
//! stays within the budget, and it is complete when it covers the demand. A table has a bound for each
//! position: no complete walk from there earns more.
//!
//! `Graph` -> `Costed` -> `Shape` -> `Plan` -> `Reserved` -> `Table`
//!
//! Refunds, `Scope::FromRoot`, `merge_equal`, shared budgets and the estimates are `todo!()`.

mod cells;
mod fill;
mod graph;
#[cfg(test)]
mod plain;
mod reach;
mod stages;
mod table;
#[cfg(test)]
mod tests;

pub use cells::{BLOCK, Capped, Encoding, FourPoints, OneScore, Points};
pub use graph::{Graph, KnownNode, Moves, Node, NodeMap, Outcomes, Position, Walk};
pub use reach::MayHaveWalk;
pub use stages::{Complete, Cost, Costed, Cover, End, MoveStorage, Scope, Scratch, Shape};
pub use table::{Bound, Bounds, Estimate, Growing, Place, Plan, Reserved, Table};

use dp_tables::reach::ReachError;

/// One number for each of eight positions.
pub type X8 = [i32; 8];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interrupted;

/// A proof that a position has no complete walk. Only this crate can create one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoWalk(());

/// Why there is no table. Every stage returns this type, so a solver needs one `match`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildError {
    Interrupted,
    /// The root has no complete walk.
    NoWalk(NoWalk),
    /// Another plan may still work.
    Refused(Refusal),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    TooManyNodes,
    /// Some cycle of `k` moves costs less than `k` layers. See `Graph::costs`.
    CheapCycle,
    /// `Complete::Exactly` with a move that costs nothing or gives budget back.
    RefundWithExactBudget,
    /// The scores are so large that the cell of a position without a walk could look like a score.
    NoHeadroom,
    TooLarge,
    OutOfMemory,
}

impl From<Interrupted> for BuildError {
    fn from(Interrupted: Interrupted) -> Self {
        Self::Interrupted
    }
}

impl From<ReachError> for BuildError {
    fn from(error: ReachError) -> Self {
        match error {
            ReachError::Interrupted => Self::Interrupted,
            ReachError::TooLarge => Self::Refused(Refusal::TooLarge),
            ReachError::OutOfMemory => Self::Refused(Refusal::OutOfMemory),
        }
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
