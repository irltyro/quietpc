use std::collections::{BTreeMap, HashSet};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::config::{CurvePreset, FanRole, FansConfig, Settings, TempSource};
use crate::state::FanOriginal;
use crate::sysfs::Sysfs;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Temps {
    pub cpu_c: Option<f32>,
    pub gpu_edge_c: Option<f32>,
    pub gpu_junction_c: Option<f32>,
    pub nvme_c: Option<f32>,
    pub board_c: Option<f32>,
}

impl Temps {
    pub fn gpu_c(&self) -> Option<f32> {
        self.gpu_junction_c.or(self.gpu_edge_c)
    }

    pub fn max_relevant(&self) -> Option<f32> {
        [self.cpu_c, self.gpu_c(), self.board_c, self.nvme_c]
            .into_iter()
            .flatten()
            .reduce(f32::max)
    }
}

#[derive(Debug, Clone)]
pub struct FanChannel {
    pub id: String,
    pub hwmon_name: String,
    pub hwmon_rel: String,
    pub pwm_index: u32,
    pub fan_index: Option<u32>,
    pub label: String,
    pub role: FanRole,
    pub enabled: bool,
    pub min_pwm: u8,
    pub max_pwm: u8,
    pub preset: CurvePreset,
    pub temp_source: TempSource,
    pub available: bool,
    pub released: bool,
    pub last_pwm: Option<u8>,
    pub last_temp: Option<f32>,
    pub last_target: Option<u8>,
    pub original_enable: Option<u8>,
    pub original_pwm: Option<u8>,
}

impl FanChannel {
    fn pwm_path(&self, suffix: &str) -> String {
        format!("{}/pwm{}{}", self.hwmon_rel, self.pwm_index, suffix)
    }

    fn fan_path(&self) -> Option<String> {
        self.fan_index
            .map(|idx| format!("{}/fan{}_input", self.hwmon_rel, idx))
    }

    pub fn is_gpu(&self) -> bool {
        self.role == FanRole::Gpu || self.hwmon_name == "amdgpu"
    }
}

pub struct FanManager {
    sysfs: Sysfs,
    config: FansConfig,
    settings: Settings,
    channels: Vec<FanChannel>,
    loaded_modules: Vec<String>,
    critical_ticks: u8,
    emergency: bool,
    last_error: Option<String>,
}

impl FanManager {
    pub fn new(sysfs: Sysfs, config: &FansConfig, settings: &Settings, allow_probe: bool) -> Self {
        let mut manager = Self {
            sysfs,
            config: config.clone(),
            settings: settings.clone(),
            channels: Vec::new(),
            loaded_modules: Vec::new(),
            critical_ticks: 0,
            emergency: false,
            last_error: None,
        };
        manager.rediscover();
        if allow_probe && manager.needs_module_probe() {
            manager.probe_modules();
        }
        manager
    }

    pub fn channels(&self) -> &[FanChannel] {
        &self.channels
    }

    /// True when only GPU channels (or nothing) were found. On desktops this
    /// usually means the Super I/O driver is missing, so loading it87/nct6775
    /// is still worth a try even though amdgpu already provides a PWM channel.
    pub fn needs_module_probe(&self) -> bool {
        !self
            .channels
            .iter()
            .any(|channel| channel.hwmon_name != "amdgpu")
    }

    pub fn loaded_modules(&self) -> &[String] {
        &self.loaded_modules
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn set_settings(&mut self, settings: Settings) {
        self.settings = settings;
        self.rediscover();
    }

    pub fn rediscover(&mut self) {
        let old: BTreeMap<String, FanChannel> = self
            .channels
            .iter()
            .map(|c| (c.id.clone(), c.clone()))
            .collect();
        let mut channels = discover_channels(&self.sysfs, &self.config, &self.settings);
        for channel in &mut channels {
            if let Some(prev) = old.get(&channel.id) {
                channel.original_enable = prev.original_enable;
                channel.original_pwm = prev.original_pwm;
                channel.released = prev.released;
                channel.last_pwm = prev.last_pwm;
                channel.last_temp = prev.last_temp;
                channel.last_target = prev.last_target;
            }
        }
        self.channels = channels;
        if self.channels.is_empty() {
            self.last_error = Some("каналы вентиляторов не найдены".to_string());
        } else {
            self.last_error = None;
        }
    }

    pub fn probe_modules(&mut self) {
        if !self.config.probe_modules {
            return;
        }
        if unsafe { libc::geteuid() } != 0 {
            self.last_error = Some(
                "для загрузки модулей нужен root; запустите quietpc probe --load через sudo".into(),
            );
            return;
        }
        for spec in &self.config.modules {
            let mut parts = spec.split_whitespace();
            let Some(module) = parts.next() else { continue };
            let args: Vec<&str> = parts.collect();
            let output = Command::new("modprobe").arg(module).args(&args).output();
            match output {
                Ok(out) if out.status.success() => {
                    let label = format!("{} {}", module, args.join(" "));
                    log::info!("загружен модуль {label}");
                    self.loaded_modules.push(label.trim().to_string());
                }
                Ok(out) => {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    log::debug!("modprobe {spec}: {stderr}");
                }
                Err(err) => {
                    self.last_error = Some(format!("modprobe {module}: {err}"));
                    log::warn!("modprobe {module}: {err}");
                }
            }
        }
        self.rediscover();
        if self.channels.is_empty() {
            self.last_error =
                Some("модули загружены, но PWM-каналы не появились; задайте кривую в BIOS".into());
        }
    }

    pub fn read_temps(&self) -> Temps {
        read_temps(&self.sysfs)
    }

    pub fn seed_originals(&mut self, originals: &BTreeMap<String, FanOriginal>) {
        for channel in &mut self.channels {
            if let Some(orig) = originals.get(&channel.id) {
                channel.original_enable = Some(orig.enable);
                channel.original_pwm = orig.pwm;
            }
        }
    }

    pub fn originals(&self) -> BTreeMap<String, FanOriginal> {
        self.channels
            .iter()
            .filter_map(|c| {
                c.original_enable.map(|enable| {
                    (
                        c.id.clone(),
                        FanOriginal {
                            enable,
                            pwm: c.original_pwm,
                        },
                    )
                })
            })
            .collect()
    }

    fn capture_originals(&mut self) {
        for channel in &mut self.channels {
            if !channel.enabled || channel.role == FanRole::Ignore {
                continue;
            }
            if channel.original_enable.is_some() {
                continue;
            }
            match self.sysfs.read_u32(&channel.pwm_path("_enable")) {
                Ok(enable) => {
                    channel.original_enable = Some(enable.min(255) as u8);
                    channel.original_pwm = self
                        .sysfs
                        .read_u32(&channel.pwm_path(""))
                        .ok()
                        .map(|v| v.min(255) as u8);
                }
                Err(err) => {
                    channel.available = false;
                    self.last_error = Some(format!("{}: {err}", channel.id));
                }
            }
        }
    }

    /// Claim the fans and apply the quiet curve once. Returns the originals to persist.
    pub fn activate(&mut self, temps: &Temps) -> BTreeMap<String, FanOriginal> {
        self.emergency = false;
        self.critical_ticks = 0;
        for channel in &mut self.channels {
            channel.released = false;
            channel.last_pwm = None;
            channel.last_target = None;
            channel.last_temp = None;
        }
        self.capture_originals();
        self.apply(temps);
        self.originals()
    }

    pub fn apply(&mut self, temps: &Temps) {
        if self.emergency {
            return;
        }

        let cpu_hot = temps
            .cpu_c
            .map(|t| t >= self.config.emergency_cpu_c)
            .unwrap_or(false);
        let gpu_hot = temps
            .gpu_c()
            .map(|t| t >= self.config.emergency_gpu_c)
            .unwrap_or(false);
        let cpu_release = temps
            .cpu_c
            .map(|t| t >= self.config.release_cpu_c)
            .unwrap_or(false);
        let gpu_release = temps
            .gpu_c()
            .map(|t| t >= self.config.release_gpu_c)
            .unwrap_or(false);

        if cpu_hot || gpu_hot {
            for channel in &mut self.channels {
                if channel.enabled && channel.role != FanRole::Ignore && !channel.released {
                    if let Err(err) =
                        write_pwm(&self.sysfs, channel, 255, self.config.allow_gpu_zero)
                    {
                        self.last_error = Some(err);
                    }
                }
            }
        }

        if cpu_release || gpu_release {
            self.critical_ticks = self.critical_ticks.saturating_add(1);
            if self.critical_ticks >= 2 {
                self.release_all("аварийная температура");
                return;
            }
        } else {
            self.critical_ticks = 0;
        }

        if cpu_hot || gpu_hot {
            return;
        }

        for channel in &mut self.channels {
            if !channel.enabled || channel.role == FanRole::Ignore || channel.released {
                continue;
            }
            let Some(temp) = channel_temp(channel, temps) else {
                continue;
            };
            let prev_temp = channel.last_temp;
            let base = target_pwm(
                channel.role,
                channel.preset,
                temp,
                channel.min_pwm,
                channel.max_pwm,
                self.config.allow_gpu_zero,
            );
            let target = ramp(
                channel.last_pwm,
                base,
                self.config.ramp_step,
                self.config.hysteresis_c,
                prev_temp,
                temp,
            );
            channel.last_temp = Some(temp);
            if let Err(err) = write_pwm(&self.sysfs, channel, target, self.config.allow_gpu_zero) {
                self.last_error = Some(err);
            }
        }
    }
}

fn write_pwm(
    sysfs: &Sysfs,
    channel: &mut FanChannel,
    target: u8,
    allow_gpu_zero: bool,
) -> Result<(), String> {
    let mut target = target.min(channel.max_pwm);
    if channel.role == FanRole::Cpu {
        target = target.max(channel.min_pwm.max(20));
    } else if !(channel.role == FanRole::Gpu && target == 0 && allow_gpu_zero) {
        target = target.max(channel.min_pwm);
    }
    let enable_path = channel.pwm_path("_enable");
    let pwm_path = channel.pwm_path("");

    match sysfs.read_u32(&enable_path) {
        Ok(enable) => {
            if enable != 1 {
                if let Err(err) = sysfs.write_string(&enable_path, "1") {
                    channel.available = false;
                    log::warn!("{}: не удалось включить ручной режим: {err}", channel.id);
                    return Err(format!("{}: {err}", channel.id));
                }
            }
        }
        Err(_) => {
            channel.available = false;
            return Err(format!("{}: pwm_enable недоступен", channel.id));
        }
    }

    if let Ok(current) = sysfs.read_u32(&pwm_path) {
        if current.min(255) as u8 == target {
            channel.last_pwm = Some(target);
            channel.last_target = Some(target);
            return Ok(());
        }
    }

    if let Err(err) = sysfs.write_u32(&pwm_path, target as u32) {
        channel.available = false;
        log::warn!("{}: не удалось записать PWM {target}: {err}", channel.id);
        return Err(format!("{}: {err}", channel.id));
    }
    if channel.last_pwm != Some(target) {
        log::info!(
            "{}: PWM {}% (temp {:.1}°C)",
            channel.id,
            (target as f32 / 2.55).round(),
            channel.last_temp.unwrap_or(0.0)
        );
    }
    channel.last_pwm = Some(target);
    channel.last_target = Some(target);
    Ok(())
}

impl FanManager {
    fn release_all(&mut self, reason: &str) {
        log::warn!("аварийный сброс вентиляторов в авторежим: {reason}");
        for channel in &mut self.channels {
            if channel.released {
                continue;
            }
            let enable = channel.original_enable.unwrap_or(2);
            let path = channel.pwm_path("_enable");
            if let Err(err) = self.sysfs.write_string(&path, &enable.to_string()) {
                log::warn!(
                    "{}: не удалось вернуть pwm_enable={enable}: {err}",
                    channel.id
                );
            }
            channel.released = true;
            channel.last_pwm = None;
        }
        self.emergency = true;
        self.last_error = Some(format!("аварийный режим: {reason}"));
    }

    pub fn restore_all(&mut self) {
        for channel in &mut self.channels {
            let Some(enable) = channel.original_enable else {
                continue;
            };
            // Restore the duty cycle while the channel is still in manual mode,
            // then hand it back to its original mode. Writing PWM after
            // switching to firmware control is rejected by some drivers.
            if let Some(pwm) = channel.original_pwm {
                if let Err(err) = self.sysfs.write_u32(&channel.pwm_path(""), pwm as u32) {
                    log::warn!("{}: восстановление pwm: {err}", channel.id);
                }
            }
            let enable_path = channel.pwm_path("_enable");
            if let Err(err) = self.sysfs.write_string(&enable_path, &enable.to_string()) {
                log::warn!("{}: восстановление pwm_enable: {err}", channel.id);
            }
            channel.original_enable = None;
            channel.original_pwm = None;
            channel.last_pwm = None;
            channel.last_target = None;
            channel.released = false;
        }
        self.emergency = false;
        self.critical_ticks = 0;
    }

    /// Temporarily spin one channel up to 100 % so the user can identify it.
    pub fn test_channel(&mut self, id: &str, seconds: u64) -> Result<(), String> {
        let Some(pos) = self.channels.iter().position(|c| c.id == id) else {
            return Err(format!("канал {id} не найден"));
        };
        {
            let channel = &mut self.channels[pos];
            Self::capture_one(&self.sysfs, channel)?;
            let enable_path = channel.pwm_path("_enable");
            self.sysfs
                .write_string(&enable_path, "1")
                .map_err(|e| e.to_string())?;
            self.sysfs
                .write_u32(&channel.pwm_path(""), 255)
                .map_err(|e| e.to_string())?;
        }
        std::thread::sleep(std::time::Duration::from_secs(seconds.clamp(1, 10)));
        let channel = &mut self.channels[pos];
        if let Some(enable) = channel.original_enable {
            let _ = self
                .sysfs
                .write_string(&channel.pwm_path("_enable"), &enable.to_string());
            if enable == 1 {
                if let Some(pwm) = channel.original_pwm {
                    let _ = self.sysfs.write_u32(&channel.pwm_path(""), pwm as u32);
                }
            }
        }
        Ok(())
    }

    fn capture_one(sysfs: &Sysfs, channel: &mut FanChannel) -> Result<(), String> {
        if channel.original_enable.is_some() {
            return Ok(());
        }
        let enable = sysfs
            .read_u32(&channel.pwm_path("_enable"))
            .map_err(|e| e.to_string())?;
        let pwm = sysfs
            .read_u32(&channel.pwm_path(""))
            .ok()
            .map(|v| v.min(255) as u8);
        channel.original_enable = Some(enable.min(255) as u8);
        channel.original_pwm = pwm;
        Ok(())
    }

    pub fn snapshot(&self, temps: &Temps) -> Vec<crate::protocol::ChannelSnapshot> {
        self.channels
            .iter()
            .map(|c| {
                let rpm = c.fan_path().and_then(|p| self.sysfs.read_optional_u32(&p));
                let pwm = self
                    .sysfs
                    .read_optional_u32(&c.pwm_path(""))
                    .map(|v| v.min(255) as u8);
                crate::protocol::ChannelSnapshot {
                    id: c.id.clone(),
                    hwmon: c.hwmon_name.clone(),
                    pwm_index: c.pwm_index,
                    label: c.label.clone(),
                    role: c.role.as_str().to_string(),
                    enabled: c.enabled,
                    min_pwm: c.min_pwm,
                    max_pwm: c.max_pwm,
                    preset: c.preset.as_str().to_string(),
                    temp_source: c.temp_source.as_str().to_string(),
                    rpm,
                    pwm,
                    target_pwm: c.last_target,
                    temp_c: channel_temp(c, temps).or(c.last_temp),
                    available: c.available,
                    released: c.released,
                    original_enable: c.original_enable,
                    original_pwm: c.original_pwm,
                }
            })
            .collect()
    }
}

fn discover_channels(sysfs: &Sysfs, config: &FansConfig, settings: &Settings) -> Vec<FanChannel> {
    let mut channels = Vec::new();
    let mut cpu_assigned = false;
    let mut used_ids = HashSet::new();

    for hwmon in sysfs.hwmon_paths() {
        let Some(dir_name) = hwmon.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let rel = format!("/sys/class/hwmon/{dir_name}");
        let name = sysfs
            .read_optional_string(&format!("{rel}/name"))
            .unwrap_or_else(|| dir_name.to_string());
        let pwm_indices = sysfs.indices_with_prefix(&hwmon, "pwm");
        for idx in pwm_indices {
            if !sysfs.exists(&format!("{rel}/pwm{idx}_enable")) {
                continue;
            }
            let fan_idx = if sysfs.exists(&format!("{rel}/fan{idx}_input")) {
                Some(idx)
            } else {
                None
            };
            let base_id = format!("{}:pwm{}", name, idx);
            let mut id = base_id.clone();
            let mut n = 2;
            while used_ids.contains(&id) {
                id = format!("{base_id}#{n}");
                n += 1;
            }
            used_ids.insert(id.clone());

            let configured = settings.channels.get(&id);
            let default_role = if name == "amdgpu" {
                FanRole::Gpu
            } else if !cpu_assigned {
                cpu_assigned = true;
                FanRole::Cpu
            } else {
                FanRole::Case
            };
            let role = configured.map(|c| c.role).unwrap_or(default_role);
            let min_pwm = configured.and_then(|c| c.min_pwm).unwrap_or(match role {
                FanRole::Cpu => config.cpu_min_pwm,
                FanRole::Gpu => config.gpu_min_pwm,
                FanRole::Case => config.case_min_pwm,
                FanRole::Ignore => 0,
            });
            let enabled = configured
                .map(|c| c.enabled)
                .unwrap_or(fan_idx.is_some() && role != FanRole::Ignore);
            let label = sysfs
                .read_optional_string(&format!("{rel}/pwm{idx}_label"))
                .or_else(|| {
                    fan_idx.and_then(|f| sysfs.read_optional_string(&format!("{rel}/fan{f}_label")))
                })
                .unwrap_or_else(|| format!("{name} / pwm{idx}"));

            channels.push(FanChannel {
                id,
                hwmon_name: name.clone(),
                hwmon_rel: rel.clone(),
                pwm_index: idx,
                fan_index: fan_idx,
                label,
                role,
                enabled: enabled && role != FanRole::Ignore,
                min_pwm,
                max_pwm: configured.map(|c| c.max_pwm).unwrap_or(255).clamp(1, 255),
                preset: configured.map(|c| c.preset).unwrap_or(CurvePreset::Silent),
                temp_source: configured.map(|c| c.temp).unwrap_or(TempSource::Auto),
                available: true,
                released: false,
                last_pwm: None,
                last_temp: None,
                last_target: None,
                original_enable: None,
                original_pwm: None,
            });
        }
    }
    apply_cpu_heuristic(sysfs, &mut channels, config, settings);
    channels
}

/// Pick the CPU fan when it is not the first PWM channel.
///
/// Cheap boards (and cable routing) often put the CPU cooler on `pwm2` while
/// `pwm1` has no fan attached. Assigning CPU to `pwm1` would then run the real
/// CPU fan on the case curve and leave the CPU without a dedicated response.
/// If exactly one non-GPU channel reports RPM at discovery, that channel is
/// almost certainly the CPU fan. An explicit user role always wins.
fn apply_cpu_heuristic(
    sysfs: &Sysfs,
    channels: &mut [FanChannel],
    config: &FansConfig,
    settings: &Settings,
) {
    if settings
        .channels
        .values()
        .any(|setting| setting.role == FanRole::Cpu)
    {
        return;
    }
    let candidates: Vec<usize> = channels
        .iter()
        .enumerate()
        .filter(|(_, channel)| {
            channel.hwmon_name != "amdgpu" && !settings.channels.contains_key(&channel.id)
        })
        .map(|(index, _)| index)
        .collect();
    if candidates.len() < 2 {
        return;
    }

    let by_label = candidates
        .iter()
        .copied()
        .find(|&index| channels[index].label.to_lowercase().contains("cpu"));
    let mut spinning = Vec::new();
    for &index in &candidates {
        let Some(fan) = channels[index].fan_index else {
            continue;
        };
        let rpm = sysfs
            .read_optional_u32(&format!("{}/fan{}_input", channels[index].hwmon_rel, fan))
            .unwrap_or(0);
        if rpm > 0 {
            spinning.push(index);
        }
    }
    let pick = by_label.or_else(|| (spinning.len() == 1).then(|| spinning[0]));
    let Some(pick) = pick else { return };

    for &index in &candidates {
        if index == pick {
            if channels[index].role != FanRole::Cpu {
                log::info!(
                    "канал {} назначен CPU: только он вращается (или есть метка CPU)",
                    channels[index].id
                );
                channels[index].role = FanRole::Cpu;
                channels[index].min_pwm = config.cpu_min_pwm;
            }
        } else if channels[index].role == FanRole::Cpu {
            channels[index].role = FanRole::Case;
            channels[index].min_pwm = config.case_min_pwm;
        }
    }
}

pub fn read_temps(sysfs: &Sysfs) -> Temps {
    let mut temps = Temps::default();
    let mut board = Vec::new();
    for hwmon in sysfs.hwmon_paths() {
        let Some(dir_name) = hwmon.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let rel = format!("/sys/class/hwmon/{dir_name}");
        let name = sysfs
            .read_optional_string(&format!("{rel}/name"))
            .unwrap_or_default();
        let first = sysfs.read_millidegrees(&format!("{rel}/temp1_input"));
        match name.as_str() {
            "k10temp" | "coretemp" | "zenpower" | "cpu_thermal" => {
                if temps.cpu_c.is_none() {
                    temps.cpu_c = first;
                }
            }
            "amdgpu" => {
                temps.gpu_edge_c = first;
                temps.gpu_junction_c = sysfs.read_millidegrees(&format!("{rel}/temp2_input"));
            }
            "nvme" => {
                if temps.nvme_c.is_none() {
                    temps.nvme_c = first;
                }
            }
            _ => {
                if let Some(t) = board_temperature(sysfs, &rel) {
                    board.push(t);
                }
            }
        }
    }
    temps.board_c = board.into_iter().reduce(f32::max);
    if temps.cpu_c.is_none() {
        temps.cpu_c = temps.board_c;
    }
    temps
}

/// Pick a trustworthy motherboard temperature.
///
/// NCT/IT87 chips expose many `tempN_input` files, including unconnected
/// `AUXTIN*`/`TSI*`/`SMBUS*` channels that can read 110 °C or millions of
/// degrees. Taking the maximum of every sensor (as an early version did) made
/// case fans jump to 100 % on an idle machine. Prefer the labelled system
/// sensor, then the first plausible non-AUXTIN channel.
fn board_temperature(sysfs: &Sysfs, rel: &str) -> Option<f32> {
    let mut fallback = None;
    for idx in 1..=32 {
        let Some(t) = sysfs.read_millidegrees(&format!("{rel}/temp{idx}_input")) else {
            continue;
        };
        if !(t > 0.0 && t < 150.0) {
            continue;
        }
        let label = sysfs
            .read_optional_string(&format!("{rel}/temp{idx}_label"))
            .unwrap_or_default()
            .to_uppercase();
        if ["SYSTIN", "SYSTEM", "MOTHERBOARD", "MAINBOARD"]
            .iter()
            .any(|needle| label.contains(needle))
        {
            return Some(t);
        }
        if fallback.is_none()
            && !["AUXTIN", "TSI", "PCH", "SMBUS"]
                .iter()
                .any(|needle| label.contains(needle))
        {
            fallback = Some(t);
        }
    }
    fallback
}

pub fn channel_temp(channel: &FanChannel, temps: &Temps) -> Option<f32> {
    let fallback = match channel.role {
        FanRole::Cpu => temps.cpu_c.or(temps.board_c),
        FanRole::Gpu => temps.gpu_c().or(temps.board_c),
        FanRole::Case => [temps.cpu_c, temps.gpu_c(), temps.board_c]
            .into_iter()
            .flatten()
            .reduce(f32::max),
        FanRole::Ignore => None,
    };
    match channel.temp_source {
        TempSource::Auto => fallback,
        TempSource::Cpu => temps.cpu_c.or(fallback),
        TempSource::Gpu => temps.gpu_c().or(fallback),
        TempSource::Board => temps.board_c.or(fallback),
    }
}

pub fn target_pwm(
    role: FanRole,
    preset: CurvePreset,
    temp_c: f32,
    min_pwm: u8,
    max_pwm: u8,
    allow_gpu_zero: bool,
) -> u8 {
    let points: &[(f32, u8)] = match (role, preset) {
        (FanRole::Cpu, CurvePreset::Silent) => &[(55.0, 30), (65.0, 45), (75.0, 70), (85.0, 100)],
        (FanRole::Cpu, CurvePreset::Balanced) => &[(50.0, 35), (65.0, 55), (75.0, 80), (85.0, 100)],
        (FanRole::Cpu, CurvePreset::Performance) => {
            &[(45.0, 45), (60.0, 70), (72.0, 90), (82.0, 100)]
        }
        (FanRole::Case, CurvePreset::Silent) => &[(55.0, 25), (65.0, 40), (78.0, 70), (88.0, 100)],
        (FanRole::Case, CurvePreset::Balanced) => {
            &[(50.0, 30), (65.0, 50), (78.0, 80), (88.0, 100)]
        }
        (FanRole::Case, CurvePreset::Performance) => {
            &[(45.0, 40), (60.0, 65), (75.0, 85), (85.0, 100)]
        }
        (FanRole::Gpu, CurvePreset::Silent) => {
            &[(45.0, 0), (55.0, 30), (70.0, 50), (80.0, 80), (88.0, 100)]
        }
        (FanRole::Gpu, CurvePreset::Balanced) => {
            &[(45.0, 0), (55.0, 35), (70.0, 60), (80.0, 90), (88.0, 100)]
        }
        (FanRole::Gpu, CurvePreset::Performance) => {
            &[(45.0, 10), (55.0, 45), (70.0, 75), (82.0, 95), (88.0, 100)]
        }
        (FanRole::Ignore, _) => return 0,
    };

    if role == FanRole::Gpu && allow_gpu_zero && temp_c <= 45.0 {
        return 0;
    }

    // Curves are authored in percent; convert to the 0..255 PWM scale.
    let pct = interpolate(points, temp_c) as f32;
    let pwm = (pct * 255.0 / 100.0).floor().clamp(0.0, 255.0) as u8;
    pwm.max(min_pwm).min(max_pwm)
}

/// Linear interpolation over (temperature, percent) points.
pub fn interpolate(points: &[(f32, u8)], temp: f32) -> u8 {
    if points.is_empty() {
        return 0;
    }
    if temp <= points[0].0 {
        return points[0].1;
    }
    for pair in points.windows(2) {
        let (t0, v0) = pair[0];
        let (t1, v1) = pair[1];
        if temp <= t1 {
            let ratio = (temp - t0) / (t1 - t0).max(f32::EPSILON);
            return (v0 as f32 + (v1 as f32 - v0 as f32) * ratio)
                .round()
                .clamp(0.0, 100.0) as u8;
        }
    }
    points.last().map(|p| p.1).unwrap_or(0)
}

pub fn ramp(
    last: Option<u8>,
    target: u8,
    step: u8,
    hysteresis_c: f32,
    last_temp: Option<f32>,
    temp: f32,
) -> u8 {
    let Some(last) = last else {
        return target;
    };
    if target > last {
        return last.saturating_add(step.max(1)).min(target);
    }
    if target < last {
        // Do not hunt around the setpoint: wait until the temperature has
        // clearly fallen before lowering the fan.
        if let Some(prev_temp) = last_temp {
            if temp > prev_temp - hysteresis_c {
                return last;
            }
        }
        return last.saturating_sub(step.max(1)).max(target);
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolation_is_monotonic() {
        let points = [(50.0, 30), (70.0, 60), (90.0, 100)];
        assert_eq!(interpolate(&points, 40.0), 30);
        assert_eq!(interpolate(&points, 70.0), 60);
        assert_eq!(interpolate(&points, 90.0), 100);
        assert!(interpolate(&points, 80.0) > interpolate(&points, 60.0));
    }

    #[test]
    fn cpu_never_below_floor() {
        let pwm = target_pwm(FanRole::Cpu, CurvePreset::Silent, 20.0, 76, 255, true);
        assert_eq!(pwm, 76);
        let pwm = target_pwm(FanRole::Cpu, CurvePreset::Silent, 100.0, 76, 255, true);
        assert_eq!(pwm, 255);
    }

    #[test]
    fn gpu_zero_only_at_low_temp() {
        assert_eq!(
            target_pwm(FanRole::Gpu, CurvePreset::Silent, 40.0, 51, 255, true),
            0
        );
        assert_eq!(
            target_pwm(FanRole::Gpu, CurvePreset::Silent, 40.0, 51, 255, false),
            51
        );
        assert!(target_pwm(FanRole::Gpu, CurvePreset::Silent, 85.0, 51, 255, true) >= 200);
    }

    #[test]
    fn ramp_respects_step_and_hysteresis() {
        assert_eq!(ramp(None, 100, 16, 3.0, None, 50.0), 100);
        assert_eq!(ramp(Some(100), 200, 16, 3.0, Some(70.0), 75.0), 116);
        assert_eq!(ramp(Some(116), 100, 16, 3.0, Some(70.0), 69.0), 116);
        assert_eq!(ramp(Some(116), 100, 16, 3.0, Some(70.0), 67.0), 100);
    }
}
