//! End-to-end test of the fan controller against a fake /sys tree.
//!
//! The test never touches real hardware: `Sysfs::with_root` redirects every
//! path into a temporary directory that mimics the hwmon layout of an it87
//! Super I/O chip.

use std::fs;

use quietpc::config::{ChannelSetting, FanMode, FanRole, FansConfig, Settings};
use quietpc::hardware::{FanManager, Temps, read_temps};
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
        fs::write(hwmon.join("pwm1_mode"), "1").expect("pwm1_mode");
        fs::write(hwmon.join("fan1_input"), "1200").expect("fan1");

        // Case fan: already in manual mode at 40 %.
        fs::write(hwmon.join("pwm2"), "102").expect("pwm2");
        fs::write(hwmon.join("pwm2_enable"), "1").expect("pwm2_enable");
        fs::write(hwmon.join("pwm2_mode"), "1").expect("pwm2_mode");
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
fn unconnected_aux_sensors_do_not_raise_board_temperature() {
    let dir = tempfile::tempdir().expect("tempdir");
    let hwmon = dir.path().join("sys/class/hwmon/hwmon0");
    fs::create_dir_all(&hwmon).expect("create hwmon");
    fs::write(hwmon.join("name"), "nct6793\n").expect("name");
    fs::write(hwmon.join("temp1_input"), "30000").expect("temp1");
    fs::write(hwmon.join("temp1_label"), "SYSTIN\n").expect("label1");
    fs::write(hwmon.join("temp4_input"), "112000").expect("temp4");
    fs::write(hwmon.join("temp4_label"), "AUXTIN1\n").expect("label4");
    fs::write(hwmon.join("temp5_input"), "111000").expect("temp5");
    fs::write(hwmon.join("temp5_label"), "AUXTIN2\n").expect("label5");
    fs::write(hwmon.join("temp15_input"), "3892313987").expect("temp15");
    fs::write(hwmon.join("temp15_label"), "TSI2_TEMP\n").expect("label15");

    let temps = read_temps(&Sysfs::with_root(dir.path()));
    assert_eq!(temps.board_c, Some(30.0));
}

#[test]
fn cpu_role_moves_to_the_only_spinning_fan() {
    let dir = tempfile::tempdir().expect("tempdir");
    let hwmon = dir.path().join("sys/class/hwmon/hwmon0");
    fs::create_dir_all(&hwmon).expect("create hwmon");
    fs::write(hwmon.join("name"), "nct6793\n").expect("name");
    // pwm1 is wired but has no fan; the CPU cooler sits on pwm2.
    fs::write(hwmon.join("pwm1"), "42").expect("pwm1");
    fs::write(hwmon.join("pwm1_enable"), "5").expect("pwm1_enable");
    fs::write(hwmon.join("fan1_input"), "0").expect("fan1");
    fs::write(hwmon.join("pwm2"), "82").expect("pwm2");
    fs::write(hwmon.join("pwm2_enable"), "5").expect("pwm2_enable");
    fs::write(hwmon.join("fan2_input"), "846").expect("fan2");

    let fans = FanManager::new(
        Sysfs::with_root(dir.path()),
        &FansConfig::default(),
        &Settings::default(),
        false,
    );
    let cpu = fans
        .channels()
        .iter()
        .find(|channel| channel.role.as_str() == "cpu")
        .expect("cpu channel");
    assert_eq!(cpu.id, "nct6793:pwm2");
    assert_eq!(cpu.min_pwm, FansConfig::default().cpu_min_pwm);
}

#[test]
fn explicit_cpu_role_is_not_overridden() {
    let dir = tempfile::tempdir().expect("tempdir");
    let hwmon = dir.path().join("sys/class/hwmon/hwmon0");
    fs::create_dir_all(&hwmon).expect("create hwmon");
    fs::write(hwmon.join("name"), "nct6793\n").expect("name");
    fs::write(hwmon.join("pwm1"), "42").expect("pwm1");
    fs::write(hwmon.join("pwm1_enable"), "5").expect("pwm1_enable");
    fs::write(hwmon.join("fan1_input"), "0").expect("fan1");
    fs::write(hwmon.join("pwm2"), "82").expect("pwm2");
    fs::write(hwmon.join("pwm2_enable"), "5").expect("pwm2_enable");
    fs::write(hwmon.join("fan2_input"), "846").expect("fan2");

    let mut settings = Settings::default();
    settings.channels.insert(
        "nct6793:pwm1".into(),
        quietpc::config::ChannelSetting {
            role: quietpc::config::FanRole::Cpu,
            ..Default::default()
        },
    );
    let fans = FanManager::new(
        Sysfs::with_root(dir.path()),
        &FansConfig::default(),
        &settings,
        false,
    );
    let cpu = fans
        .channels()
        .iter()
        .find(|channel| channel.role.as_str() == "cpu")
        .expect("cpu channel");
    assert_eq!(cpu.id, "nct6793:pwm1");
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

#[test]
fn dc_mode_is_applied_and_restored() {
    let fake = FakeHwmon::new();
    let mut settings = Settings::default();
    settings.channels.insert(
        "it87:pwm2".into(),
        ChannelSetting {
            role: FanRole::Case,
            mode: FanMode::Dc,
            ..Default::default()
        },
    );
    let mut fans = FanManager::new(fake.sysfs(), &FansConfig::default(), &settings, false);

    let originals = fans.activate(&Temps {
        cpu_c: Some(50.0),
        ..Default::default()
    });

    // The original mode is captured and the case channel switched to DC.
    assert_eq!(originals.get("it87:pwm2").unwrap().mode, Some(1));
    assert_eq!(fake.read("pwm2_mode"), "0");
    // The CPU channel must never be driven in DC mode.
    assert_eq!(fake.read("pwm1_mode"), "1");

    fans.restore_all();

    // Both mode and duty cycle are returned to the firmware values.
    assert_eq!(fake.read("pwm2_mode"), "1");
    assert_eq!(fake.read("pwm2_enable"), "1");
    assert_eq!(fake.read("pwm2"), "102");
}

#[test]
fn cpu_channel_refuses_dc_mode() {
    let fake = FakeHwmon::new();
    let mut settings = Settings::default();
    settings.channels.insert(
        "it87:pwm1".into(),
        ChannelSetting {
            role: FanRole::Cpu,
            mode: FanMode::Dc,
            ..Default::default()
        },
    );
    let mut fans = FanManager::new(fake.sysfs(), &FansConfig::default(), &settings, false);

    fans.activate(&Temps {
        cpu_c: Some(50.0),
        ..Default::default()
    });

    assert_eq!(fake.read("pwm1_mode"), "1", "CPU must stay in PWM mode");
    fans.restore_all();
    assert_eq!(fake.read("pwm1_mode"), "1");
}

#[test]
fn channel_test_restores_mode_and_duty() {
    let fake = FakeHwmon::new();
    let mut fans = FanManager::new(
        fake.sysfs(),
        &FansConfig::default(),
        &Settings::default(),
        false,
    );

    fans.test_channel("it87:pwm2", Some(255), Some(FanMode::Dc), 1)
        .expect("test channel");

    // The one-shot test must leave the channel exactly as it found it.
    assert_eq!(fake.read("pwm2_mode"), "1");
    assert_eq!(fake.read("pwm2_enable"), "1");
    assert_eq!(fake.read("pwm2"), "102");
}
