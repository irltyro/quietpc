use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub const STATE_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FanOriginal {
    pub enable: u8,
    pub pwm: Option<u8>,
    /// Value of `pwmN_mode` before QuietPC touched the channel (0 = DC, 1 = PWM).
    /// Missing in state files written by older versions.
    #[serde(default)]
    pub mode: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PowerBackup {
    pub ppd_profile: Option<String>,
    pub governor: Option<String>,
    pub gpu_level: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistentState {
    pub version: u32,
    pub boot_id: String,
    pub active: bool,
    pub fan_originals: BTreeMap<String, FanOriginal>,
    pub rgb_baseline_saved: bool,
    pub rgb_off_applied: bool,
    pub power_backup: Option<PowerBackup>,
    pub updated_at: i64,
}

impl Default for PersistentState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            boot_id: String::new(),
            active: false,
            fan_originals: BTreeMap::new(),
            rgb_baseline_saved: false,
            rgb_off_applied: false,
            power_backup: None,
            updated_at: now(),
        }
    }
}

impl PersistentState {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(path)
            .with_context(|| format!("не удалось прочитать состояние {}", path.display()))?;
        let mut state: PersistentState = serde_json::from_str(&text)
            .with_context(|| format!("некорректный JSON состояния {}", path.display()))?;
        state.version = STATE_VERSION;
        Ok(state)
    }

    pub fn save_atomic(&mut self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        self.updated_at = now();
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(self)?;
        fs::write(&tmp, text)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    /// A state file from a previous boot must never be applied to the current
    /// hardware automatically: BIOS values are the safe baseline.
    pub fn reconcile_boot(&mut self, current_boot_id: &str) -> bool {
        let changed = self.boot_id != current_boot_id;
        if changed {
            self.boot_id = current_boot_id.to_string();
            self.active = false;
            self.fan_originals.clear();
            self.rgb_off_applied = false;
            self.power_backup = None;
        }
        changed
    }
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn boot_id() -> String {
    fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boot_change_resets_state() {
        let mut state = PersistentState {
            active: true,
            boot_id: "old".into(),
            ..PersistentState::default()
        };
        state.fan_originals.insert(
            "it87:pwm1".into(),
            FanOriginal {
                enable: 2,
                pwm: Some(100),
                mode: None,
            },
        );
        assert!(state.reconcile_boot("new"));
        assert!(!state.active);
        assert!(state.fan_originals.is_empty());
        assert_eq!(state.boot_id, "new");
        assert!(!state.reconcile_boot("new"));
    }
}
