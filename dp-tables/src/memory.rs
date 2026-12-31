//! A limit on the memory of a search. The search frees memory to stay within it.
use bytemuck::{Zeroable, allocation::try_zeroed_vec};
use rayon::prelude::*;
use std::{
    collections::{HashMap, TryReserveError},
    ops::{Deref, DerefMut},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};

/// The tables and labels of a search. Each search decides which part it can do without.
pub trait SearchMemory {
    fn bytes(&self) -> usize;

    /// Free the part that helps the search least. The search then can take longer, and it can find
    /// another result that is equally good. Return `None` if the search needs everything that is
    /// left.
    fn free_least_useful(&mut self) -> Option<()>;
}

/// There is no memory, or the search needs more than its budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutOfMemory;

impl From<TryReserveError> for OutOfMemory {
    fn from(_: TryReserveError) -> Self {
        Self
    }
}

/// The memory that `items` has allocated for its items, without what the items allocate.
pub fn vec_bytes<T>(items: &Vec<T>) -> usize {
    items.capacity() * size_of::<T>()
}

/// At least the memory that `map` has allocated for its entries, without what the entries allocate.
pub fn map_bytes<K, V, S>(map: &HashMap<K, V, S>) -> usize {
    // The map keeps an eighth of its places free, and has one more byte for each place.
    map.capacity().div_ceil(7) * 8 * (size_of::<(K, V)>() + 1)
}

/// The most memory that a search can use, in bytes.
#[derive(Clone, Copy, Debug)]
pub struct MemoryBudget(pub usize);

impl MemoryBudget {
    /// Free parts of `memory` until it fits in the budget together with `other` bytes.
    pub fn make_room(
        self,
        other: usize,
        memory: &mut impl SearchMemory,
    ) -> Result<(), OutOfMemory> {
        while other.saturating_add(memory.bytes()) > self.0 {
            memory.free_least_useful().ok_or(OutOfMemory)?;
        }
        Ok(())
    }
}

/// A number of bytes that all buffers of its clones share. A buffer that does not fit is refused.
#[derive(Clone, Debug)]
pub struct Memory(Arc<AtomicUsize>);

impl Memory {
    pub fn limited_to(bytes: usize) -> Self {
        Self(Arc::new(AtomicUsize::new(bytes)))
    }

    pub fn left(&self) -> usize {
        self.0.load(Relaxed)
    }

    fn reserve<T>(&self, items: usize) -> Result<Reservation, OutOfMemory> {
        let bytes = items.checked_mul(size_of::<T>()).ok_or(OutOfMemory)?;
        (self.0)
            .fetch_update(Relaxed, Relaxed, |left| left.checked_sub(bytes))
            .map_err(|_| OutOfMemory)?;
        Ok(Reservation {
            memory: self.clone(),
            bytes,
        })
    }

    /// An empty buffer for up to `capacity` items.
    pub fn buffer<T>(&self, capacity: usize) -> Result<Buffer<T>, OutOfMemory> {
        let reservation = self.reserve::<T>(capacity)?;
        let mut items = Vec::new();
        items.try_reserve_exact(capacity)?;
        Ok(Buffer { items, reservation })
    }

    /// A buffer with `len` zeros. The operating system can write them when a thread first uses the
    /// memory.
    pub fn zeroed<T: Zeroable>(&self, len: usize) -> Result<Buffer<T>, OutOfMemory> {
        let reservation = self.reserve::<T>(len)?;
        let items = try_zeroed_vec(len).map_err(|()| OutOfMemory)?;
        Ok(Buffer { items, reservation })
    }
}

/// Bytes that no other buffer can have until this is dropped.
#[derive(Debug)]
struct Reservation {
    memory: Memory,
    bytes: usize,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.memory.0.fetch_add(self.bytes, Relaxed);
    }
}

/// Items in memory from a `Memory`. The buffer cannot grow beyond its capacity.
#[derive(Debug)]
pub struct Buffer<T> {
    // The items are freed before the reservation.
    items: Vec<T>,
    reservation: Reservation,
}

impl<T> Buffer<T> {
    pub fn bytes(&self) -> usize {
        self.reservation.bytes
    }

    fn assert_room(&self, more: usize) {
        let room = self.items.capacity() - self.items.len();
        assert!(more <= room, "the buffer has room for {room} more items");
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// Drop the items after the first `len`, or add copies of `item` until there are `len`.
    pub fn resize(&mut self, len: usize, item: T)
    where
        T: Clone,
    {
        self.assert_room(len.saturating_sub(self.len()));
        self.items.resize(len, item);
    }

    pub fn par_extend(&mut self, items: impl IndexedParallelIterator<Item = T>)
    where
        T: Send,
    {
        self.assert_room(items.len());
        self.items.par_extend(items);
    }
}

impl<T> Deref for Buffer<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.items
    }
}

impl<T> DerefMut for Buffer<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        &mut self.items
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sizes of the parts that can be freed, the least useful one first.
    struct Parts(Vec<usize>);

    impl SearchMemory for Parts {
        fn bytes(&self) -> usize {
            self.0.iter().sum()
        }

        fn free_least_useful(&mut self) -> Option<()> {
            (!self.0.is_empty()).then(|| {
                self.0.remove(0);
            })
        }
    }

    #[test]
    fn parts_are_freed_only_until_there_is_room() {
        let budget = MemoryBudget(90);
        for (other, left, result) in [
            (84, &[1, 2, 3][..], Ok(())),
            (85, &[2, 3], Ok(())),
            (86, &[3], Ok(())),
            (90, &[], Ok(())),
            (91, &[], Err(OutOfMemory)),
            (usize::MAX, &[], Err(OutOfMemory)),
        ] {
            let mut parts = Parts(vec![1, 2, 3]);
            assert_eq!(budget.make_room(other, &mut parts), result, "{other}");
            assert_eq!(parts.0, left, "{other}");
        }
    }
}
