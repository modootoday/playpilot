//! C-ABI-ready window/platform descriptors and swappable platform HAL trait
//! covering achievements, stats, cloud saves, rich presence, and overlay state.

use std::collections::{BTreeMap, BTreeSet};

use pp_base::{EngineError, EngineResult};
use serde::{Deserialize, Serialize};

/// Default in-memory cloud storage quota for [`HeadlessPlatformHal`] (64 MiB).
pub const DEFAULT_CLOUD_QUOTA_BYTES: usize = 64 * 1024 * 1024;

/// Maximum length for platform achievement, stat, presence, or save identifiers.
const MAX_PLATFORM_KEY_LEN: usize = 128;

/// Platform backend implementation identifier with stable C-ABI discriminant.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformBackendKind {
    /// Deterministic in-memory emulator used for CI and non-store builds.
    #[default]
    Headless = 0,
    /// Native desktop window/OS backend without store integration.
    Desktop = 1,
    /// Steamworks C-ABI adapter backend.
    Steamworks = 2,
}

/// Window presentation mode with stable C-ABI discriminant.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayMode {
    /// Standard resizable or fixed OS window.
    #[default]
    Windowed = 0,
    /// Fullscreen borderless desktop window.
    BorderlessFullscreen = 1,
    /// Exclusive display-mode fullscreen.
    ExclusiveFullscreen = 2,
}

/// C-ABI-ready window creation descriptor.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WindowDesc {
    /// Logical window width in pixels (`> 0`).
    pub width: u32,
    /// Logical window height in pixels (`> 0`).
    pub height: u32,
    /// Presentation mode.
    pub display_mode: DisplayMode,
    /// Vertical sync flag (`0` = disabled, `1` = enabled).
    pub vsync: u32,
    /// Resizable flag (`0` = fixed, `1` = resizable).
    pub resizable: u32,
    /// Target refresh rate in Hz (`0` = desktop default).
    pub target_refresh_hz: u32,
}

impl Default for WindowDesc {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            display_mode: DisplayMode::Windowed,
            vsync: 1,
            resizable: 1,
            target_refresh_hz: 60,
        }
    }
}

impl WindowDesc {
    /// Validates dimensions and C-ABI boolean flags (`0` or `1`).
    pub fn validate(&self) -> EngineResult<()> {
        if self.width == 0 || self.height == 0 {
            return Err(EngineError::InvalidArgument(
                "window width and height must be > 0".to_owned(),
            ));
        }
        if self.vsync > 1 {
            return Err(EngineError::InvalidArgument(
                "window vsync flag must be 0 or 1".to_owned(),
            ));
        }
        if self.resizable > 1 {
            return Err(EngineError::InvalidArgument(
                "window resizable flag must be 0 or 1".to_owned(),
            ));
        }
        Ok(())
    }

    /// Returns `true` when vertical sync is enabled.
    pub fn is_vsync_enabled(&self) -> bool {
        self.vsync == 1
    }

    /// Returns `true` when the window is resizable.
    pub fn is_resizable(&self) -> bool {
        self.resizable == 1
    }
}

/// C-ABI-ready platform runtime status snapshot.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PlatformStatus {
    /// Active backend kind.
    pub backend: PlatformBackendKind,
    /// Platform overlay visibility flag (`0` = hidden, `1` = active).
    pub overlay_active: u32,
    /// Cloud save availability flag (`0` = disabled, `1` = enabled).
    pub cloud_enabled: u32,
    /// Online connectivity flag (`0` = offline, `1` = online).
    pub online: u32,
    /// Initialization flag (`0` = uninitialized, `1` = ready).
    pub initialized: u32,
}

impl PlatformStatus {
    /// Returns `true` when the platform overlay is active.
    pub fn is_overlay_active(&self) -> bool {
        self.overlay_active == 1
    }

    /// Returns `true` when cloud saves are enabled.
    pub fn is_cloud_enabled(&self) -> bool {
        self.cloud_enabled == 1
    }

    /// Returns `true` when the platform reports an online connection.
    pub fn is_online(&self) -> bool {
        self.online == 1
    }

    /// Returns `true` when the backend is initialized and ready.
    pub fn is_initialized(&self) -> bool {
        self.initialized == 1
    }
}

/// Swappable platform services seam (achievements, stats, cloud saves,
/// rich presence, and overlay state).
pub trait PlatformHal {
    /// Returns the active backend kind.
    fn backend_kind(&self) -> PlatformBackendKind;

    /// Returns a C-ABI-ready runtime status snapshot.
    fn status(&self) -> PlatformStatus;

    /// Unlocks an achievement by identifier.
    ///
    /// Returns `Ok(true)` if newly unlocked, or `Ok(false)` if already unlocked.
    fn unlock_achievement(&mut self, id: &str) -> EngineResult<bool>;

    /// Returns `true` if the achievement has been unlocked.
    fn is_achievement_unlocked(&self, id: &str) -> bool;

    /// Returns all unlocked achievement identifiers in sorted order.
    fn unlocked_achievements(&self) -> Vec<String>;

    /// Sets an integer stat value.
    fn set_stat_i64(&mut self, key: &str, value: i64) -> EngineResult<()>;

    /// Gets an integer stat value if present.
    fn get_stat_i64(&self, key: &str) -> Option<i64>;

    /// Adds `delta` to an integer stat with overflow checking, returning the new value.
    fn add_stat_i64(&mut self, key: &str, delta: i64) -> EngineResult<i64>;

    /// Sets a finite floating-point stat value.
    fn set_stat_f64(&mut self, key: &str, value: f64) -> EngineResult<()>;

    /// Gets a floating-point stat value if present.
    fn get_stat_f64(&self, key: &str) -> Option<f64>;

    /// Writes binary save data into a named cloud slot.
    fn write_cloud_save(&mut self, slot: &str, bytes: &[u8]) -> EngineResult<()>;

    /// Reads binary save data from a named cloud slot.
    fn read_cloud_save(&self, slot: &str) -> EngineResult<Vec<u8>>;

    /// Deletes a named cloud slot, returning `Ok(true)` if it existed.
    fn delete_cloud_save(&mut self, slot: &str) -> EngineResult<bool>;

    /// Returns `true` if the named cloud save slot exists.
    fn cloud_save_exists(&self, slot: &str) -> bool;

    /// Returns all existing cloud save slot names in sorted order.
    fn list_cloud_saves(&self) -> Vec<String>;

    /// Sets a rich presence key-value pair.
    fn set_rich_presence(&mut self, key: &str, value: &str) -> EngineResult<()>;

    /// Reads a rich presence value for `key`.
    fn get_rich_presence(&self, key: &str) -> Option<&str>;

    /// Clears all rich presence entries.
    fn clear_rich_presence(&mut self);

    /// Returns `true` while the platform overlay is currently open/active.
    fn is_overlay_active(&self) -> bool;

    /// Updates the platform overlay active state.
    fn set_overlay_active(&mut self, active: bool);
}

/// Full in-memory [`PlatformHal`] emulator for headless CI and non-Steam builds.
#[derive(Debug, Clone)]
pub struct HeadlessPlatformHal {
    achievements: BTreeSet<String>,
    stats_i64: BTreeMap<String, i64>,
    stats_f64: BTreeMap<String, f64>,
    cloud_saves: BTreeMap<String, Vec<u8>>,
    rich_presence: BTreeMap<String, String>,
    max_cloud_bytes: usize,
    cloud_bytes_used: usize,
    cloud_enabled: bool,
    online: bool,
    overlay_active: bool,
}

impl Default for HeadlessPlatformHal {
    fn default() -> Self {
        Self::new()
    }
}

impl HeadlessPlatformHal {
    /// Creates an initialized headless emulator with the default 64 MiB cloud quota.
    pub fn new() -> Self {
        Self::with_cloud_quota(DEFAULT_CLOUD_QUOTA_BYTES)
    }

    /// Creates an initialized headless emulator with a custom cloud byte quota.
    pub fn with_cloud_quota(max_cloud_bytes: usize) -> Self {
        Self {
            achievements: BTreeSet::new(),
            stats_i64: BTreeMap::new(),
            stats_f64: BTreeMap::new(),
            cloud_saves: BTreeMap::new(),
            rich_presence: BTreeMap::new(),
            max_cloud_bytes,
            cloud_bytes_used: 0,
            cloud_enabled: true,
            online: true,
            overlay_active: false,
        }
    }

    /// Enables or disables simulated cloud saves.
    pub fn set_cloud_enabled(&mut self, enabled: bool) {
        self.cloud_enabled = enabled;
    }

    /// Updates the simulated online connectivity flag.
    pub fn set_online(&mut self, online: bool) {
        self.online = online;
    }

    /// Returns total bytes currently stored in simulated cloud saves.
    pub fn cloud_bytes_used(&self) -> usize {
        self.cloud_bytes_used
    }

    /// Returns the configured cloud byte quota.
    pub fn cloud_quota_bytes(&self) -> usize {
        self.max_cloud_bytes
    }

    fn ensure_cloud_enabled(&self) -> EngineResult<()> {
        if !self.cloud_enabled {
            return Err(EngineError::Io("cloud saves are disabled".to_owned()));
        }
        Ok(())
    }
}

impl PlatformHal for HeadlessPlatformHal {
    fn backend_kind(&self) -> PlatformBackendKind {
        PlatformBackendKind::Headless
    }

    fn status(&self) -> PlatformStatus {
        PlatformStatus {
            backend: PlatformBackendKind::Headless,
            overlay_active: u32::from(self.overlay_active),
            cloud_enabled: u32::from(self.cloud_enabled),
            online: u32::from(self.online),
            initialized: 1,
        }
    }

    fn unlock_achievement(&mut self, id: &str) -> EngineResult<bool> {
        let valid = validate_platform_key(id, "achievement id")?;
        Ok(self.achievements.insert(valid))
    }

    fn is_achievement_unlocked(&self, id: &str) -> bool {
        self.achievements.contains(id)
    }

    fn unlocked_achievements(&self) -> Vec<String> {
        self.achievements.iter().cloned().collect()
    }

    fn set_stat_i64(&mut self, key: &str, value: i64) -> EngineResult<()> {
        let valid = validate_platform_key(key, "stat key")?;
        self.stats_i64.insert(valid, value);
        Ok(())
    }

    fn get_stat_i64(&self, key: &str) -> Option<i64> {
        self.stats_i64.get(key).copied()
    }

    fn add_stat_i64(&mut self, key: &str, delta: i64) -> EngineResult<i64> {
        let valid = validate_platform_key(key, "stat key")?;
        let current = self.stats_i64.get(&valid).copied().unwrap_or(0);
        let next = current.checked_add(delta).ok_or_else(|| {
            EngineError::InvalidArgument(format!("stat '{valid}' overflowed i64"))
        })?;
        self.stats_i64.insert(valid, next);
        Ok(next)
    }

    fn set_stat_f64(&mut self, key: &str, value: f64) -> EngineResult<()> {
        let valid = validate_platform_key(key, "stat key")?;
        if !value.is_finite() {
            return Err(EngineError::InvalidArgument(format!(
                "stat '{valid}' value must be finite"
            )));
        }
        self.stats_f64.insert(valid, value);
        Ok(())
    }

    fn get_stat_f64(&self, key: &str) -> Option<f64> {
        self.stats_f64.get(key).copied()
    }

    fn write_cloud_save(&mut self, slot: &str, bytes: &[u8]) -> EngineResult<()> {
        self.ensure_cloud_enabled()?;
        let valid = validate_cloud_slot(slot)?;
        let existing_len = self.cloud_saves.get(&valid).map(Vec::len).unwrap_or(0);
        let used_without_slot = self.cloud_bytes_used.saturating_sub(existing_len);
        let next_used = used_without_slot.checked_add(bytes.len()).ok_or_else(|| {
            EngineError::OutOfCapacity("cloud save quota size overflow".to_owned())
        })?;
        if next_used > self.max_cloud_bytes {
            return Err(EngineError::OutOfCapacity(format!(
                "cloud save quota exceeded ({next_used} > {} bytes)",
                self.max_cloud_bytes
            )));
        }
        self.cloud_saves.insert(valid, bytes.to_vec());
        self.cloud_bytes_used = next_used;
        Ok(())
    }

    fn read_cloud_save(&self, slot: &str) -> EngineResult<Vec<u8>> {
        self.ensure_cloud_enabled()?;
        let valid = validate_cloud_slot(slot)?;
        self.cloud_saves
            .get(&valid)
            .cloned()
            .ok_or_else(|| EngineError::NotFound(format!("cloud save slot '{valid}' not found")))
    }

    fn delete_cloud_save(&mut self, slot: &str) -> EngineResult<bool> {
        self.ensure_cloud_enabled()?;
        let valid = validate_cloud_slot(slot)?;
        if let Some(removed) = self.cloud_saves.remove(&valid) {
            self.cloud_bytes_used = self.cloud_bytes_used.saturating_sub(removed.len());
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn cloud_save_exists(&self, slot: &str) -> bool {
        self.cloud_saves.contains_key(slot)
    }

    fn list_cloud_saves(&self) -> Vec<String> {
        self.cloud_saves.keys().cloned().collect()
    }

    fn set_rich_presence(&mut self, key: &str, value: &str) -> EngineResult<()> {
        let valid = validate_platform_key(key, "rich presence key")?;
        if value.chars().any(char::is_control) {
            return Err(EngineError::InvalidArgument(
                "rich presence value must not contain control characters".to_owned(),
            ));
        }
        self.rich_presence.insert(valid, value.to_owned());
        Ok(())
    }

    fn get_rich_presence(&self, key: &str) -> Option<&str> {
        self.rich_presence.get(key).map(String::as_str)
    }

    fn clear_rich_presence(&mut self) {
        self.rich_presence.clear();
    }

    fn is_overlay_active(&self) -> bool {
        self.overlay_active
    }

    fn set_overlay_active(&mut self, active: bool) {
        self.overlay_active = active;
    }
}

fn validate_platform_key(raw: &str, kind: &str) -> EngineResult<String> {
    if raw.is_empty() || raw.trim() != raw {
        return Err(EngineError::InvalidArgument(format!(
            "{kind} must be non-empty without leading or trailing whitespace"
        )));
    }
    if raw.len() > MAX_PLATFORM_KEY_LEN {
        return Err(EngineError::InvalidArgument(format!(
            "{kind} exceeds max length ({MAX_PLATFORM_KEY_LEN})"
        )));
    }
    if raw.chars().any(char::is_control) {
        return Err(EngineError::InvalidArgument(format!(
            "{kind} must not contain control characters"
        )));
    }
    Ok(raw.to_owned())
}

fn validate_cloud_slot(raw: &str) -> EngineResult<String> {
    let valid = validate_platform_key(raw, "cloud save slot")?;
    if valid.contains('/') || valid.contains('\\') || valid.contains(':') || valid.contains('.') {
        return Err(EngineError::InvalidArgument(
            "cloud save slot must not contain path separators, ':', or '.'".to_owned(),
        ));
    }
    Ok(valid)
}
