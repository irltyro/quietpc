use serde::{Deserialize, Serialize};

use crate::config::{FanMode, Settings};
use crate::hardware::Temps;
use crate::state::FanOriginal;

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Ping,
    Status,
    On,
    Off,
    Toggle,
    Probe,
    SetSettings {
        settings: Settings,
    },
    TestFan {
        id: String,
        /// Duty cycle to test with, 0..=255. Defaults to full speed.
        #[serde(default)]
        duty: Option<u8>,
        /// Mode to test with. Defaults to the channel's configured mode.
        #[serde(default)]
        mode: Option<FanMode>,
        #[serde(default)]
        seconds: Option<u64>,
    },
    SaveRgbBaseline,
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub version: u32,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    pub fn ok<T: Serialize>(data: T) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            ok: true,
            data: serde_json::to_value(data).ok(),
            error: None,
        }
    }

    pub fn empty() -> Self {
        Self {
            version: PROTOCOL_VERSION,
            ok: true,
            data: None,
            error: None,
        }
    }

    pub fn err(message: impl Into<String>) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            ok: false,
            data: None,
            error: Some(message.into()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub version: u32,
    pub active: bool,
    pub phase: String,
    pub uptime_secs: u64,
    pub temps: Temps,
    pub channels: Vec<ChannelSnapshot>,
    pub rgb: RgbSnapshot,
    pub power: PowerSnapshot,
    pub settings: Settings,
    pub logs: Vec<LogEntry>,
    pub last_error: Option<String>,
    pub socket_path: String,
    pub config_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelSnapshot {
    pub id: String,
    pub hwmon: String,
    pub pwm_index: u32,
    pub label: String,
    pub role: String,
    pub enabled: bool,
    pub min_pwm: u8,
    pub max_pwm: u8,
    pub preset: String,
    pub temp_source: String,
    pub rpm: Option<u32>,
    pub pwm: Option<u8>,
    pub target_pwm: Option<u8>,
    pub temp_c: Option<f32>,
    pub available: bool,
    pub released: bool,
    /// Configured control mode: "авто", "pwm" or "dc".
    pub mode: String,
    /// Live `pwmN_mode` value (0 = DC, 1 = PWM), if the channel exposes it.
    pub mode_value: Option<u8>,
    pub original_enable: Option<u8>,
    pub original_pwm: Option<u8>,
    pub original_mode: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RgbSnapshot {
    pub enabled: bool,
    pub devices: Vec<String>,
    pub excluded: Vec<String>,
    pub off_applied: bool,
    pub baseline_saved: bool,
    pub pending: bool,
    pub error: Option<String>,
    pub last_action: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PowerSnapshot {
    pub enabled: bool,
    pub cpu_enabled: bool,
    pub gpu_enabled: bool,
    pub ppd_profile: Option<String>,
    pub governor: Option<String>,
    pub gpu_level: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub time: String,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusData {
    pub snapshot: Snapshot,
    pub fan_originals: Vec<(String, FanOriginal)>,
}
