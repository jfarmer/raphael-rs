# A recurrence API for `dp-tables`

Horizon can describe the value of a single action in one line.

```rust
a.weight * (quality(a.to, left, need) + one_if(finish))
```

Take the action. From its destination, choose the better of continuing
and finishing now. The weight is the action's reward at the current
prices.

The proof of concept on `experiment/dp-tables-recurrences` runs this
rule during planning. Each graph outcome contributes one cost, one
minimum budget, one cover and a flag saying whether it can finish.
The existing fill reads packed moves, updates eight demands at a time
and divides rows among threads.

| Solver | How it uses the rule |
| --- | --- |
| [Horizon](#1-horizon) | Reuse two layouts at many prices. Grow each table by one step. |
| [Contour](#2-contour) | Reuse the fill order while trying different progress units and budget widths. |
| [Stock step](#3-stock-step-solver) | Find the first budget that can reach the target. |
| [Stock quality](#4-stock-quality-solver) | Limit CP separately at each template and store changes in the bound. |

The first two run in the main prototype. The stock examples describe
a separate experiment. [Eight standard problems](#eight-standard-problems)
show which recurrences fit the same notation.

## Reading a rule

The examples use `use dp_tables::{self as dp, one, one_if};` and omit
unrelated setup and error handling.

| Expression | Meaning |
| --- | --- |
| `moves.best(\|a\| ...)` | Maximize over the node's moves. A paired move contributes its worse outcome. |
| `a.weight * rest` | Add this outcome's score to the value of the continuation. |
| `next(a.to, left, need)` | Read the destination with this remaining budget and demand. |
| `+ one_if(finish)` | Also allow a walk to end on this outcome with zero additional score. |
| `one() + moves.best(...)` | Allow stopping before taking a move, even at a node with no moves. |
| `budget.require(n) - spent` | Require at least `n` before the move and deduct `spent`. A negative spend is a refund. |
| `need.saturating_sub(amount)` | Reduce the demand, flooring it at zero. |

The closure receives symbols. A test such as `left.is_zero()` describes
a condition on the filled cells. Use `&` to combine it with another test
or a Boolean from the edge. Rust's `&&` would require a runtime `bool`.

## Crafting solvers

### 1. Horizon

The search asks how much quality it can earn in **exactly** the steps
left. Each move consumes steps and contributes progress. The price of CP
and durability can change during the search.

#### Record the transitions

[The counted graph](../raphael-solver/src/tropical/view/counted.rs)
already groups the ways to take an action. Give the graph to the
planner once. The search will look up intermediate states at many
budgets, so Horizon requests all nodes.

```rust
let exact = dp::all(&graph)
    .budget(MAX_HORIZON.into())
    .demand(demand)
    .max_plus(|moves, steps, need, quality| {
        moves.best(|a| {
            let left = steps - a.edge.steps;
            let need = need.saturating_sub(a.edge.needs_covered());
            let finish = left.is_zero() & need.is_zero() & a.edge.can_end;
            a.weight * (quality(a.to, left, need) + one_if(finish))
        })
    })?
    .layout(&scratch)?
    .move_storage(MoveStorage::SharedShape);
```

Every action spends at least one step. If a two-step action cannot end
the craft, the planner requires three steps to take it. It still spends
only two. The finish condition supplies enough information to derive
this once.

#### Change the prices

When durability is free, Waste Not has no value. Horizon can use the
state without it as a representative. That state must be worth at
least as much at **every price** used with this layout. Debug builds
check the move comparison when scoring.

```rust
let free_durability = exact.stand_in(|node| State {
    buffs: node.buffs.with_waste_not(0),
    ..*node
});

let layout = if price.dur == 0 { &free_durability } else { &exact };
let plan = layout.earns(Points, |edge| {
    let worths = edge.ways(&ways).iter().map(|&way| price.worth(way));
    worths.max().expect("every edge has a way") - UNIT * edge.less_value()
})?;
let mut table = plan.into_growing();
table.extend_to(steps, stop)?;
```

Each edge retains its own slice of ways. Different prices may favor
different ways. All price tables for a layout share the packed
transitions. Each table owns its weights and cells.

#### Read eight bounds

[Horizon](../raphael-solver/src/tropical/horizon/bound.rs) resolves
places for the two layouts and each possible loss when it freezes the
lookup. One place can be reused across prices within its layout.

```rust
let row = table.row(place, steps_left);
let scores = row.upper8(progress_left, NO_WALK);
```

The solver uses `row.cells_x8(progress_left)` when it can also do the
arithmetic on the raw `Points` representation. It adds the credit for
remaining resources, keeps the tightest bound across prices and stops
as soon as every lane is excluded. A place from the wrong layout can
give a wrong answer. The inner loop checks identity in debug builds.

#### Measure progress at four CP prices

[Horizon’s second table](../raphael-solver/src/tropical/horizon/durability.rs)
has no demand. Stopping at any time earns zero additional progress.

```rust
let progress = dp::all(graph)
    .budget(DEFAULT_HORIZON.into())
    .max_plus(|moves, steps, progress| {
        one() + moves.best(|a| a.weight * progress(a.to, steps - a.edge.steps))
    })?
    .layout(&scratch)?
    .earns(FourPoints, |edge| {
        cp_prices.map(|price| i32::from(edge.progress) - price * edge.cp)
    })?
    .reserve()?
    .fill(stop)?;
```

Each of the four components gets its own maximum. Different actions can
win at different prices.

### 2. Contour

Contour pools CP and durability into one budget. It can finish with
budget left. A refund can increase that budget, so the rule also gives
the fill order.

```rust
if settings.adversarial {
    graph = graph.merge_equal();
}

let quality = dp::from_root(&graph)
    .budget(budget)
    .fill_order(|state, cp| cp + state.turns_left())
    .demand(needs)
    .max_plus(|moves, cp, need, quality| {
        moves.best(|a| {
            let left = cp.require(a.edge.needs) - a.edge.cost;
            let need = need.saturating_sub(a.edge.cover);
            let finish = need.is_zero() & a.edge.can_end;
            a.weight * (quality(a.to, left, need) + one_if(finish))
        })
    })?
    .reach_group(|state| state.buffs.strip_quality_effects())
    .node_order(|state| (state.loss, state.buffs.into_bits()));
```

`from_root` requests the positions a walk from the root can read.
[Contour](../raphael-solver/src/tropical/view/explore.rs) merges equal
nodes once in adversarial mode. `reach_group` lets similar states share
an estimate of reachable demands. `node_order` influences row placement.

#### Fill order

`budget(n)` defaults to increasing remaining budget. The optional
`fill_order` adds a node offset to it. Every outcome must satisfy

```text
offset(child) - spent < offset(parent)
```

A free move requires a strictly smaller offset. A refund of three units
requires a drop of at least four. [Contour's offset](../raphael-solver/src/tropical/view/mod.rs)
counts turns, combos, guard turns, a possible loss and remaining charges.
The planner checks the actual rounded spend and returns
`Refusal::WrongOrder { from, to }` with the two indices in graph order.
Exact spending requires positive costs and zero offsets.

#### Fit the table

[The solver chooses the order of trials](../raphael-solver/src/tropical/view/contour.rs).
Each `layout_at` rounds the target and each move's contribution up to
whole units. The costs, order and reachable budgets stay fixed. Check
the minimum cell footprint before paying to score a candidate.

```rust
for unit in progress_units {
    let layout = quality.layout_at(unit, &scratch)?;
    if layout.cell_bytes::<Capped>(most_shared) > limit {
        continue;
    }
    let plan = layout.earns(Capped { cap: max_quality }, |edge| edge.earns)?;
    for width in (1..=most_shared.get()).filter_map(NonZeroUsize::new) {
        let candidate = plan.clone().share_budgets(width);
        let estimate = candidate.estimate();
        if estimate.peak_bytes <= limit {
            return Ok((unit, candidate));
        }
    }
}
```

Horizon can compare the estimated work with the cost of continuing its
own search before reserving any cells. The estimate includes fill buffers
and moves. Contour counts the node map separately. The solver also tries
the next candidate when allocation is refused. It propagates cancellation.

#### Read eight different positions

The solver retains the chosen units. It converts the eight budgets and
demands together before the lookup. Each lane can have its own place.

**The prototype expects lookups in table units.** For example, with
target 20 and step 10, a remaining demand of 10 requires column 1.
Passing 10 selects column 2 after clamping. A move covering 10 can then
appear unable to finish. Carrying the unit through to the lookup would
remove this source of unsound pruning.

```rust
let earns = table.upper8(places, budgets, demands, NO_WALK);
```

If no lane has an uncertain loss, all eight use the same place. Otherwise
Contour reads only the applicable loss cases and adds the appropriate
credit to each. Those decisions use the solver's model.

### Adversarial mode

The graph records a single move with two possible outcomes.

```rust
out.worst_of([(normal_state, normal_edge), (poor_state, poor_edge)]);
```

The rule describes each outcome once. The packed move retains the pair.
For alternatives worth 6 and `min(10, 4)`, the bound is 6. Treating the
two outcomes as independent choices would give 10. Either outcome of a
pair can make that move impossible.

### 3. Stock step solver

The step solver asks for the **first** budget whose bound is high
enough. The rule for a given budget is the same exact-spending rule
as Horizon's. A depleted node has a one-step move to itself so a
completed craft can use up any extra steps.

```rust
let layout = dp::all(&graph)
    .budget(u8::MAX.into())
    .demand(scale.max_units)
    .max_plus(|moves, steps, need, quality| {
        moves.best(|a| {
            let left = steps - a.edge.steps;
            let need = need.saturating_sub(scale.round_up(a.edge.progress));
            let finish = left.is_zero() & need.is_zero() & a.edge.can_end;
            a.weight * (quality(a.to, left, need) + one_if(finish))
        })
    })?
    .layout(&scratch)?;
```

A price change replaces the growing table. The graph and layout survive.
The caller can recover a walk to update the prices. If the bound is
unknown, there is no proof that this budget is too small.

```rust
let mut table = layout
    .earns(Points, |edge| prices.score(&edge.usage))?
    .into_growing();

for steps in first_guess..=u8::MAX {
    table.extend_to(steps.into(), stop)?;
    let pos = Position { node, budget: steps.into(), demand: progress_left };
    match table.table().bound(pos) {
        Bound::NoWalk => continue,
        Bound::AtMost(score) if score + credit < quality_left => continue,
        Bound::AtMost(_) => return Ok((steps, table.best_walk(pos).ok())),
        Bound::Unknown => return Ok((steps, None)),
    }
}
```

### 4. Stock quality solver

The search rounds some states differently from the table. It needs to
look up templates that no table transition visits. The experiment lists
those templates alongside the ordinary nodes and gives each a maximum
CP. Adding a node for lookup does not add a route to it.

This sketch uses two extensions outside the main prototype,
`per_node` and `fill_compact`. The caller works in units of two CP.
It rounds the minimum balance up and the amount spent down.

```rust
let rule = dp::per_node(&graph, |node| max_cp(node) / 2)
    .fill_order(|node, cp| cp + node.offset())
    .demand(scale.max_units)
    .max_plus(|moves, cp, need, quality| {
        moves.best(|a| {
            let cost = -i32::from(a.edge.cp_change);
            let required = min_cp.max((cost + 1).div_euclid(2));
            let left = cp.require(required) - cost.div_euclid(2);
            let need = need.saturating_sub(scale.round_up(a.edge.progress));
            let finish = need.is_zero() & (a.edge.progress != 0);
            a.weight * (quality(a.to, left, need) + one_if(finish))
        })
    })?;
let table = rule.layout(&scratch)?
    .earns(Capped { cap: max_quality }, |edge| edge.quality.into())?
    .fill_compact(stop, |node| {
        max_quality.saturating_sub(least_quality(node)).into()
    })?;
```

The per-node limits specify the starting queries. The planner also
includes any positions those queries need. The compact representation
stores changes in a row. Once every demand reaches the useful threshold,
an omitted value must read as the global cap, including in a parent
calculation. Returning the threshold itself could make a parent bound
too low.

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
            a.weight * (change((), left) + one_if(left.is_zero()))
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
            a.weight * (taste((), left, need) + one_if(need.is_zero()))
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
            a.weight * value(a.to, room - weight)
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
            a.weight * (similarity(a.to, b - 0) + one_if(done))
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
        one() + moves.best(|a| a.weight * profit(a.to, trades - a.edge.0))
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
            a.weight * (solve(a.to, drops - 1) + one_if(done))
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
            a.weight * (arrive(a.to, time - *a.edge) + one_if(done))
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
            a.weight * points(a.to, left)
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
```

- `Budgeted`'s last type parameter selects a rule with or without
  demand. Both produce the same `Recurrence<N, E>`.
- A continuation can take a stop condition. Multiplying it by
  `a.weight` produces a `Term`. A term cannot take a second weight.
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
