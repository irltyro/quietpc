use anyhow::{Context, Result, bail};
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use wait_timeout::ChildExt;

use crate::config::RgbConfig;

#[derive(Debug, Clone)]
pub struct Device {
    pub index: u32,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct DeviceResult {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Default)]
pub struct RgbReport {
    pub devices: Vec<DeviceResult>,
    pub error: Option<String>,
}

impl RgbReport {
    pub fn ok_count(&self) -> usize {
        self.devices.iter().filter(|d| d.ok).count()
    }

    pub fn summary(&self) -> String {
        if let Some(err) = &self.error {
            return err.clone();
        }
        format!(
            "выключено {}/{} устройств",
            self.ok_count(),
            self.devices.len()
        )
    }
}

pub struct OpenRgb {
    bin: Option<PathBuf>,
    config_dir: PathBuf,
    state_dir: PathBuf,
    timeout: Duration,
}

impl OpenRgb {
    pub fn new(config: &RgbConfig, state_dir: &Path) -> Self {
        let bin = find_binary(config.binary.as_deref());
        Self {
            bin,
            config_dir: config.config_dir.clone(),
            state_dir: state_dir.to_path_buf(),
            timeout: Duration::from_secs(config.timeout_secs),
        }
    }

    pub fn binary(&self) -> Option<&Path> {
        self.bin.as_deref()
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        fs::create_dir_all(&self.config_dir)
            .with_context(|| format!("создание {}", self.config_dir.display()))?;
        fs::create_dir_all(&self.state_dir)?;
        Ok(())
    }

    fn run(&self, args: &[&str]) -> Result<String> {
        let Some(bin) = &self.bin else {
            bail!("OpenRGB не найден; установите openrgb или укажите [rgb] binary в конфиге");
        };
        self.ensure_dirs()?;
        // Serialize our own CLI calls (daemon and `probe --rgb`) so two
        // processes never drive the same controller at once.
        let _lock = FileLock::acquire(&self.state_dir.join("openrgb.lock"))?;
        let mut child = Command::new(bin)
            .arg("--config")
            .arg(&self.config_dir)
            .arg("--noautoconnect")
            .arg("--loglevel")
            .arg("1")
            .args(args)
            .env("HOME", &self.state_dir)
            .env("XDG_CONFIG_HOME", self.state_dir.join("config"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("запуск {}", bin.display()))?;

        let status = child
            .wait_timeout(self.timeout)
            .with_context(|| format!("ожидание {}", bin.display()))?;
        let Some(status) = status else {
            let _ = child.kill();
            let _ = child.wait();
            bail!(
                "OpenRGB не ответил за {} секунд (команда: {:?})",
                self.timeout.as_secs(),
                args
            );
        };

        let mut stdout = String::new();
        if let Some(mut out) = child.stdout.take() {
            let _ = out.read_to_string(&mut stdout);
        }
        let mut stderr = String::new();
        if let Some(mut err) = child.stderr.take() {
            let _ = err.read_to_string(&mut stderr);
        }
        if !status.success() {
            let message = stderr.trim();
            let message = if message.is_empty() {
                stdout.trim()
            } else {
                message
            };
            bail!(
                "OpenRGB завершился с ошибкой {}: {}",
                status.code().unwrap_or(-1),
                message
            );
        }
        Ok(stdout)
    }

    pub fn list_devices(&self) -> Result<Vec<Device>> {
        let out = self.run(&["-l"])?;
        let mut devices = Vec::new();
        for line in out.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('[') {
                continue;
            }
            let Some((idx, name)) = line.split_once(':') else {
                continue;
            };
            let Ok(index) = idx.trim().parse::<u32>() else {
                continue;
            };
            let name = name.trim().to_string();
            if !name.is_empty() {
                devices.push(Device { index, name });
            }
        }
        Ok(devices)
    }

    pub fn save_profile(&self, name: &str) -> Result<()> {
        self.run(&["-sp", name])?;
        Ok(())
    }

    pub fn restore_profile(&self, name: &str) -> Result<()> {
        self.run(&["-p", name])?;
        Ok(())
    }

    pub fn apply_off(&self, excluded: &[String]) -> RgbReport {
        let mut report = RgbReport::default();
        let devices = match self.list_devices() {
            Ok(devices) => devices,
            Err(err) => {
                report.error = Some(err.to_string());
                return report;
            }
        };
        if devices.is_empty() {
            report.error = Some("OpenRGB не нашёл устройств".into());
            return report;
        }
        for device in devices {
            if is_excluded(&device.name, excluded) {
                report.devices.push(DeviceResult {
                    name: device.name,
                    ok: true,
                    detail: "исключено".into(),
                });
                continue;
            }
            let index = device.index.to_string();
            let attempts: [&[&str]; 3] = [
                &["-d", &index, "-m", "Off"],
                &["-d", &index, "-m", "Static", "-c", "000000"],
                &["-d", &index, "-c", "000000", "-b", "0"],
            ];
            let mut errors = Vec::new();
            let mut ok = false;
            let mut detail = String::new();
            for args in attempts {
                match self.run(args) {
                    Ok(_) => {
                        ok = true;
                        detail = "выключено".into();
                        break;
                    }
                    Err(err) => errors.push(err.to_string()),
                }
            }
            if !ok {
                detail = errors
                    .last()
                    .cloned()
                    .unwrap_or_else(|| "неизвестно".into());
            }
            report.devices.push(DeviceResult {
                name: device.name,
                ok,
                detail,
            });
        }
        if report.devices.iter().all(|d| !d.ok) {
            report.error = Some("не удалось выключить ни одно RGB-устройство".into());
        }
        report
    }
}

fn is_excluded(name: &str, excluded: &[String]) -> bool {
    let name = name.to_lowercase();
    excluded
        .iter()
        .any(|e| !e.is_empty() && name.contains(&e.to_lowercase()))
}

pub fn find_binary(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = configured {
        if path.is_file() {
            return Some(path.to_path_buf());
        }
    }
    let packaged = PathBuf::from("/usr/bin/openrgb");
    if packaged.is_file() {
        return Some(packaged);
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join("openrgb");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    // The desktop user may keep a self-built OpenRGB in ~/.local/bin.
    if let Ok(entries) = fs::read_dir("/home") {
        let mut homes: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        homes.sort();
        for home in homes {
            let candidate = home.join(".local/bin/openrgb");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Any running OpenRGB GUI/server can fight us for USB/HID access.
pub fn gui_or_server_running() -> Option<String> {
    let self_pid = std::process::id();
    let entries = fs::read_dir("/proc").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if pid == self_pid {
            continue;
        }
        let Ok(bytes) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        if bytes.is_empty() {
            continue;
        }
        let argv: Vec<String> = bytes
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).to_string())
            .collect();
        let Some(exe) = argv.first() else { continue };
        let base = Path::new(exe)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if !base.contains("openrgb") {
            continue;
        }
        // Ignore our own short-lived CLI probes: they finish before we take the lock.
        let looks_like_gui = argv
            .iter()
            .any(|a| a == "--gui" || a == "--startminimized" || a == "--server");
        let no_action = argv.iter().skip(1).all(|a| {
            a.starts_with("--config")
                || a.starts_with("--noautoconnect")
                || a.starts_with("--loglevel")
                || a == "1"
                || a == "-l"
        });
        if looks_like_gui || (no_action && argv.len() == 1) {
            return Some(format!("pid {} ({})", pid, argv.join(" ")));
        }
    }
    None
}

pub struct FileLock {
    _file: File,
}

impl FileLock {
    pub fn acquire(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path)
            .with_context(|| format!("открытие lock-файла {}", path.display()))?;
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            bail!("другая операция OpenRGB уже выполняется");
        }
        Ok(Self { _file: file })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_device_list() {
        let out = "\n0: BIGA-KB75\n1: JGINYUE B450M-TI/ARGB Internal USB Controller V2\n";
        let mut devices = Vec::new();
        for line in out.lines() {
            let line = line.trim();
            let Some((idx, name)) = line.split_once(':') else {
                continue;
            };
            let Ok(index) = idx.trim().parse::<u32>() else {
                continue;
            };
            devices.push(Device {
                index,
                name: name.trim().to_string(),
            });
        }
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[1].index, 1);
    }

    #[test]
    fn exclusion_is_substring_case_insensitive() {
        assert!(is_excluded("BIGA-KB75 Keyboard", &["keyboard".into()]));
        assert!(!is_excluded("JGINYUE ARGB", &["keyboard".into()]));
    }
}
