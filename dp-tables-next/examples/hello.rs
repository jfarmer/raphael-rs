//! The example of `dp-tables/README.md`: 5 steps, 8 progress, no buffs.
use dp_tables::AtomicFlag;
use dp_tables_next::{
    Bound, BuildError, Complete, Cost, Cover, End, Graph, Points, Position, Scope, Scratch,
};
use std::sync::Arc;

#[derive(PartialEq)]
struct Edge {
    progress: i32,
    quality: i32,
    /// Only work can finish the craft.
    end: End,
}

fn main() -> Result<(), BuildError> {
    let stop = AtomicFlag::new();
    let scratch = Scratch {
        bytes: 1 << 20,
        stop: &stop,
    };
    let graph = Graph::explore((), 1, &stop, |(), out| {
        out.to(
            (),
            Edge {
                progress: 3,
                quality: 0,
                end: End::Allowed,
            },
        ); // work
        out.to(
            (),
            Edge {
                progress: 0,
                quality: 10,
                end: End::Forbidden,
            },
        ); // polish
    })?;
    let table = Arc::new(graph)
        .costs(Scope::Everything(5), Complete::WithLeftovers, |_, _, _| {
            Cost::new(1)
        })?
        .covers(8, &scratch, |edge| Cover::new(edge.progress, edge.end))?
        .earns(Points, |edge| edge.quality)?
        .reserve()?
        .fill(&stop)?;

    let start = Position {
        node: (),
        budget: 5,
        demand: 8,
    };
    assert_eq!(table.bound(start), Bound::AtMost(20));
    let too_late = Position { budget: 2, ..start };
    assert_eq!(table.bound(too_late), Bound::NoWalk);
    Ok(())
}
