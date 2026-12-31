//! Readiness-gated two-tier replacement coverage for independent spatial domains.

/// Which representation of one spatial domain may be published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverageTier {
    /// Neither a parent nor a complete child representation is ready.
    Unavailable,
    /// The coarse parent alone covers the domain.
    Parent,
    /// The complete child representation alone covers the domain.
    Children,
}

/// Readiness of a coarse parent and its complete set of child domains.
///
/// The caller owns stable domain keys, request priorities, generation budgets,
/// revisions and residency. A ready but empty representation is distinct from
/// one that is not ready. Partial children must not be marked complete.
/// This is a CPU publication policy, not a GPU residency or geometry guarantee.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CoverageReadiness {
    pub parent_ready: bool,
    pub children_complete: bool,
}

impl CoverageReadiness {
    /// Prefer the desired tier only once complete; otherwise preserve whichever
    /// complete representation is ready. Exactly one tier is published at a time.
    #[inline]
    pub const fn select(self, prefer_children: bool) -> CoverageTier {
        match (self.parent_ready, self.children_complete, prefer_children) {
            (true, true, true) | (false, true, _) => CoverageTier::Children,
            (true, _, _) => CoverageTier::Parent,
            _ => CoverageTier::Unavailable,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_cut_never_drops_the_only_complete_representation() {
        for parent_ready in [false, true] {
            for children_complete in [false, true] {
                let ready = CoverageReadiness {
                    parent_ready,
                    children_complete,
                };
                for prefer_children in [false, true] {
                    let selected = ready.select(prefer_children);
                    assert_eq!(
                        selected == CoverageTier::Unavailable,
                        !parent_ready && !children_complete
                    );
                    match selected {
                        CoverageTier::Parent => {
                            assert!(parent_ready && (!prefer_children || !children_complete))
                        }
                        CoverageTier::Children => {
                            assert!(children_complete && (prefer_children || !parent_ready))
                        }
                        CoverageTier::Unavailable => {}
                    }
                }
            }
        }
        let mut ready = CoverageReadiness {
            parent_ready: true,
            children_complete: false,
        };
        assert_eq!(ready.select(true), CoverageTier::Parent);
        ready.children_complete = true; // including a completed empty child set
        assert_eq!(ready.select(true), CoverageTier::Children);
        ready.parent_ready = false;
        assert_eq!(ready.select(false), CoverageTier::Children);
        ready.parent_ready = true;
        assert_eq!(ready.select(false), CoverageTier::Parent);
    }
}
