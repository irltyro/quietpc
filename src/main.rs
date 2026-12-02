use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use quietpc::config::{Config, DEFAULT_CONFIG_PATH, Settings};
use quietpc::hardware::{FanManager, read_temps};
use quietpc::openrgb::{OpenRgb, find_binary, gui_or_server_running};
use quietpc::protocol::{Request, Snapshot};
use quietpc::state::boot_id;
use quietpc::sysfs::Sysfs;
use quietpc::{daemon, ipc, tui};

#[derive(Parser, Debug)]
#[command(
    name = "quietpc",
    version,
    about = "Супер-тихий режим: RGB off, тихие вентиляторы, энергосбережение"
)]
struct Cli {
    #[arg(
        long,
        global = true,
        env = "QUIETPC_CONFIG",
        default_value = DEFAULT_CONFIG_PATH
    )]
    config: PathBuf,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Интерактивное меню
    Tui,
    /// Включить тихий режим
    On {
        #[arg(long)]
        wait: bool,
    },
    /// Выключить тихий режим и восстановить настройки
    Off {
        #[arg(long)]
        wait: bool,
    },
    /// Переключить режим
    Toggle {
        #[arg(long)]
        wait: bool,
    },
    /// Показать текущее состояние
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Диагностика железа (только чтение)
    Probe {
        /// Разрешить загрузку hwmon-модулей (нужен root)
        #[arg(long)]
        load: bool,
        /// Показать RGB-устройства (запускает OpenRGB)
        #[arg(long)]
        rgb: bool,
    },
    /// Проверить конфликты, права и сервис
    Doctor,
    /// Внутренняя команда systemd
    #[command(hide = true)]
    Daemon,
}

fn main() {
    if let Err(err) = run() {
        eprintln!("quietpc: {err:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let config = Config::load(&cli.config)?;
    let command = cli.command.unwrap_or(Commands::Tui);
    match command {
        Commands::Daemon => {
            init_logging("info");
            daemon::run(config, cli.config)
        }
        Commands::Tui => {
            init_logging("warn");
            tui::run(config.daemon.socket_path)
        }
        Commands::On { wait } => set_mode(&config, true, wait, &cli.config),
        Commands::Off { wait } => set_mode(&config, false, wait, &cli.config),
        Commands::Toggle { wait } => {
            let status = fetch_status(&config)?;
            set_mode(&config, !status.active, wait, &cli.config)
        }
        Commands::Status { json } => print_status(&config, json),
        Commands::Probe { load, rgb } => probe(&config, load, rgb),
        Commands::Doctor => doctor(&config, &cli.config),
    }
}

fn init_logging(default: &str) {
    let mut builder =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(default));
    builder.format_timestamp_secs();
    let _ = builder.try_init();
}

fn set_mode(config: &Config, on: bool, wait: bool, config_path: &Path) -> Result<()> {
    let request = if on { Request::On } else { Request::Off };
    let response = ipc::request(
        &config.daemon.socket_path,
        &request,
        Duration::from_secs(10),
    )
    .with_context(|| {
        format!(
            "не удалось связаться с демоном. Запустите: sudo systemctl start quietpc (конфиг: {})",
            config_path.display()
        )
    })?;
    if !response.ok {
        bail!(
            "{}",
            response
                .error
                .unwrap_or_else(|| "неизвестная ошибка".into())
        );
    }
    if wait {
        wait_for_state(config, on)?;
    } else {
        println!(
            "{}",
            if on {
                "включение принято; статус: quietpc status"
            } else {
                "выключение принято; статус: quietpc status"
            }
        );
    }
    Ok(())
}

fn wait_for_state(config: &Config, on: bool) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        if let Ok(snapshot) = fetch_status(config) {
            let settled = if on {
                snapshot.active && !snapshot.rgb.pending
            } else {
                !snapshot.active && !snapshot.rgb.pending
            };
            if settled {
                print_status_value(&snapshot, false);
                return Ok(());
            }
            if let Some(err) = &snapshot.last_error {
                eprintln!("предупреждение: {err}");
            }
        }
        if Instant::now() >= deadline {
            bail!("не дождался применения режима за 90 секунд; проверьте journalctl -u quietpc");
        }
        thread::sleep(Duration::from_millis(500));
    }
}

fn fetch_status(config: &Config) -> Result<Snapshot> {
    let response = ipc::request(
        &config.daemon.socket_path,
        &Request::Status,
        Duration::from_secs(5),
    )?;
    let data = response.data.context("демон вернул статус без данных")?;
    serde_json::from_value(data).context("некорректный статус демона")
}

fn print_status(config: &Config, json: bool) -> Result<()> {
    let snapshot = fetch_status(config)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&snapshot)?);
    } else {
        print_status_value(&snapshot, true);
    }
    Ok(())
}

fn print_status_value(snapshot: &Snapshot, full: bool) {
    println!(
        "Режим: {} ({})",
        if snapshot.active {
            "ВКЛ"
        } else {
            "ВЫКЛ"
        },
        snapshot.phase
    );
    if full {
        println!(
            "Температуры: CPU {}  GPU {} / {}  NVMe {}  плата {}",
            temp(snapshot.temps.cpu_c),
            temp(snapshot.temps.gpu_edge_c),
            temp(snapshot.temps.gpu_junction_c),
            temp(snapshot.temps.nvme_c),
            temp(snapshot.temps.board_c),
        );
        println!(
            "RGB: {}  устройств: {}  профиль: {}",
            if snapshot.rgb.off_applied {
                "выключено"
            } else if snapshot.rgb.pending {
                "применяется"
            } else {
                "включено"
            },
            snapshot.rgb.devices.len(),
            if snapshot.rgb.baseline_saved {
                "сохранён"
            } else {
                "нет"
            },
        );
        println!(
            "Питание: PPD {}  governor {}  GPU {}",
            snapshot.power.ppd_profile.as_deref().unwrap_or("—"),
            snapshot.power.governor.as_deref().unwrap_or("—"),
            snapshot.power.gpu_level.as_deref().unwrap_or("—"),
        );
        if snapshot.channels.is_empty() {
            println!("Вентиляторы: каналы не найдены (BIOS)");
        } else {
            for channel in &snapshot.channels {
                println!(
                    "  {:<28} {:>4}%  {:>6} rpm  {:<5}  {}",
                    channel.label,
                    channel
                        .pwm
                        .map(|p| ((p as f32 / 2.55).round() as u8).to_string())
                        .unwrap_or_else(|| "—".into()),
                    channel
                        .rpm
                        .map(|r| r.to_string())
                        .unwrap_or_else(|| "—".into()),
                    channel.role,
                    channel
                        .temp_c
                        .map(|t| format!("{t:.0}°C"))
                        .unwrap_or_else(|| "—".into()),
                );
            }
        }
    }
    if let Some(err) = &snapshot.last_error {
        println!("Последняя ошибка: {err}");
    }
}

fn temp(value: Option<f32>) -> String {
    value
        .map(|v| format!("{v:.0}°C"))
        .unwrap_or_else(|| "—".into())
}

fn probe(config: &Config, load: bool, rgb: bool) -> Result<()> {
    if load && unsafe { libc::geteuid() } != 0 {
        bail!("--load требует root: sudo quietpc probe --load");
    }
    let sysfs = Sysfs::new();
    println!("QuietPC probe");
    println!("  kernel boot_id: {}", boot_id());
    println!("  сокет: {}", config.daemon.socket_path.display());
    println!();
    println!("hwmon:");
    for path in sysfs.hwmon_paths() {
        let name = path.join("name").to_string_lossy().to_string();
        let name = sysfs
            .read_optional_string(&name)
            .unwrap_or_else(|| "?".into());
        println!("  {}", path.display());
        println!("    name: {name}");
        for idx in 1..=16 {
            let pwm = format!("{}/pwm{idx}", path.display());
            if sysfs.exists(&pwm) {
                let rpm = sysfs
                    .read_optional_u32(&format!("{}/fan{idx}_input", path.display()))
                    .map(|v| format!("{v} rpm"))
                    .unwrap_or_else(|| "—".into());
                let pwm_value = sysfs
                    .read_optional_u32(&pwm)
                    .map(|v| format!("{}%", ((v.min(255) as f32) / 2.55).round() as u8))
                    .unwrap_or_else(|| "—".into());
                let enable = sysfs
                    .read_optional_u32(&format!("{}/pwm{idx}_enable", path.display()))
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "—".into());
                println!("    pwm{idx}: {pwm_value}  fan: {rpm}  enable: {enable}");
            }
        }
    }

    let temps = read_temps(&sysfs);
    println!();
    println!(
        "Температуры: CPU {}  GPU {} / {}  NVMe {}  плата {}",
        temp(temps.cpu_c),
        temp(temps.gpu_edge_c),
        temp(temps.gpu_junction_c),
        temp(temps.nvme_c),
        temp(temps.board_c),
    );

    let settings = Settings::default();
    // With --load the constructor already probes missing motherboard drivers.
    let fans = FanManager::new(sysfs.clone(), &config.fans, &settings, load);
    println!();
    println!("Каналы вентиляторов ({}):", fans.channels().len());
    for channel in fans.channels() {
        let rpm = channel
            .fan_index
            .and_then(|idx| {
                sysfs.read_optional_u32(&format!("{}/fan{idx}_input", channel.hwmon_rel))
            })
            .map(|v| format!("{v} rpm"))
            .unwrap_or_else(|| "—".into());
        let mode = if channel.mode_supported {
            sysfs
                .read_optional_u32(&format!(
                    "{}/pwm{}_mode",
                    channel.hwmon_rel, channel.pwm_index
                ))
                .map(|v| if v == 0 { "DC" } else { "PWM" })
                .unwrap_or("—")
        } else {
            "PWM*"
        };
        println!(
            "  {:<28} id={:<18} role={:<5} enabled={}  mode={:<4} {}",
            channel.label,
            channel.id,
            channel.role.as_str(),
            channel.enabled,
            mode,
            rpm
        );
    }
    if !fans.loaded_modules().is_empty() {
        println!("  загружены модули: {}", fans.loaded_modules().join(", "));
    }
    if let Some(err) = fans.last_error() {
        println!("  замечание: {err}");
    }

    if rgb {
        println!();
        println!("RGB-устройства (может конфликтовать с запущенным GUI):");
        if let Some(proc) = gui_or_server_running() {
            println!("  открыт OpenRGB: {proc}; сначала закройте его");
        }
        let binary = find_binary(config.rgb.binary.as_deref());
        println!(
            "  openrgb: {}",
            binary
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "не найден".into())
        );
        if binary.is_some() {
            let temp_dir = std::env::temp_dir().join("quietpc-probe");
            let openrgb = OpenRgb::new(&config.rgb, &temp_dir);
            match openrgb.list_devices() {
                Ok(devices) => {
                    for device in devices {
                        println!("  {}: {}", device.index, device.name);
                    }
                }
                Err(err) => println!("  ошибка: {err}"),
            }
        }
    }
    Ok(())
}

fn doctor(config: &Config, config_path: &Path) -> Result<()> {
    let mut problems = 0;
    println!("QuietPC doctor");
    println!("  конфиг: {}", config_path.display());
    if config_path.exists() {
        println!("  конфиг существует: да");
    } else {
        println!("  конфиг существует: нет (будут значения по умолчанию)");
    }
    println!("  сокет: {}", config.daemon.socket_path.display());
    match fetch_status(config) {
        Ok(snapshot) => {
            println!(
                "  демон: активен, режим {}, фаза {}",
                if snapshot.active {
                    "ВКЛ"
                } else {
                    "ВЫКЛ"
                },
                snapshot.phase
            );
        }
        Err(err) => {
            problems += 1;
            println!("  демон: НЕДОСТУПЕН ({err})");
        }
    }

    let sysfs = Sysfs::new();
    let names: Vec<String> = sysfs
        .hwmon_paths()
        .iter()
        .filter_map(|p| sysfs.read_optional_string(&format!("{}/name", p.display())))
        .collect();
    println!("  hwmon: {}", names.join(", "));
    if !names
        .iter()
        .any(|n| n.contains("it87") || n.contains("nct"))
    {
        problems += 1;
        println!("  вентиляторы материнки: не найдены (запустите sudo quietpc probe --load)");
    }

    for service in ["fancontrol", "coolercontrol", "tlp", "tuned"] {
        if service_active(service) {
            println!("  конфликт: сервис {service} активен");
        }
    }
    if let Some(proc) = gui_or_server_running() {
        problems += 1;
        println!("  конфликт: OpenRGB уже запущен ({proc})");
    } else {
        println!("  OpenRGB GUI/server: не запущен");
    }
    match ppd_profile() {
        Some(profile) => println!("  PPD: активен, профиль {profile}"),
        None => println!("  PPD: не найден (будет прямой governor)"),
    }
    if let Some(binary) = find_binary(config.rgb.binary.as_deref()) {
        println!("  openrgb: {}", binary.display());
    } else {
        problems += 1;
        println!("  openrgb: НЕ НАЙДЕН");
    }
    let _ = Command::new("systemctl")
        .args(["is-active", "--quiet", "quietpc"])
        .status();
    if problems == 0 {
        println!("Итог: проблем не найдено.");
    } else {
        println!("Итог: замечаний: {problems}.");
    }
    Ok(())
}

fn service_active(name: &str) -> bool {
    Command::new("systemctl")
        .args(["is-active", "--quiet", name])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn ppd_profile() -> Option<String> {
    let out = Command::new("powerprofilesctl").arg("get").output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}
