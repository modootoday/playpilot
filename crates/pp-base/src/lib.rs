//! Foundational types, handles, and diagnostics for the PlayPilot engine.

/// Engine name identifier.
pub const ENGINE_NAME: &str = "PlayPilot";

/// Semantic version string read from Cargo metadata.
pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Compact, copyable strongly-typed generational handle placeholder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Handle {
    pub index: u32,
    pub generation: u32,
}

impl Handle {
    /// Creates a new handle from an index and generation counter.
    #[inline]
    pub const fn new(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_metadata_is_valid() {
        assert_eq!(ENGINE_NAME, "PlayPilot");
        assert!(!ENGINE_VERSION.is_empty());
    }

    #[test]
    fn handle_round_trips_fields() {
        let h = Handle::new(7, 3);
        assert_eq!(h.index, 7);
        assert_eq!(h.generation, 3);
    }
}
