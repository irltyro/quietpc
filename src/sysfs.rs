use anyhow::{Context, Result};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Thin abstraction over the /sys filesystem.
///
/// Tests pass a temporary directory as `root`, so the whole hardware layer can
/// be exercised without touching the real machine.
#[derive(Debug, Clone)]
pub struct Sysfs {
    root: PathBuf,
}

impl Default for Sysfs {
    fn default() -> Self {
        Self::new()
    }
}

impl Sysfs {
    pub fn new() -> Self {
        Self {
            root: PathBuf::from("/"),
        }
    }

    pub fn with_root(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn resolve(&self, path: &str) -> PathBuf {
        if self.root == Path::new("/") {
            PathBuf::from(path)
        } else {
            self.root.join(path.trim_start_matches('/'))
        }
    }

    pub fn exists(&self, path: &str) -> bool {
        self.resolve(path).exists()
    }

    pub fn read_string(&self, path: &str) -> Result<String> {
        let full = self.resolve(path);
        fs::read_to_string(&full)
            .map(|s| s.trim().to_string())
            .with_context(|| format!("чтение {}", full.display()))
    }

    pub fn read_optional_string(&self, path: &str) -> Option<String> {
        self.read_string(path).ok().filter(|s| !s.is_empty())
    }

    pub fn read_u32(&self, path: &str) -> Result<u32> {
        let raw = self.read_string(path)?;
        raw.parse::<u32>()
            .with_context(|| format!("{}: ожидалось число, получено {:?}", path, raw))
    }

    pub fn read_optional_u32(&self, path: &str) -> Option<u32> {
        self.read_u32(path).ok()
    }

    pub fn read_optional_i32(&self, path: &str) -> Option<i32> {
        self.read_string(path).ok()?.parse::<i32>().ok()
    }

    pub fn read_millidegrees(&self, path: &str) -> Option<f32> {
        self.read_optional_i32(path).map(|v| v as f32 / 1000.0)
    }

    pub fn write_string(&self, path: &str, value: &str) -> Result<()> {
        let full = self.resolve(path);
        let mut options = fs::OpenOptions::new();
        options.write(true);
        // Regular files used by tests must be truncated; real sysfs attributes
        // ignore the flag, so only enable it for a fake root.
        if self.root != Path::new("/") {
            options.truncate(true);
        }
        let mut file = options
            .open(&full)
            .with_context(|| format!("открытие на запись {}", full.display()))?;
        file.write_all(value.as_bytes())
            .with_context(|| format!("запись {:?} в {}", value, full.display()))?;
        file.flush().ok();
        Ok(())
    }

    pub fn write_u32(&self, path: &str, value: u32) -> Result<()> {
        self.write_string(path, &value.to_string())
    }

    pub fn read_dir_names(&self, path: &str) -> Vec<String> {
        let full = self.resolve(path);
        let Ok(entries) = fs::read_dir(&full) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        names.sort();
        names
    }

    /// Returns ["/sys/class/hwmon/hwmon0", ...] sorted numerically.
    pub fn hwmon_paths(&self) -> Vec<PathBuf> {
        let dir = self.resolve("/sys/class/hwmon");
        let Ok(entries) = fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        paths.sort_by_key(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_prefix("hwmon"))
                .and_then(|n| n.parse::<u32>().ok())
                .unwrap_or(u32::MAX)
        });
        paths
    }

    /// Read a JSON-ish list of number-suffixed files, e.g. pwm1, pwm2 ...
    pub fn indices_with_prefix(&self, dir: &Path, prefix: &str) -> Vec<u32> {
        let Ok(entries) = fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut indices: Vec<u32> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let rest = name.strip_prefix(prefix)?;
                if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_digit()) {
                    return None;
                }
                rest.parse::<u32>().ok()
            })
            .collect();
        indices.sort_unstable();
        indices.dedup();
        indices
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_under_fake_root() {
        let dir = tempfile::tempdir().unwrap();
        let sysfs = Sysfs::with_root(dir.path());
        fs::create_dir_all(dir.path().join("sys/class/hwmon/hwmon0")).unwrap();
        fs::write(dir.path().join("sys/class/hwmon/hwmon0/name"), "it87\n").unwrap();
        assert_eq!(
            sysfs.read_string("/sys/class/hwmon/hwmon0/name").unwrap(),
            "it87"
        );
        assert_eq!(sysfs.hwmon_paths().len(), 1);
        fs::write(dir.path().join("sys/class/hwmon/hwmon0/pwm1"), "128").unwrap();
        sysfs
            .write_string("/sys/class/hwmon/hwmon0/pwm1", "64")
            .unwrap();
        assert_eq!(
            sysfs.read_string("/sys/class/hwmon/hwmon0/pwm1").unwrap(),
            "64"
        );
    }
}
