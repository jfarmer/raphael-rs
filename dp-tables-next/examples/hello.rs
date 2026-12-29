//! The example of `dp-tables/README.md`: 5 steps, 8 progress, no buffs.
use dp_tables::AtomicFlag;
use dp_tables_next::{Bound, BuildError, Complete, Graph, Move, Position};

fn main() -> Result<(), BuildError> {
    let stop = AtomicFlag::new();
    let graph = Graph::explore((), 1, &stop, |(), out| {
        out.to((), Move::costs(1).covers(3)); // work
        out.to((), Move::costs(1).earns(10).cannot_end()); // polish
    })?;
    let table = graph
        .plan(5, Complete::WithLeftovers, 8)?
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
