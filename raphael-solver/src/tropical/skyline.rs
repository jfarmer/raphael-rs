//! Remove the items that another item of the same run covers.
use std::ops::Range;

/// An item that `remove_covered` can compare. `same_run` must be an equivalence relation, and
/// `covers` must be transitive within a run.
pub(super) trait Skyline: Copy {
    /// What `covers` needs besides the two items. The functions below require it to be `Copy`.
    /// With that bound here, the Lean translator gives the two `Copy` bounds of the trait the
    /// same field name.
    type Context;

    fn same_run(self, other: Self) -> bool;

    /// Whether `other` is not needed if this item is kept. Both are from the same run.
    fn covers(self, other: Self, context: Self::Context) -> bool;
}

/// Move the items to keep to the front, and return their number. Each removed item is covered by a
/// kept item of its run. If two items cover each other, only one is kept. The items of each run
/// must be next to each other.
///
/// Contour uses this for labels and for arcs, so formal verification needs only one proof. The
/// `while` loops are easier to verify than iterators.
pub(super) fn remove_covered<T: Skyline>(v: &mut [T], context: T::Context) -> usize
where
    T::Context: Copy,
{
    let mut run = 0..0;
    let mut i = 0;
    while i < v.len() {
        let a = v[i];
        run = step(v, run, a, context);
        i += 1;
    }
    run.end
}

fn step<T: Skyline>(v: &mut [T], run: Range<usize>, a: T, context: T::Context) -> Range<usize>
where
    T::Context: Copy,
{
    let start = if run.start < run.end && !v[run.start].same_run(a) {
        run.end
    } else {
        run.start
    };
    if covered(&v[start..run.end], a, context) {
        start..run.end
    } else {
        start..insert(v, start..run.end, a, context)
    }
}

fn covered<T: Skyline>(v: &[T], a: T, context: T::Context) -> bool
where
    T::Context: Copy,
{
    let mut k = 0;
    while k < v.len() {
        if v[k].covers(a, context) {
            return true;
        }
        k += 1;
    }
    false
}

fn insert<T: Skyline>(v: &mut [T], run: Range<usize>, a: T, context: T::Context) -> usize
where
    T::Context: Copy,
{
    let mut j = run.start;
    let mut used = run.end;
    while j < used {
        if a.covers(v[j], context) {
            used -= 1;
            v[j] = v[used];
        } else {
            j += 1;
        }
    }
    v[used] = a;
    used + 1
}
