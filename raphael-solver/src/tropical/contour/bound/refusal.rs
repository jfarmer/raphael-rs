use crate::SolverException;
use crate::tropical::graph::GraphError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refusal {
    /// More effect states than the limit.
    GraphTooLarge,
    /// More memory than the policy allows.
    TableTooLarge,
    OutOfMemory,
    /// A value does not fit its packed type, or no offsets were found that
    /// make every delay positive.
    Unrepresentable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TableError {
    Interrupted,
    NoSolution,
    Refused(Refusal),
}

impl TableError {
    pub(super) fn refusal(self) -> Result<Refusal, SolverException> {
        match self {
            Self::Interrupted => Err(SolverException::Interrupted),
            Self::NoSolution => Err(SolverException::NoSolution),
            Self::Refused(refusal) => Ok(refusal),
        }
    }
}

/// Return `None` if the finest table is refused. The search then keeps its first table.
pub(super) fn keep_first<T>(finest: Result<T, TableError>) -> Result<Option<T>, SolverException> {
    match finest {
        Ok(finest) => Ok(Some(finest)),
        Err(error) => {
            log_refused_finest(error.refusal()?);
            Ok(None)
        }
    }
}

/// This only writes to the log. Formal verification treats it as a function without a body.
fn log_refused_finest(refusal: Refusal) {
    log::info!("Keeping the first pooled bound, because the finest one is refused: {refusal:?}");
}

impl From<Refusal> for TableError {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<GraphError> for TableError {
    fn from(error: GraphError) -> Self {
        match error {
            GraphError::Interrupted => Self::Interrupted,
            GraphError::TooLarge => Self::Refused(Refusal::GraphTooLarge),
        }
    }
}

/// The reason for each graph and table that was refused before the accepted one.
#[derive(Debug, Default)]
pub(in crate::tropical::contour) struct Refusals(pub(super) Vec<Refusal>);

impl Refusals {
    #[cfg(test)]
    pub(in crate::tropical::contour) fn table_too_large() -> Self {
        Self(vec![Refusal::TableTooLarge])
    }

    /// Whether a better table may fit once other memory is free.
    pub(in crate::tropical::contour) fn out_of_memory(&self) -> bool {
        self.0.contains(&Refusal::OutOfMemory)
    }
}
