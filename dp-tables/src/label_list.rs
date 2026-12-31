use std::collections::TryReserveError;

/// A list that grows without moving its labels. A growing `Vec` holds its old and its new
/// buffer while it copies, and then up to half of the new one is unused.
///
/// Only the last chunk can have room for more labels, and no chunk is empty.
pub struct LabelList<L> {
    chunks: Vec<Vec<L>>,
}

impl<L> Default for LabelList<L> {
    fn default() -> Self {
        Self { chunks: Vec::new() }
    }
}

impl<L> LabelList<L> {
    const FIRST_CHUNK: usize = 16;
    const LARGEST_CHUNK: usize = 1 << 15;
    /// The number of chunks before the second one of the largest size.
    const GROWING_CHUNKS: usize = (Self::LARGEST_CHUNK / Self::FIRST_CHUNK).ilog2() as usize + 2;

    /// The index of the first label of a chunk. Each chunk is as large as all chunks before it, up
    /// to `LARGEST_CHUNK`.
    fn start(chunk: usize) -> usize {
        match chunk {
            0 => 0,
            _ if chunk < Self::GROWING_CHUNKS => Self::FIRST_CHUNK << (chunk - 1),
            _ => (chunk + 2 - Self::GROWING_CHUNKS) * Self::LARGEST_CHUNK,
        }
    }

    fn size(chunk: usize) -> usize {
        Self::start(chunk + 1) - Self::start(chunk)
    }

    pub fn count(&self) -> usize {
        match self.chunks.last() {
            Some(last) => Self::start(self.chunks.len() - 1) + last.len(),
            None => 0,
        }
    }

    pub fn bytes(&self) -> usize {
        let capacity = self.chunks.iter().map(Vec::capacity).sum::<usize>();
        capacity * size_of::<L>()
    }

    pub fn chunks(&self) -> impl Iterator<Item = &[L]> {
        self.chunks.iter().map(Vec::as_slice)
    }

    #[inline]
    pub fn get(&self, index: usize) -> &L {
        if index < Self::LARGEST_CHUNK {
            let chunk = (index / Self::FIRST_CHUNK).checked_ilog2();
            let chunk = chunk.map_or(0, |log| log as usize + 1);
            &self.chunks[chunk][index - Self::start(chunk)]
        } else {
            let chunk = index / Self::LARGEST_CHUNK + Self::GROWING_CHUNKS - 2;
            &self.chunks[chunk][index % Self::LARGEST_CHUNK]
        }
    }

    pub fn push(&mut self, label: L) -> Result<(), TryReserveError> {
        let chunks = self.chunks.len();
        match self.chunks.last_mut() {
            Some(chunk) if chunk.len() < Self::size(chunks - 1) => chunk.push(label),
            _ => {
                let mut chunk = Vec::new();
                chunk.try_reserve_exact(Self::size(chunks))?;
                chunk.push(label);
                self.chunks.try_reserve(1)?;
                self.chunks.push(chunk);
            }
        }
        Ok(())
    }

    /// Remove labels without allocating memory. The others keep their order and move to the first
    /// chunks, and the empty chunks are freed.
    pub fn retain(&mut self, mut keep: impl FnMut(&L) -> bool) {
        let mut to = 0;
        for from in 0..self.chunks.len() {
            self.chunks[from].retain(&mut keep);
            while to < from {
                let (before, after) = self.chunks.split_at_mut(from);
                let (target, source) = (&mut before[to], &mut after[0]);
                let room = Self::size(to) - target.len();
                target.extend(source.drain(..room.min(source.len())));
                if target.len() < Self::size(to) {
                    break;
                }
                to += 1;
            }
        }
        self.chunks.truncate(to + 1);
        self.chunks.pop_if(|chunk| chunk.is_empty());
    }
}

/// Append `labels` to `list`. Unlike `Vec::extend`, this returns an error if there is no memory.
pub fn append<L: Copy>(list: &mut Vec<L>, labels: &[L]) -> Result<(), TryReserveError> {
    list.try_reserve_exact(labels.len())?;
    list.extend_from_slice(labels);
    Ok(())
}

#[test]
fn a_list_keeps_its_order_and_wastes_little() {
    // The list fills several chunks of the largest size.
    let total = 3 * LabelList::<u32>::LARGEST_CHUNK as u32 + 5;
    let check = |list: &LabelList<u32>, expected: &[u32]| {
        assert_eq!(list.count(), expected.len());
        assert!(list.chunks().flatten().eq(expected));
        assert!((0..expected.len()).all(|i| list.get(i) == &expected[i]));
        assert!(list.bytes() <= size_of::<u32>() * (2 * expected.len()).max(16));
    };
    let mut full = LabelList::default();
    for label in 0..total {
        full.push(label).unwrap();
    }
    check(&full, &(0..total).collect::<Vec<_>>());
    let keep: [fn(u32) -> bool; 6] = [
        |_| true,
        |_| false,
        |i| i % 3 == 0,
        |i| i < 40,
        |i| i > 90_000,
        |i| i.wrapping_mul(2_654_435_761) >> 31 == 0,
    ];
    for keep in keep {
        let mut list = LabelList {
            chunks: full.chunks.clone(),
        };
        list.retain(|&label| keep(label));
        let mut expected: Vec<u32> = (0..total).filter(|&label| keep(label)).collect();
        check(&list, &expected);
        for label in 0..100 {
            list.push(label).unwrap();
            expected.push(label);
        }
        check(&list, &expected);
    }
}
