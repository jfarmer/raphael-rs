//! One table over all lengths. The solver lists the tables that it would accept, the best one first,
//! and takes the first one that fits.
mod craft;

use craft::{
    Action, CANNOT_FINISH, Crafts, Effects, LEAST_DURABILITY, OVERDRAW, SETTINGS, Settings,
};
use dp_tables::AtomicFlag;
use dp_tables_next::{
    BuildError, Capped, Complete, Cost, Cover, Place, Position, Refusal, Reserved, Scope, Scratch,
    Table, X8,
};
use std::num::NonZeroUsize;

const LIMIT: usize = 1 << 30;

/// How this solver describes crafts and actions to its table.
///
/// CP and durability are one budget. The craft can then trade one for the other, which can only make
/// the bound higher. Progress is the demand, and quality is the score.
///
/// The budget and the demand of a craft round in its favour, and so do the cost of an action and the
/// demand that it covers. Every action of a real macro then has a move in the table.
#[derive(Clone, Copy)]
struct Terms {
    /// The progress for one unit of demand.
    progress_step: i32,
}

impl Terms {
    /// The CP for one unit of budget.
    const CP_STEP: i32 = 2;
    /// The CP for one point of durability. The solver leaves actions that restore durability out of its
    /// graph, so there this must not be more than the cheapest of them costs for each point.
    const DURABILITY_IN_CP: i32 = 2;

    fn pooled(cp: i32, durability: i32) -> i32 {
        cp + durability * Self::DURABILITY_IN_CP
    }

    fn budget(cp: i32, durability: i32) -> i32 {
        let pooled = Self::pooled(cp, durability + OVERDRAW);
        (pooled + Self::CP_STEP - 1).div_euclid(Self::CP_STEP)
    }

    fn cost(action: &Action) -> Cost {
        let spends = Self::pooled(action.cp, action.durability);
        let needs = Self::pooled(action.cp.max(0), LEAST_DURABILITY + OVERDRAW);
        Cost::new(spends.div_euclid(Self::CP_STEP)).needs(needs.div_euclid(Self::CP_STEP))
    }

    fn demand(self, progress: i32) -> i32 {
        (progress.max(0) + self.progress_step - 1) / self.progress_step
    }
}

struct Contour {
    terms: Terms,
    table: Table<Effects, Capped>,
}

/// A table that has its memory.
struct Fitting {
    terms: Terms,
    reserved: Reserved<Effects, Capped>,
}

/// The graph and the other plans are gone when this returns, so the fill does not compete with them
/// for memory.
fn reserve(settings: &Settings, stop: &AtomicFlag) -> Result<Option<Fitting>, BuildError> {
    let scratch = Scratch { bytes: LIMIT, stop };
    let budget = Terms::budget(settings.max_cp, settings.max_durability);
    let budget = u16::try_from(budget).map_err(|_| Refusal::TooLarge)?;
    let costed = craft::graph(stop)?
        .costs(
            Scope::FromRoot(budget),
            Complete::WithLeftovers,
            |_, action, _| Terms::cost(action),
        )?
        .reach_group(|effects| Effects {
            innovation: 0,
            ..*effects
        })
        .node_order(|effects| *effects);

    let mut refused: Vec<Refusal> = Vec::new();
    for terms in [108, 225, 450].map(|progress_step| Terms { progress_step }) {
        let cells = Capped {
            cap: settings.max_quality,
        };
        let Ok(demand) = u16::try_from(terms.demand(settings.max_progress)) else {
            refused.push(Refusal::TooLarge);
            continue;
        };
        let plan = costed
            .covers(demand, &scratch, |action| {
                Cover::new(terms.demand(action.progress), action.end())
            })
            .and_then(|shape| shape.merge_equal().earns(cells, |action| action.quality));
        let plan = match plan {
            Ok(plan) => plan,
            Err(BuildError::Refused(refusal)) => {
                refused.push(refusal);
                continue;
            }
            Err(error) => return Err(error),
        };
        for amounts in [1, 2, 3].map(|amounts| NonZeroUsize::new(amounts).expect("not 0")) {
            let plan = plan.clone().share_budgets(amounts);
            if plan.estimate().peak_bytes > LIMIT {
                refused.push(Refusal::TooLarge);
                continue;
            }
            match plan.reserve() {
                Ok(reserved) => return Ok(Some(Fitting { terms, reserved })),
                Err(refusal) => refused.push(refusal),
            }
        }
    }
    println!("no table fits: {refused:?}");
    Ok(None)
}

impl Contour {
    fn build(settings: &Settings, stop: &AtomicFlag) -> Result<Option<Self>, BuildError> {
        let Some(Fitting { terms, reserved }) = reserve(settings, stop)? else {
            return Ok(None);
        };
        let table = reserved.fill(stop)?;
        Ok(Some(Self { terms, table }))
    }

    /// The search calls this once for all crafts with the same effects.
    fn freeze(&self, effects: Effects) -> Frozen<'_> {
        Frozen {
            contour: self,
            place: (self.table.find(&effects)).and_then(|node| self.table.place(node)),
        }
    }
}

struct Frozen<'a> {
    contour: &'a Contour,
    place: Option<Place>,
}

impl Frozen<'_> {
    /// The most quality that each craft can finish with, or `CANNOT_FINISH`.
    fn most_quality(&self, crafts: &Crafts) -> X8 {
        let Contour { terms, table } = self.contour;
        let most = i32::from(SETTINGS.max_quality);
        let Some(place) = self.place else {
            return [most; 8];
        };
        std::array::from_fn(|i| {
            let position = Position {
                node: place,
                budget: Terms::budget(crafts.cp[i], crafts.durability[i]),
                demand: terms.demand(SETTINGS.max_progress - crafts.progress[i]),
            };
            match table.bound_at(position, CANNOT_FINISH) {
                CANNOT_FINISH => CANNOT_FINISH,
                more => most.min(crafts.quality[i] + more),
            }
        })
    }
}

fn main() -> Result<(), BuildError> {
    let contour = Contour::build(&SETTINGS, &AtomicFlag::new())?;
    if let Some(contour) = contour {
        println!(
            "{:?}",
            contour.freeze(Effects::START).most_quality(&Crafts::START)
        );
    }
    Ok(())
}
