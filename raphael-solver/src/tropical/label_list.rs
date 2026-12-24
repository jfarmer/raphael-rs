/// A list that grows without moving its labels. A growing `Vec` holds its old and its new
/// buffer while it copies, and then up to half of the new one is unused.
pub(super) struct LabelList<L> {
    pub chunks: Vec<Vec<L>>,
}

impl<L> Default for LabelList<L> {
    fn default() -> Self {
        Self { chunks: Vec::new() }
    }
}

impl<L> From<Vec<L>> for LabelList<L> {
    fn from(labels: Vec<L>) -> Self {
        Self {
            chunks: vec![labels],
        }
    }
}

impl<L> LabelList<L> {
    const FIRST_CHUNK: usize = 16;
    pub const LARGEST_CHUNK: usize = 1 << 15;

    pub fn count(&self) -> usize {
        self.chunks.iter().map(Vec::len).sum()
    }

    pub fn push(&mut self, label: L) {
        match self.chunks.last_mut() {
            Some(chunk) if chunk.len() < chunk.capacity() => chunk.push(label),
            _ => {
                let size = self.count().clamp(Self::FIRST_CHUNK, Self::LARGEST_CHUNK);
                let mut chunk = Vec::with_capacity(size);
                chunk.push(label);
                self.chunks.push(chunk);
            }
        }
    }

    pub fn into_vec(self) -> Vec<L> {
        let mut labels = Vec::with_capacity(self.count());
        for chunk in self.chunks {
            labels.extend(chunk);
        }
        labels
    }
}
