use std::process::Command;

use crate::config::PowerConfig;
use crate::protocol::PowerSnapshot;
use crate::state::PowerBackup;
use crate::sysfs::Sysfs;

pub struct PowerManager {
    sysfs: Sysfs,
    config: PowerConfig,
    backup: Option<PowerBackup>,
    error: Option<String>,
}

impl PowerManager {
    pub fn new(sysfs: Sysfs, config: &PowerConfig, backup: Option<PowerBackup>) -> Self {
        Self {
            sysfs,
            config: config.clone(),
            backup,
            error: None,
        }
    }

    pub fn backup(&self) -> Option<&PowerBackup> {
        self.backup.as_ref()
    }

    pub fn set_backup(&mut self, backup: Option<PowerBackup>) {
        self.backup = backup;
    }

    pub fn apply(&mut self, settings_cpu: bool, settings_gpu: bool) {
        if !self.config.enabled {
            return;
        }
        if self.config.cpu && settings_cpu {
            if let Err(err) = self.apply_cpu() {
                self.error = Some(err);
            }
        }
        if self.config.gpu && settings_gpu {
            if let Err(err) = self.apply_gpu() {
                self.error = Some(err);
            }
        }
    }

    fn apply_cpu(&mut self) -> Result<(), String> {
        if ppd_available() {
            let current =
                ppd_profile().ok_or_else(|| "не удалось прочитать профиль PPD".to_string())?;
            if self.backup.is_none() {
                self.backup = Some(PowerBackup::default());
            }
            if let Some(backup) = &mut self.backup {
                if backup.ppd_profile.is_none() {
                    backup.ppd_profile = Some(current);
                }
            }
            set_ppd("power-saver")?;
            log::info!("PPD: профиль power-saver");
            return Ok(());
        }
        if service_active("tlp") || service_active("tuned") {
            return Err("TLP/tuned управляют CPU; шаг пропущен".into());
        }
        let governor = self
            .sysfs
            .read_optional_string("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor")
            .ok_or_else(|| "cpufreq недоступен".to_string())?;
        if self.backup.is_none() {
            self.backup = Some(PowerBackup::default());
        }
        if let Some(backup) = &mut self.backup {
            if backup.governor.is_none() {
                backup.governor = Some(governor);
            }
        }
        for cpu in cpu_indices(&self.sysfs) {
            let path = format!("/sys/devices/system/cpu/cpu{cpu}/cpufreq/scaling_governor");
            if self.sysfs.exists(&path) {
                self.sysfs
                    .write_string(&path, "powersave")
                    .map_err(|e| format!("{path}: {e}"))?;
            }
        }
        log::info!("CPU governor: powersave");
        Ok(())
    }

    fn apply_gpu(&mut self) -> Result<(), String> {
        let Some(path) = gpu_level_path(&self.sysfs) else {
            return Ok(());
        };
        let current = self
            .sysfs
            .read_string(&path)
            .map_err(|e| format!("{path}: {e}"))?;
        if current == "low" {
            return Ok(());
        }
        if self.backup.is_none() {
            self.backup = Some(PowerBackup::default());
        }
        if let Some(backup) = &mut self.backup {
            if backup.gpu_level.is_none() {
                backup.gpu_level = Some(current);
            }
        }
        self.sysfs
            .write_string(&path, "low")
            .map_err(|e| format!("{path}: {e}"))?;
        log::info!("GPU: power_dpm_force_performance_level=low");
        Ok(())
    }

    pub fn restore(&mut self) {
        let Some(backup) = self.backup.clone() else {
            return;
        };
        if let Some(profile) = backup.ppd_profile {
            if ppd_available() {
                if let Err(err) = set_ppd(&profile) {
                    self.error = Some(err);
                } else {
                    log::info!("PPD: восстановлен профиль {profile}");
                }
            }
        }
        if let Some(governor) = backup.governor {
            for cpu in cpu_indices(&self.sysfs) {
                let path = format!("/sys/devices/system/cpu/cpu{cpu}/cpufreq/scaling_governor");
                if self.sysfs.exists(&path) {
                    let _ = self.sysfs.write_string(&path, &governor);
                }
            }
        }
        if let Some(level) = backup.gpu_level {
            if let Some(path) = gpu_level_path(&self.sysfs) {
                if let Err(err) = self.sysfs.write_string(&path, &level) {
                    self.error = Some(err.to_string());
                }
            }
        }
        self.backup = None;
    }

    pub fn snapshot(&self, settings_cpu: bool, settings_gpu: bool) -> PowerSnapshot {
        PowerSnapshot {
            enabled: self.config.enabled,
            cpu_enabled: self.config.cpu && settings_cpu,
            gpu_enabled: self.config.gpu && settings_gpu,
            ppd_profile: ppd_profile(),
            governor: self
                .sysfs
                .read_optional_string("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor"),
            gpu_level: gpu_level_path(&self.sysfs)
                .and_then(|p| self.sysfs.read_optional_string(&p)),
            error: self.error.clone(),
        }
    }
}

fn ppd_available() -> bool {
    Command::new("powerprofilesctl")
        .arg("get")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn ppd_profile() -> Option<String> {
    let out = Command::new("powerprofilesctl").arg("get").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let value = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!value.is_empty()).then_some(value)
}

fn set_ppd(profile: &str) -> Result<(), String> {
    let out = Command::new("powerprofilesctl")
        .args(["set", profile])
        .output()
        .map_err(|e| format!("powerprofilesctl: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "powerprofilesctl set {profile}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

fn service_active(name: &str) -> bool {
    Command::new("systemctl")
        .args(["is-active", "--quiet", name])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn cpu_indices(sysfs: &Sysfs) -> Vec<u32> {
    let mut cpus: Vec<u32> = sysfs
        .read_dir_names("/sys/devices/system/cpu")
        .into_iter()
        .filter_map(|n| n.strip_prefix("cpu").and_then(|r| r.parse::<u32>().ok()))
        .collect();
    cpus.sort_unstable();
    if cpus.is_empty() {
        cpus.push(0);
    }
    cpus
}

fn gpu_level_path(sysfs: &Sysfs) -> Option<String> {
    let cards = sysfs.read_dir_names("/sys/class/drm");
    for card in cards {
        if !card.starts_with("card") || card.contains('-') {
            continue;
        }
        let path = format!("/sys/class/drm/{card}/device/power_dpm_force_performance_level");
        if sysfs.exists(&path) {
            return Some(path);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_amdgpu_performance_level_in_fake_sysfs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join("sys/class/drm/card0/device/power_dpm_force_performance_level");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "auto\n").unwrap();
        let sysfs = Sysfs::with_root(dir.path());
        assert_eq!(
            gpu_level_path(&sysfs).as_deref(),
            Some("/sys/class/drm/card0/device/power_dpm_force_performance_level")
        );
    }
}
