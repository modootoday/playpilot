//! Native runtime-owned colliders for explicitly authored Active terrain.
//! Visual/retained decoded terrain is not physics ownership.

use std::collections::{BTreeMap, BTreeSet};

use pp_base::{DVec3, EngineError, EngineResult};
use pp_physics::{ColliderHandle, HeightfieldDesc, PhysicsBackend};
use pp_world::{BakedWorldLoader, ChunkCoord, ChunkState};

#[derive(Debug)]
struct OwnedTerrain {
    handle: ColliderHandle,
    #[cfg(test)]
    sample_bytes: usize,
}

/// Separate from the logical asset-residency budget: each Active coordinate
/// owns one physics collider and its copy of the decoded source heights.
#[derive(Debug, Default)]
pub(crate) struct ActiveTerrainColliders {
    owned: BTreeMap<ChunkCoord, OwnedTerrain>,
    #[cfg(test)]
    fail_after: Option<usize>,
}

impl ActiveTerrainColliders {
    /// Reconcile the actual committed Active state, not a transition report.
    /// New colliders are staged first; any recoverable creation failure rolls
    /// back just the staged colliders. The caller must not run a script/physics
    /// tick before success. World loader publication is a separate transaction.
    pub(crate) fn reconcile(
        &mut self,
        physics: &mut impl PhysicsBackend,
        loader: &BakedWorldLoader,
    ) -> EngineResult<()> {
        let mut desired = BTreeSet::new();
        let mut additions = Vec::new();
        for (coord, state) in loader.resident_chunks() {
            if state != ChunkState::Active {
                continue;
            }
            let Some(terrain) = loader.resident_terrain(coord)? else {
                continue;
            };
            desired.insert(coord);
            if !self.owned.contains_key(&coord) {
                let [x, z] = terrain.corner_world;
                let desc = HeightfieldDesc::new(
                    DVec3::new(x, 0.0, z),
                    terrain.depth,
                    terrain.width,
                    terrain.sample_spacing,
                    terrain.sample_spacing,
                );
                additions.push((coord, desc, terrain.heights));
            }
        }

        let mut staged = BTreeMap::new();
        for (coord, desc, heights) in additions {
            #[cfg(test)]
            let result = if self.fail_after == Some(staged.len()) {
                self.fail_after = None;
                Err(EngineError::OutOfCapacity(
                    "injected terrain collider capacity".into(),
                ))
            } else {
                physics.add_heightfield(&desc, heights)
            };
            #[cfg(not(test))]
            let result = physics.add_heightfield(&desc, heights);

            match result {
                Ok(handle) => {
                    staged.insert(
                        coord,
                        OwnedTerrain {
                            handle,
                            #[cfg(test)]
                            sample_bytes: std::mem::size_of_val(heights),
                        },
                    );
                }
                Err(error) => {
                    // Removal failures are invariant faults. Keep any handle
                    // that could not be removed tracked for later cleanup.
                    let mut rollback_error = None;
                    for (coord, owned) in staged {
                        if let Err(err) = physics.remove_heightfield(owned.handle) {
                            self.owned.insert(coord, owned);
                            rollback_error = Some(err);
                        }
                    }
                    if let Some(err) = rollback_error {
                        return Err(EngineError::Internal(format!(
                            "terrain addition failed ({error}); rollback failed ({err})"
                        )));
                    }
                    return Err(error);
                }
            }
        }
        self.owned.extend(staged);
        let obsolete: Vec<_> = self
            .owned
            .keys()
            .copied()
            .filter(|coord| !desired.contains(coord))
            .collect();
        for coord in obsolete {
            // Only remove a tracked owned handle. On an invariant failure
            // retain the entry (and any new ones) for retry/cleanup.
            physics.remove_heightfield(self.owned[&coord].handle)?;
            self.owned.remove(&coord);
        }
        Ok(())
    }

    pub(crate) fn clear(&mut self, physics: &mut impl PhysicsBackend) -> EngineResult<()> {
        let coords: Vec<_> = self.owned.keys().copied().collect();
        let mut result = Ok(());
        for coord in coords {
            match physics.remove_heightfield(self.owned[&coord].handle) {
                Ok(()) => {
                    self.owned.remove(&coord);
                }
                Err(err) => result = Err(err),
            }
        }
        result
    }

    #[cfg(test)]
    pub(crate) fn fail_after_additions(&mut self, count: usize) {
        self.fail_after = Some(count);
    }

    #[cfg(test)]
    pub(crate) fn snapshot(&self) -> BTreeMap<ChunkCoord, (ColliderHandle, usize)> {
        self.owned
            .iter()
            .map(|(&coord, owned)| (coord, (owned.handle, owned.sample_bytes)))
            .collect()
    }
}
