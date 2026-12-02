use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_CONFIG_PATH: &str = "/etc/quietpc/config.toml";
pub const DEFAULT_STATE_DIR: &str = "/var/lib/quietpc";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub daemon: DaemonConfig,
    pub fans: FansConfig,
    pub rgb: RgbConfig,
    pub power: PowerConfig,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(path)
            .with_context(|| format!("не удалось прочитать конфиг {}", path.display()))?;
        let cfg: Config = toml::from_str(&text)
            .with_context(|| format!("некорректный TOML в {}", path.display()))?;
        Ok(cfg.sanitized())
    }

    pub fn sanitized(mut self) -> Self {
        self.daemon.poll_interval_ms = self.daemon.poll_interval_ms.clamp(500, 30_000);
        self.fans.poll_interval_ms = self.fans.poll_interval_ms.clamp(500, 30_000);
        self.fans.ramp_step = self.fans.ramp_step.clamp(1, 255);
        self.fans.hysteresis_c = self.fans.hysteresis_c.clamp(0.0, 20.0);
        self.fans.cpu_min_pwm = self.fans.cpu_min_pwm.clamp(20, 255);
        self.fans.emergency_cpu_c = self.fans.emergency_cpu_c.clamp(50.0, 110.0);
        self.fans.emergency_gpu_c = self.fans.emergency_gpu_c.clamp(50.0, 115.0);
        self.fans.release_cpu_c = self
            .fans
            .release_cpu_c
            .clamp(self.fans.emergency_cpu_c, 110.0);
        self.fans.release_gpu_c = self
            .fans
            .release_gpu_c
            .clamp(self.fans.emergency_gpu_c, 115.0);
        self.rgb.timeout_secs = self.rgb.timeout_secs.clamp(5, 120);
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DaemonConfig {
    pub socket_path: PathBuf,
    pub state_dir: PathBuf,
    pub allowed_uid: u32,
    pub allowed_gid: u32,
    pub poll_interval_ms: u64,
    /// Re-apply quiet mode after a reboot. Off by default: BIOS is a safer baseline.
    pub resume_on_boot: bool,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            socket_path: PathBuf::from("/run/quietpc/control.sock"),
            state_dir: PathBuf::from(DEFAULT_STATE_DIR),
            allowed_uid: 1000,
            allowed_gid: 1000,
            poll_interval_ms: 1000,
            resume_on_boot: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FansConfig {
    pub enabled: bool,
    /// Try to load motherboard hwmon drivers if no PWM channels were found.
    pub probe_modules: bool,
    /// Each entry is passed to `modprobe` as "module [args...]".
    pub modules: Vec<String>,
    pub poll_interval_ms: u64,
    /// Maximum PWM change per tick (0..255 scale).
    pub ramp_step: u8,
    /// Temperature hysteresis in degrees Celsius.
    pub hysteresis_c: f32,
    pub cpu_min_pwm: u8,
    pub case_min_pwm: u8,
    pub gpu_min_pwm: u8,
    /// Allow the GPU fan to stop completely at low temperatures when the card supports it.
    pub allow_gpu_zero: bool,
    pub emergency_cpu_c: f32,
    pub emergency_gpu_c: f32,
    pub release_cpu_c: f32,
    pub release_gpu_c: f32,
}

impl Default for FansConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            probe_modules: true,
            modules: vec![
                "it87 ignore_resource_conflict=1".to_string(),
                "nct6775".to_string(),
                "nct6683".to_string(),
            ],
            poll_interval_ms: 2000,
            ramp_step: 16,
            hysteresis_c: 3.0,
            cpu_min_pwm: 76,  // ~30 %
            case_min_pwm: 64, // ~25 %
            gpu_min_pwm: 51,  // ~20 %
            allow_gpu_zero: true,
            emergency_cpu_c: 90.0,
            emergency_gpu_c: 100.0,
            release_cpu_c: 95.0,
            release_gpu_c: 105.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RgbConfig {
    pub enabled: bool,
    /// Empty/None means auto-detect (config -> /usr/bin/openrgb -> PATH).
    pub binary: Option<PathBuf>,
    pub config_dir: PathBuf,
    pub baseline_profile: String,
    pub timeout_secs: u64,
    /// Close a running OpenRGB GUI/server before taking over the devices.
    /// Enabled by default so enabling quiet mode needs no manual step.
    pub kill_running: bool,
    /// Device name substrings that must not be touched.
    pub exclude: Vec<String>,
}

impl Default for RgbConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            binary: None,
            config_dir: PathBuf::from(DEFAULT_STATE_DIR).join("openrgb"),
            baseline_profile: "quietpc-before".to_string(),
            timeout_secs: 25,
            kill_running: true,
            exclude: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PowerConfig {
    pub enabled: bool,
    pub cpu: bool,
    pub gpu: bool,
}

impl Default for PowerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            cpu: true,
            gpu: true,
        }
    }
}

// ---------------------------------------------------------------------------
// User-editable settings (persisted by the daemon, not part of the root config)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub channels: BTreeMap<String, ChannelSetting>,
    pub rgb_excluded: Vec<String>,
    pub power_cpu: bool,
    pub power_gpu: bool,
}

impl Settings {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(path)
            .with_context(|| format!("не удалось прочитать настройки {}", path.display()))?;
        let mut s: Settings = serde_json::from_str(&text)
            .with_context(|| format!("некорректный JSON в {}", path.display()))?;
        s.normalize();
        Ok(s)
    }

    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(self)?;
        fs::write(&tmp, text)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    fn normalize(&mut self) {
        for ch in self.channels.values_mut() {
            ch.max_pwm = ch.max_pwm.clamp(1, 255);
            ch.min_pwm = ch.min_pwm.map(|v| v.min(ch.max_pwm));
        }
        self.rgb_excluded.sort();
        self.rgb_excluded.dedup();
    }
}

impl Settings {
    /// Defaults are "enabled" for both power tweaks so a fresh install follows the
    /// main config.
    pub fn new() -> Self {
        Self::default()
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            channels: BTreeMap::new(),
            rgb_excluded: Vec::new(),
            power_cpu: true,
            power_gpu: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelSetting {
    pub role: FanRole,
    pub enabled: bool,
    pub min_pwm: Option<u8>,
    pub max_pwm: u8,
    pub preset: CurvePreset,
    pub temp: TempSource,
    /// How the fan is driven: PWM (4-pin) or DC voltage (3-pin).
    /// `Auto` keeps the mode the firmware configured at boot.
    pub mode: FanMode,
}

impl Default for ChannelSetting {
    fn default() -> Self {
        Self {
            role: FanRole::Case,
            enabled: true,
            min_pwm: None,
            max_pwm: 255,
            preset: CurvePreset::Silent,
            temp: TempSource::Auto,
            mode: FanMode::Auto,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FanRole {
    Cpu,
    Case,
    Gpu,
    Ignore,
}

impl FanRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Case => "case",
            Self::Gpu => "gpu",
            Self::Ignore => "ignore",
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::Cpu => Self::Case,
            Self::Case => Self::Gpu,
            Self::Gpu => Self::Ignore,
            Self::Ignore => Self::Cpu,
        }
    }
}

/// How the Super I/O drives a fan header.
///
/// 4-pin fans are controlled by a PWM signal (`pwmN_mode=1`), 3-pin fans by
/// changing the supply voltage (`pwmN_mode=0`). Not every channel exposes the
/// mode register: on NCT6793D only `pwm1` does, the others are always PWM.
///
/// `Auto` is the default and writes nothing, so the mode chosen by the BIOS is
/// preserved. Pick `Dc` only for a header with a 3-pin fan that ignores PWM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FanMode {
    #[default]
    Auto,
    Pwm,
    Dc,
}

impl FanMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "авто",
            Self::Pwm => "pwm",
            Self::Dc => "dc",
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::Auto => Self::Pwm,
            Self::Pwm => Self::Dc,
            Self::Dc => Self::Auto,
        }
    }

    /// Value to write to `pwmN_mode`; `None` means "leave firmware alone".
    pub fn sysfs_value(self) -> Option<u8> {
        match self {
            Self::Auto => None,
            Self::Pwm => Some(1),
            Self::Dc => Some(0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CurvePreset {
    Silent,
    Balanced,
    Performance,
}

impl CurvePreset {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Silent => "тихая",
            Self::Balanced => "баланс",
            Self::Performance => "производительность",
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::Silent => Self::Balanced,
            Self::Balanced => Self::Performance,
            Self::Performance => Self::Silent,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TempSource {
    Auto,
    Cpu,
    Gpu,
    Board,
}

impl TempSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "авто",
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
            Self::Board => "плата",
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::Auto => Self::Cpu,
            Self::Cpu => Self::Gpu,
            Self::Gpu => Self::Board,
            Self::Board => Self::Auto,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_documented_safety() {
        let cfg = Config::default();
        assert!(cfg.fans.cpu_min_pwm >= 20);
        assert!(cfg.fans.release_cpu_c > cfg.fans.emergency_cpu_c);
        assert!(cfg.fans.release_gpu_c > cfg.fans.emergency_gpu_c);
        assert!(cfg.fans.poll_interval_ms >= 500);
    }

    #[test]
    fn packaged_example_is_valid() {
        let text = include_str!("../packaging/config.toml.example");
        let cfg: Config = toml::from_str(text).expect("config.toml.example должен парситься");
        let cfg = cfg.sanitized();
        assert_eq!(
            cfg.daemon.socket_path,
            PathBuf::from("/run/quietpc/control.sock")
        );
        assert!(cfg.fans.cpu_min_pwm >= 20);
        assert!(cfg.rgb.enabled);
    }

    #[test]
    fn bad_values_are_clamped() {
        let mut cfg = Config::default();
        cfg.fans.cpu_min_pwm = 0;
        cfg.fans.ramp_step = 0;
        cfg.daemon.poll_interval_ms = 1;
        cfg.fans.release_cpu_c = 10.0;
        let cfg = cfg.sanitized();
        assert_eq!(cfg.fans.cpu_min_pwm, 20);
        assert_eq!(cfg.fans.ramp_step, 1);
        assert_eq!(cfg.daemon.poll_interval_ms, 500);
        assert!(cfg.fans.release_cpu_c >= cfg.fans.emergency_cpu_c);
    }

    #[test]
    fn settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut settings = Settings::default();
        settings.channels.insert(
            "it87:pwm1".into(),
            ChannelSetting {
                role: FanRole::Cpu,
                min_pwm: Some(80),
                ..ChannelSetting::default()
            },
        );
        settings.rgb_excluded.push("Keyboard".into());
        settings.save_atomic(&path).unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.channels.get("it87:pwm1").unwrap().role, FanRole::Cpu);
        assert_eq!(loaded.rgb_excluded, vec!["Keyboard".to_string()]);
    }
}
