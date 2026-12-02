//! End-to-end test of the fan controller against a fake /sys tree.
//!
//! The test never touches real hardware: `Sysfs::with_root` redirects every
//! path into a temporary directory that mimics the hwmon layout of an it87
//! Super I/O chip.

use std::fs;

use quietpc::config::{FansConfig, Settings};
use quietpc::hardware::{FanManager, Temps};
use quietpc::sysfs::Sysfs;

struct FakeHwmon {
    dir: tempfile::TempDir,
}

impl FakeHwmon {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let hwmon = root.join("sys/class/hwmon/hwmon0");
        fs::create_dir_all(&hwmon).expect("create hwmon");
        fs::write(hwmon.join("name"), "it87\n").expect("name");

        // CPU fan: firmware-controlled (enable=2) at 50 %.
        fs::write(hwmon.join("pwm1"), "128").expect("pwm1");
        fs::write(hwmon.join("pwm1_enable"), "2").expect("pwm1_enable");
        fs::write(hwmon.join("fan1_input"), "1200").expect("fan1");

        // Case fan: already in manual mode at 40 %.
        fs::write(hwmon.join("pwm2"), "102").expect("pwm2");
        fs::write(hwmon.join("pwm2_enable"), "1").expect("pwm2_enable");
        fs::write(hwmon.join("fan2_input"), "800").expect("fan2");

        // Board temperature sensor used as a fallback.
        fs::write(hwmon.join("temp1_input"), "45000").expect("temp1");

        Self { dir }
    }

    fn sysfs(&self) -> Sysfs {
        Sysfs::with_root(self.dir.path())
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(
            self.dir
                .path()
                .join(format!("sys/class/hwmon/hwmon0/{rel}")),
        )
        .expect("read")
        .trim()
        .to_string()
    }
}

#[test]
fn activation_claims_fans_and_restore_puts_them_back() {
    let fake = FakeHwmon::new();
    let mut fans = FanManager::new(
        fake.sysfs(),
        &FansConfig::default(),
        &Settings::default(),
        false,
    );

    assert_eq!(fans.channels().len(), 2, "both pwm channels discovered");

    let temps = Temps {
        cpu_c: Some(50.0),
        board_c: Some(45.0),
        ..Default::default()
    };

    let originals = fans.activate(&temps);

    assert_eq!(originals.len(), 2);
    assert_eq!(originals.get("it87:pwm1").unwrap().enable, 2);
    assert_eq!(originals.get("it87:pwm1").unwrap().pwm, Some(128));

    // Both fans are now in manual mode and obey their minimum PWM.
    assert_eq!(fake.read("pwm1_enable"), "1");
    assert_eq!(fake.read("pwm2_enable"), "1");
    let cpu = fake.read("pwm1").parse::<u32>().unwrap();
    let case = fake.read("pwm2").parse::<u32>().unwrap();
    assert!(cpu >= 76, "CPU floor is 30 % (76/255), got {cpu}");
    assert!(case >= 64, "case floor is 25 % (64/255), got {case}");
    assert!(cpu <= 255 && case <= 255);

    fans.restore_all();

    // The firmware mode and the original duty cycle are restored.
    assert_eq!(fake.read("pwm1_enable"), "2");
    assert_eq!(fake.read("pwm1"), "128");
    assert_eq!(fake.read("pwm2_enable"), "1");
    assert_eq!(fake.read("pwm2"), "102");
    assert!(fans.channels().iter().all(|c| c.original_enable.is_none()));
}

#[test]
fn gpu_only_tree_still_requests_motherboard_probe() {
    let dir = tempfile::tempdir().expect("tempdir");
    let hwmon = dir.path().join("sys/class/hwmon/hwmon0");
    fs::create_dir_all(&hwmon).expect("create hwmon");
    fs::write(hwmon.join("name"), "amdgpu\n").expect("name");
    fs::write(hwmon.join("pwm1"), "80").expect("pwm1");
    fs::write(hwmon.join("pwm1_enable"), "2").expect("pwm1_enable");
    fs::write(hwmon.join("fan1_input"), "0").expect("fan1");

    let fans = FanManager::new(
        Sysfs::with_root(dir.path()),
        &FansConfig::default(),
        &Settings::default(),
        false,
    );

    assert_eq!(fans.channels().len(), 1);
    // The daemon must try it87/nct6775 even though amdgpu exposed a fan.
    assert!(fans.needs_module_probe());
}

#[test]
fn emergency_temperature_spins_every_fan_up() {
    let fake = FakeHwmon::new();
    let mut fans = FanManager::new(
        fake.sysfs(),
        &FansConfig::default(),
        &Settings::default(),
        false,
    );
    fans.activate(&Temps {
        cpu_c: Some(50.0),
        ..Default::default()
    });

    // 91 °C is above the default 90 °C emergency threshold.
    fans.apply(&Temps {
        cpu_c: Some(91.0),
        ..Default::default()
    });

    assert_eq!(fake.read("pwm1"), "255");
    assert_eq!(fake.read("pwm2"), "255");
}
