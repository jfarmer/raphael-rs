# A recurrence API for `dp-tables`

The quality solver asks how much more quality a macro can earn while finishing
the craft with the CP and durability left. Here is the decision after
one action.

```rust
gain * (quality(to, cp, progress) + done_if(can_stop))
```

Earn the action's quality. Take the better of continuing from the new
state and ending the macro now, if the action can finish the craft.
Here `cp` is what the macro can still spend, and `progress` is what it
still has to make.

Both solvers run their rules during planning. For each outcome the
planner records the cost, the minimum budget, the amount gained toward
the target and whether the walk can end there. The dense fill reads
packed moves, updates eight demands at a time and divides rows among
threads.

| Solver | How it uses the rule |
| --- | --- |
| [Stock step](#stock-step-solver) | Find the first budget that can reach the target. |
| [Stock quality](#stock-quality-solver) | Limit CP separately at each template and store changes in the bound. |

[Eight standard problems](#eight-standard-problems) use the same notation.

## Reading a rule

The crafting solvers import `dp_tables::{Transition, one_if as done_if}`.
Each `Transition { to, edge, gain }` describes one possible outcome.
The edge carries the caller's data. The gain stands for the score the
caller supplies later with `earns`. In max-plus arithmetic `*` adds
scores and `+` chooses the larger score. The other examples abbreviate
`dp_tables` as `dp` and use `one` and `one_if` directly.

| Expression | Meaning |
| --- | --- |
| `moves.best(\|a\| ...)` | Maximize over the node's moves. A paired move contributes its worse outcome. |
| `a.gain * rest` | Add this outcome's score to the value of the continuation. |
| `next(a.to, left, need)` | Read the destination with this remaining budget and demand. |
| `+ one_if(finish)` | Also allow a walk to end on this outcome with zero additional score. |
| `one() + moves.best(...)` | Allow stopping before taking a move, even at a node with no moves. |
| `budget.require(n) - spent` | Require at least `n` before the move and deduct `spent`. A negative spend is a refund. |
| `need.saturating_sub(amount)` | Reduce the demand, flooring it at zero. |

The closure receives symbols. A test such as `left.is_zero()` describes
a condition on the filled cells. Use `&` to combine it with another test
or a Boolean from the edge. Rust's `&&` would require a runtime `bool`.

## Crafting solvers

### Stock step solver

[Stock's step solver](../raphael-solver/src/step_lower_bound_solver/solver.rs)
asks for the first step count whose quality bound is high enough.
At the root it can start with a graph for two steps, then four, then the
full graph. A one-step wait at the terminal node lets a shorter solution
use any remaining steps.

```rust
let shape = dp_tables::per_node(&graph, |node| {
    let left = node.and_then(|template| limits.get(&template).copied());
    left.unwrap_or(horizon).into()
})
.demand(self.scale.max_units)
.max_plus(|actions, steps, progress, quality| {
    actions.best(|Transition { to, edge, gain }| {
        let steps = steps - edge.steps;
        let progress = progress.saturating_sub(self.scale.round_up(edge.progress));
        let can_stop = steps.is_zero() & progress.is_zero() & edge.can_end;
        gain * (quality(to, steps, progress) + done_if(can_stop))
    })
})?
.layout(&scratch)?;
```

For a fixed graph, later calls extend the table. A change of prices
replaces the table and reuses its layout. The best walk supplies the
resource use for the next price update.

```rust
let mut hint = hint.max(1);
loop {
    self.solve(hint, state == self.initial_state)?;
    let step_lb = self.step_lower_bound(state, hint)?;
    if step_lb <= self.solved_budget || step_lb == u8::MAX {
        return Ok(step_lb);
    }
    hint = step_lb;
}
```

`step_lower_bound` checks the already filled step counts from the hint
upwards. For each one it adds credit for the craft's remaining resources
to the table score. If every score is too low, it asks for the next
unfilled step count. `u8::MAX` ends the search.

### Stock quality solver

[Stock's quality solver](../raphael-solver/src/quality_upper_bound_solver/solver.rs)
uses two CP per budget unit. The search can round a template differently
from a table move. [Graph discovery](../raphael-solver/src/quality_upper_bound_solver/template_graph.rs)
includes those extra templates for lookup without adding moves to them.
`per_node` gives each template its own ceiling on starting CP. The planner
includes any extra positions reachable through refunds.

```rust
let context = &self.context;
let stop = &context.interrupt_signal;
let (graph, limit) = TemplateGraph::explore(self.initial_state, context)?.into_graph();
let min_cp = i32::from(context.min_cp() / 2);
let rule = dp_tables::per_node(&graph, limit)
    .fill_order(|node, cp| cp + node.offset())
    .demand(context.scale.max_units)
    .max_plus(|actions, cp, progress, quality| {
        actions.best(|Transition { to, edge, gain }| {
            let cost = -i32::from(edge.cp_change);
            let required = min_cp.max((cost + 1).div_euclid(2));
            let cp = cp.require(required) - cost.div_euclid(2);
            let progress = progress.saturating_sub(context.scale.round_up(edge.progress));
            let can_stop = progress.is_zero() & (edge.progress != 0);
            gain * (quality(to, cp, progress) + done_if(can_stop))
        })
    })?;
let cells = Capped {
    cap: context.settings.max_quality(),
};
let plan = rule
    .layout(&Scratch { bytes: 0, stop })?
    .earns(cells, |e| e.quality.into())?;
drop(rule);
drop(graph);
let table = plan.fill_compact(stop, |template| {
    let least = context.min_quality_lut.get(template.effects);
    cells.cap.saturating_sub(least).into()
})?;
```

The [fill offset](../raphael-solver/src/quality_upper_bound_solver/state.rs)
counts remaining uses of Trained Perfection, Quick Innovation and Stellar
Steady Hand. Each use of Heart and Soul counts as eleven units because
Tricks of the Trade can refund ten.

[Compact rows](src/compact.rs) store a mask and the changes in score as
the required progress falls. Once the gain plus the least quality already
earned reaches the cap, the rest of that row can read as the cap. If the
entire row saturates, all larger budgets can use the cap too. Parents
also read the cap. Using the smaller cutoff itself could underestimate
what a parent can earn.

## Eight standard problems

These examples use the same stored graph, rule and scoring stages. For
brevity they assume a shared `scratch`, a cancellation flag `stop` and
inputs within the numeric limits. For a one-off problem, finish any
`plan` below with `plan.reserve()?.fill(stop)?`.

Each move has one destination or two possible outcomes of which the
worse counts. A recurrence that adds the answers of two independent
subproblems, such as matrix chain multiplication, needs a different
representation.

### 5. Coin change

A node needs no state besides the remaining amount. Every coin costs
its face value and scores −1. The maximum score is the negative of
the fewest coins. An amount of zero is already solved before taking a
coin. `one_if` below allows stopping only **after** a move.

```rust
let graph = Graph::explore((), 1, stop, |(), out| {
    for &coin in coins {
        out.to((), coin);
    }
})?;
let plan = dp::all(&graph)
    .budget(amount)
    .max_plus(|moves, amount, change| {
        moves.best(|a| {
            let left = amount - *a.edge;
            a.gain * (change((), left) + one_if(left.is_zero()))
        })
    })?
    .layout(&scratch)?
    .earns(Points, |_| -1)?;
```

### 6. Diet

Maximize taste subject to a spending limit and a minimum protein
intake. Once enough protein is covered the next food may still improve
the score.

```rust
let graph = Graph::explore((), 1, stop, |(), out| {
    for &food in foods {
        out.to((), food);
    }
})?;
let plan = dp::all(&graph)
    .budget(money)
    .demand(protein)
    .max_plus(|moves, cash, need, taste| {
        moves.best(|a| {
            let left = cash - a.edge.price;
            let need = need.saturating_sub(a.edge.protein);
            a.gain * (taste((), left, need) + one_if(need.is_zero()))
        })
    })?
    .layout(&scratch)?
    .earns(Points, |food| food.taste)?;
```

### 7. Knapsack

At item `i`, skip it or take it. Both choices leave one fewer item,
so even a free skip moves to an earlier layer. Each item can be taken
at most once.

```rust
let count = u16::try_from(items.len()).map_err(|_| Refusal::TooLarge)?;
let graph = Graph::explore(0_u16, items.len() + 1, stop, |i, out| {
    if let Some(&item) = items.get(usize::from(i)) {
        out.to(i + 1, (0, 0));
        out.to(i + 1, item);
    }
})?;
let plan = dp::from_root(&graph)
    .budget(capacity)
    .fill_order(|i, room| room + (count - i))
    .max_plus(|moves, room, value| {
        one() + moves.best(|a| {
            let &(weight, _) = a.edge;
            a.gain * value(a.to, room - weight)
        })
    })?
    .layout(&scratch)?
    .earns(Points, |&(_, value)| value)?;
```

### 8. Edit distance

A choice of prefixes of lengths `i` and `j` leaves three options.
Delete the last byte of the first prefix, insert the last byte of the
second, or match the last bytes and pay one for a substitution when
they differ. Each choice reduces `i + j`.

```rust
let root = (a.len(), b.len());
if a.len().saturating_add(b.len()) > usize::from(u16::MAX) {
    return Err(Refusal::TooLarge.into());
}
let graph = Graph::explore(root, usize::MAX, stop, |(i, j), out| {
    if i > 0 {
        out.to((i - 1, j), 1);
    }
    if j > 0 {
        out.to((i, j - 1), 1);
    }
    if i > 0 && j > 0 {
        let substitution = i32::from(a[i - 1] != b[j - 1]);
        out.to((i - 1, j - 1), substitution);
    }
})?;
let plan = dp::from_root(&graph)
    .budget(0)
    .fill_order(|(i, j), b| b + (i + j) as u16)
    .max_plus(|moves, b, similarity| {
        moves.best(|a| {
            let done = a.to == (0, 0);
            a.gain * (similarity(a.to, b - 0) + one_if(done))
        })
    })?
    .layout(&scratch)?
    .earns(Points, |&edits| -edits)?;
```

Negate the root score to get the distance. For two empty inputs, return
zero immediately. The length check keeps the offset within `u16`.
The awkward `b - 0` shows where a future rank-only rule could
improve the notation.

### 9. Trading with a cooldown

The budget counts purchases. Selling leads to a compulsory rest day.
Every edge advances the day, including the moves that cost no trades.
Prices are nonnegative, so there is no advantage to ending with an
unsold share.

```rust
use Hand::{Empty, Rest, Share};

let days = u16::try_from(prices.len()).map_err(|_| Refusal::TooLarge)?;
let graph = Graph::explore((0_u16, Empty), usize::MAX, stop, |(day, hand), out| {
    let Some(&price) = prices.get(usize::from(day)) else { return };
    let tomorrow = day + 1;
    match hand {
        Empty => {
            out.to((tomorrow, Empty), (0, 0));
            out.to((tomorrow, Share), (1, -price));
        }
        Share => {
            out.to((tomorrow, Share), (0, 0));
            out.to((tomorrow, Rest), (0, price));
        }
        Rest => out.to((tomorrow, Empty), (0, 0)),
    }
})?;
let plan = dp::from_root(&graph)
    .budget(trades)
    .fill_order(|(day, _), trades| trades + (days - day))
    .max_plus(|moves, trades, profit| {
        one() + moves.best(|a| a.gain * profit(a.to, trades - a.edge.0))
    })?
    .layout(&scratch)?
    .earns(Points, |&(_, cash)| cash)?;
```

### 10. Egg drops

For each floor, the egg either breaks or survives. Both outcomes must
succeed within the remaining drops. The search chooses the floor and
the adversary chooses the outcome.

```rust
let graph = Graph::explore((eggs, floors), usize::MAX, stop, |(eggs, floors), out| {
    if eggs > 0 {
        for k in 1..=floors {
            out.worst_of([((eggs - 1, k - 1), ()), ((eggs, floors - k), ())]);
        }
    }
})?;
let table = dp::all(&graph)
    .budget(floors.into())
    .max_plus(|moves, drops, solve| {
        moves.best(|a| {
            let done = a.to.1 == 0;
            a.gain * (solve(a.to, drops - 1) + one_if(done))
        })
    })?
    .layout(&scratch)?
    .earns(Points, |_| 0)?
    .reserve()?
    .fill(stop)?;
```

With no floors, return zero drops immediately. Otherwise, scan budgets
from one to the number of floors for the first `Bound::AtMost(0)`
at the root. This is a feasibility problem. Every successful walk
scores zero. The full layout answers each of those queries.

### 11. Electric car

Battery charge has a ceiling. Put it in the node so a full battery
cannot charge again. Use time as the budget. Each drive or unit of
charging spends positive time.

```rust
let root = (0, full);
let graph = Graph::explore(root, usize::MAX, stop, |(town, battery), out| {
    for road in roads.iter().filter(|r| r.from == town && r.energy <= battery) {
        out.to((road.to, battery - road.energy), road.time);
    }
    if battery < full && has_charger(town) {
        out.to((town, battery + 1), 1);
    }
})?;
let plan = dp::all(&graph)
    .budget(latest)
    .max_plus(|moves, time, arrive| {
        moves.best(|a| {
            let done = a.to.0 == goal;
            a.gain * (arrive(a.to, time - *a.edge) + one_if(done))
        })
    })?
    .layout(&scratch)?
    .earns(Points, |_| 0)?;
```

Return zero if already at the goal. Otherwise look for the first
feasible time, just as with egg drops.

### 12. Courier

Pay the toll before collecting a fee for the first visit to a town.
The fee can exceed the toll. Each town appears at most once in the
remaining fees, which gives a fill order when every toll is positive.

```rust
let graph = Graph::explore((0_usize, 1_u32), usize::MAX, stop, |(town, seen), out| {
    for (to, &(fee, points)) in towns.iter().enumerate() {
        if town == to { continue; }
        let bit = 1_u32 << to;
        let (fee, points) = if seen & bit == 0 { (fee, points) } else { (0, 0) };
        out.to((to, seen | bit), (tolls[town][to], fee, points));
    }
})?;
let plan = dp::from_root(&graph)
    .budget(cash)
    .fill_order(|(_, seen), cash| cash + fees_left(seen))
    .max_plus(|moves, cash, points| {
        one() + moves.best(|a| {
            let &(toll, fee, _) = a.edge;
            let left = cash.require(toll) - (toll - fee);
            a.gain * points(a.to, left)
        })
    })?
    .layout(&scratch)?
    .earns(Points, |&(_, _, points)| points)?;
```

Here `fees_left(seen)` sums the fees of unvisited towns. With this
offset, the layer falls by exactly the toll on every move. The example
uses at most 32 towns with nonnegative fees whose sum fits in `u16`.

## Rust types

[The recording code](src/recurrence.rs) uses Rust operators and concrete
types. There is no generated code or expression tree. These are the
important signatures, with some bounds and lifetimes elided.

```rust
pub fn all<N: Node, E>(graph: &Graph<N, E>) -> Domain<'_, N, E>;
pub fn from_root<N: Node, E>(graph: &Graph<N, E>) -> Domain<'_, N, E>;
pub fn per_node<N: Node, E>(graph: &Graph<N, E>, budget: impl Fn(N) -> u16)
    -> Budgeted<'_, N, E, impl Fn(&N) -> u16>;

pub struct Transition<'a, N, E> {
    pub to: N,
    pub edge: &'a E,
    pub gain: Reward,
}

impl<'g, N: Node, E> Domain<'g, N, E> {
    pub fn budget(self, limit: u16) -> Budgeted<'g, N, E, impl Fn(&N) -> u16>;
}

impl<'g, N: Node, E, K> Budgeted<'g, N, E, K> {
    pub fn fill_order(self, layer: impl Fn(N, OrderBudget) -> Layer)
        -> Budgeted<'g, N, E, impl Fn(&N) -> u16>;

    pub fn demand(self, amount: impl Into<i32>) -> Budgeted<'g, N, E, K, i32>;

    pub fn max_plus<F: Completion>(
        self,
        rule: impl Fn(Alternatives<'_, N, E>, Budget,
                      fn(N, Remaining) -> Continuation<N>) -> Best<'_, F> + Sync,
    ) -> Result<Recurrence<N, E>, BuildError>;
}

impl<N: Node, E, K> Budgeted<'_, N, E, K, i32> {
    pub fn max_plus<const EXACT: bool>(
        self,
        rule: impl Fn(Alternatives<'_, N, E>, Budget, Demand,
                      fn(N, Remaining, Demand) -> Continuation<N>)
                      -> Best<'_, Stop<EXACT>> + Sync,
    ) -> Result<Recurrence<N, E>, BuildError>;
}

impl<N: Node, E> Recurrence<N, E> {
    pub fn layout(&self, scratch: &Scratch) -> Result<Shape<N, E>, BuildError>;
    pub fn layout_at(&self, step: i32, scratch: &Scratch)
        -> Result<Shape<N, E>, BuildError>;
}

impl<N, E> Shape<N, E> {
    pub fn earns<C: Encoding>(&self, cells: C, score: impl Fn(&E) -> C::Score + Sync)
        -> Result<Plan<N, C>, BuildError>;
}

impl<N: Node> Plan<N, Capped> {
    pub fn fill_compact(self, stop: &AtomicFlag, enough: impl Fn(&N) -> i32)
        -> Result<Compact<N>, BuildError>;
}
```

- `Budgeted`'s last type parameter selects a rule with or without
  demand. Both produce the same `Recurrence<N, E>`.
- A continuation can take a stop condition. Multiplying it by
  `a.gain` produces a `Term`. A term cannot take a second weight.
- The type of the stop condition determines whether a walk must spend
  the entire budget. It works even when a node has no outgoing moves.
- The planner checks that the child and edge match the current outcome
  and that the stop test agrees with the continuation. An inconsistent
  rule returns `Refusal::InvalidRule { node }`.
- `moves.best` visits every outcome of the current node once. Its
  closure cannot filter or introduce transitions. Express those choices
  when building the graph. `moves.node()` gives the source.

## What runs when

| Stage | Work | Reuse |
| --- | --- | --- |
| Graph | Discover nodes and group outcomes into moves. | Across questions with different budgets, costs and scores. |
| `max_plus` | Record the rule, check the order and determine reachable budgets. | Across demand units and scores. |
| `layout` or `layout_at` | Determine demand ranges and row locations. | Across scores. |
| `earns` | Encode the score of each outcome and prepare a plan. | Across storage widths. |
| `estimate` | Report cells, peak table bytes and work. | Requires no cell allocation. |
| `reserve` and `fill` | Allocate the table and compute its bounds. | The search can release the graph first. |
| `into_growing` | Keep the moves and extend on demand. | Reuse earlier layers as the budget grows. |
| `fill_compact` | Fill capped rows and store changes in score. | Read bounds directly from the packed layers. |

`fill_compact` accepts a single outcome per move, owned moves, full
demand ranges in fill order, unshared budgets and permission to finish
with budget left. Other layouts return `Refusal::UnsupportedCompactLayout`.

The recorder reserves one contiguous vector for all outcomes. Its
entries follow the graph's edge numbering. Unit demand resolution
shares this vector. Coarser resolutions materialize a rounded copy.
[The planner](src/stages.rs) also serves the staged API. The fill
has no dependency on the rule closure.

[The encoding](src/cells.rs) determines the cell, weight and score
types at compile time. `Points` stores signed scores, `Capped` uses
16-bit cells with a ceiling and `FourPoints` maximizes four signed
scores independently. [Lookups](src/table.rs) return `Bound::Unknown`
when information is missing and `Bound::NoWalk` only when completion
is impossible. A numeric lookup maps an unknown bound to the
encoding's maximum and an impossible walk to the supplied sentinel.

## Trying it

The runnable [Horizon](examples/horizon.rs), [progress](examples/durability.rs)
and [Contour](examples/contour.rs) examples use a small model. The solver
uses the same API with its own graphs and search.

```text
cargo run --release -p dp-tables --example horizon
cargo run --release -p dp-tables --example durability
cargo run --release -p dp-tables --example contour
cargo test -p dp-tables --lib tests::recurrence
```
