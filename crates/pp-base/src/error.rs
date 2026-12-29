//! Canonical error types for the PlayPilot engine.

/// Unified error type returned across PlayPilot subsystems.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EngineError {
    /// A caller supplied an argument that violates a documented contract.
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    /// The requested entity, resource, or entry does not exist.
    #[error("not found: {0}")]
    NotFound(String),
    /// A fixed or addressable capacity limit has been reached.
    #[error("out of capacity: {0}")]
    OutOfCapacity(String),
    /// Binary or structured input failed integrity or bounds validation.
    #[error("corrupt data: {0}")]
    CorruptData(String),
    /// An operation exceeded its configured time, memory, or step budget.
    #[error("budget exceeded: {0}")]
    BudgetExceeded(String),
    /// An underlying filesystem, network, or platform I/O failure occurred.
    #[error("io error: {0}")]
    Io(String),
    /// An unexpected internal invariant failure occurred.
    #[error("internal error: {0}")]
    Internal(String),
}

impl From<std::io::Error> for EngineError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

/// Convenience result alias using [`EngineError`].
pub type EngineResult<T> = Result<T, EngineError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_display_messages_are_descriptive() {
        assert_eq!(
            EngineError::InvalidArgument("zero bound".to_owned()).to_string(),
            "invalid argument: zero bound"
        );
        assert_eq!(
            EngineError::NotFound("asset".to_owned()).to_string(),
            "not found: asset"
        );
        assert_eq!(
            EngineError::OutOfCapacity("slot map".to_owned()).to_string(),
            "out of capacity: slot map"
        );
        assert_eq!(
            EngineError::CorruptData("bad magic".to_owned()).to_string(),
            "corrupt data: bad magic"
        );
        assert_eq!(
            EngineError::BudgetExceeded("script tick".to_owned()).to_string(),
            "budget exceeded: script tick"
        );
        assert_eq!(
            EngineError::Io("disk full".to_owned()).to_string(),
            "io error: disk full"
        );
        assert_eq!(
            EngineError::Internal("unreachable state".to_owned()).to_string(),
            "internal error: unreachable state"
        );
    }

    #[test]
    fn io_error_converts_into_engine_error_io() {
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "missing file");
        let engine_err = EngineError::from(io_err);
        assert!(matches!(engine_err, EngineError::Io(_)));
        assert!(engine_err.to_string().contains("missing file"));
    }
}
