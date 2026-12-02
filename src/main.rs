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
use quietpc::ui::{Level, Tone, Ui, duration};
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
        let ui = Ui::stderr();
        eprintln!(
            "{} {}: {err:#}",
            ui.icon(Level::Error),
            ui.paint(Tone::Error, "quietpc")
        );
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
        let ui = Ui::stdout();
        println!(
            "{} {} принято; статус: quietpc status",
            ui.icon(Level::Ok),
            if on {
                "включение"
            } else {
                "выключение"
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
                let ui = Ui::stderr();
                eprintln!("{} {err}", ui.icon(Level::Warn));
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
    let ui = Ui::stdout();
    if !full {
        let state = if snapshot.active {
            ui.paint(Tone::Ok, "включён")
        } else {
            ui.paint(Tone::Muted, "выключен")
        };
        println!(
            "{} тихий режим {state} ({})",
            ui.icon(Level::Ok),
            ui.paint(Tone::Muted, &snapshot.phase)
        );
        return;
    }

    println!("{} {}", ui.paint(Tone::Accent, "▌"), ui.bold("QuietPC"));
    println!(
        "  {} {}  {}  {}",
        ui.paint(Tone::Muted, "Режим       "),
        ui.mode_badge(snapshot.active),
        ui.paint(Tone::Text, &snapshot.phase),
        ui.paint(
            Tone::Muted,
            format!("uptime {}", duration(snapshot.uptime_secs))
        ),
    );
    println!(
        "  {}  CPU {}  GPU {}  NVMe {}  плата {}",
        ui.paint(Tone::Muted, "Температуры "),
        ui.temp(snapshot.temps.cpu_c),
        ui.temp(snapshot.temps.gpu_c()),
        ui.temp(snapshot.temps.nvme_c),
        ui.temp(snapshot.temps.board_c),
    );

    println!();
    println!("{}", ui.heading("Вентиляторы"));
    if snapshot.channels.is_empty() {
        println!(
            "  {} каналы не найдены; проверьте BIOS или `quietpc probe`",
            ui.icon(Level::Warn)
        );
    } else {
        for channel in &snapshot.channels {
            let dot = if channel.released {
                ui.paint(Tone::Error, "●")
            } else if channel.enabled {
                ui.paint(Tone::Ok, "●")
            } else {
                ui.paint(Tone::Muted, "○")
            };
            let rpm = channel
                .rpm
                .map(|value| value.to_string())
                .unwrap_or_else(|| "—".into());
            println!(
                "  {dot} {:<24} {} {:>6} rpm  {}  {}",
                truncate(&channel.label, 24),
                ui.pwm_bar(channel.pwm),
                rpm,
                ui.temp(channel.temp_c),
                ui.paint(role_tone(&channel.role), &channel.role),
            );
        }
    }

    println!();
    println!("{}", ui.heading("Подсистемы"));
    let (rgb_state, rgb_tone) = if snapshot.rgb.off_applied {
        ("выключено", Tone::Ok)
    } else if snapshot.rgb.pending {
        ("применяется", Tone::Accent)
    } else {
        ("включено", Tone::Text)
    };
    println!(
        "  {} {} {} · устройств {} · профиль {}",
        ui.paint(Tone::Muted, "RGB      "),
        ui.paint(Tone::Ok, "●"),
        ui.paint(rgb_tone, rgb_state),
        snapshot.rgb.devices.len(),
        if snapshot.rgb.baseline_saved {
            ui.paint(Tone::Ok, "сохранён")
        } else {
            ui.paint(Tone::Warn, "нет")
        },
    );
    println!(
        "  {} PPD {} · governor {} · GPU {}",
        ui.paint(Tone::Muted, "Питание  "),
        snapshot.power.ppd_profile.as_deref().unwrap_or("—"),
        snapshot.power.governor.as_deref().unwrap_or("—"),
        snapshot.power.gpu_level.as_deref().unwrap_or("—"),
    );

    if let Some(err) = &snapshot.rgb.error {
        println!("  {} RGB: {err}", ui.icon(Level::Warn));
    }
    if let Some(err) = &snapshot.power.error {
        println!("  {} питание: {err}", ui.icon(Level::Warn));
    }
    if let Some(err) = &snapshot.last_error {
        println!("  {} {err}", ui.icon(Level::Error));
    }
}

fn role_tone(role: &str) -> Tone {
    match role {
        "cpu" => Tone::Accent,
        "gpu" => Tone::Warn,
        "ignore" => Tone::Muted,
        _ => Tone::Text,
    }
}

fn truncate(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    let mut text: String = value.chars().take(max.saturating_sub(1)).collect();
    text.push('…');
    text
}

fn probe(config: &Config, load: bool, rgb: bool) -> Result<()> {
    if load && unsafe { libc::geteuid() } != 0 {
        bail!("--load требует root: sudo quietpc probe --load");
    }
    let ui = Ui::stdout();
    let sysfs = Sysfs::new();
    println!("{}", ui.heading("QuietPC probe"));
    println!("{}", ui.kv("boot_id", boot_id()));
    println!("{}", ui.kv("сокет", config.daemon.socket_path.display()));

    println!();
    println!("{}", ui.heading("hwmon"));
    for path in sysfs.hwmon_paths() {
        let name = path.join("name").to_string_lossy().to_string();
        let name = sysfs
            .read_optional_string(&name)
            .unwrap_or_else(|| "?".into());
        println!(
            "  {}  {}",
            ui.paint(Tone::Accent, path.display()),
            ui.bold(&name)
        );
        for idx in 1..=16 {
            let pwm = format!("{}/pwm{idx}", path.display());
            if sysfs.exists(&pwm) {
                let rpm = sysfs
                    .read_optional_u32(&format!("{}/fan{idx}_input", path.display()))
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "—".into());
                let pwm_value = sysfs.read_optional_u32(&pwm).map(|v| v.min(255) as u8);
                let enable = sysfs
                    .read_optional_u32(&format!("{}/pwm{idx}_enable", path.display()))
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "—".into());
                println!(
                    "    {:<6} {}  fan {:>6} rpm  enable {}",
                    ui.paint(Tone::Muted, format!("pwm{idx}")),
                    ui.pwm_bar(pwm_value),
                    rpm,
                    enable
                );
            }
        }
    }

    let temps = read_temps(&sysfs);
    println!();
    println!("{}", ui.heading("Температуры"));
    println!(
        "  CPU {}   GPU {} / {}   NVMe {}   плата {}",
        ui.temp(temps.cpu_c),
        ui.temp(temps.gpu_edge_c),
        ui.temp(temps.gpu_junction_c),
        ui.temp(temps.nvme_c),
        ui.temp(temps.board_c),
    );

    let settings = Settings::default();
    // With --load the constructor already probes missing motherboard drivers.
    let fans = FanManager::new(sysfs.clone(), &config.fans, &settings, load);
    println!();
    println!(
        "{}",
        ui.heading(format!("Каналы вентиляторов ({})", fans.channels().len()))
    );
    for channel in fans.channels() {
        let rpm = channel
            .fan_index
            .and_then(|idx| {
                sysfs.read_optional_u32(&format!("{}/fan{idx}_input", channel.hwmon_rel))
            })
            .map(|v| v.to_string())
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
        let dot = if channel.enabled {
            ui.paint(Tone::Ok, "●")
        } else {
            ui.paint(Tone::Muted, "○")
        };
        println!(
            "  {dot} {:<26} {:<18} role {:<5} {}  mode {:<4} {:>6} rpm",
            truncate(&channel.label, 26),
            channel.id,
            ui.paint(role_tone(channel.role.as_str()), channel.role.as_str()),
            if channel.enabled {
                ui.paint(Tone::Ok, "вкл")
            } else {
                ui.paint(Tone::Muted, "выкл")
            },
            ui.paint(if mode == "DC" { Tone::Warn } else { Tone::Text }, mode),
            rpm
        );
    }
    if !fans.loaded_modules().is_empty() {
        println!(
            "  {} {}",
            ui.paint(Tone::Muted, "модули:"),
            fans.loaded_modules().join(", ")
        );
    }
    if let Some(err) = fans.last_error() {
        println!("  {} {err}", ui.icon(Level::Warn));
    }

    if rgb {
        println!();
        println!("{}", ui.heading("RGB-устройства"));
        println!(
            "  {}",
            ui.paint(Tone::Muted, "может конфликтовать с запущенным OpenRGB GUI")
        );
        if let Some(proc) = gui_or_server_running() {
            println!(
                "  {} открыт OpenRGB: {proc}; сначала закройте его",
                ui.icon(Level::Warn)
            );
        }
        let binary = find_binary(config.rgb.binary.as_deref());
        println!(
            "  {} {}",
            ui.paint(Tone::Muted, "openrgb:"),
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
                        println!(
                            "    {} {}: {}",
                            ui.paint(Tone::Ok, "●"),
                            device.index,
                            device.name
                        );
                    }
                }
                Err(err) => println!("  {} {err}", ui.icon(Level::Error)),
            }
        }
    }
    Ok(())
}

fn doctor(config: &Config, config_path: &Path) -> Result<()> {
    let ui = Ui::stdout();
    let mut problems = 0;
    println!("{}", ui.heading("QuietPC doctor"));
    println!("{}", ui.kv("конфиг", config_path.display()));
    if config_path.exists() {
        println!("  {} конфиг существует", ui.mark(true));
    } else {
        println!(
            "  {} конфиг не найден — будут значения по умолчанию",
            ui.icon(Level::Warn)
        );
    }
    println!("{}", ui.kv("сокет", config.daemon.socket_path.display()));
    match fetch_status(config) {
        Ok(snapshot) => println!(
            "  {} демон активен · режим {} · фаза {}",
            ui.mark(true),
            ui.mode_badge(snapshot.active),
            ui.paint(Tone::Muted, &snapshot.phase)
        ),
        Err(err) => {
            problems += 1;
            println!("  {} демон недоступен: {err}", ui.icon(Level::Error));
        }
    }

    println!();
    println!("{}", ui.heading("Железо"));
    let sysfs = Sysfs::new();
    let names: Vec<String> = sysfs
        .hwmon_paths()
        .iter()
        .filter_map(|p| sysfs.read_optional_string(&format!("{}/name", p.display())))
        .collect();
    if names.is_empty() {
        println!("  {} hwmon: не найдены", ui.icon(Level::Warn));
    } else {
        println!("  {} hwmon: {}", ui.mark(true), names.join(", "));
    }
    if !names
        .iter()
        .any(|n| n.contains("it87") || n.contains("nct"))
    {
        problems += 1;
        println!(
            "  {} вентиляторы материнки не найдены: sudo quietpc probe --load",
            ui.icon(Level::Error)
        );
    } else {
        println!(
            "  {} контроллер вентиляторов материнки найден",
            ui.mark(true)
        );
    }

    println!();
    println!("{}", ui.heading("Конфликты"));
    let mut conflicts = 0;
    for service in ["fancontrol", "coolercontrol", "tlp", "tuned"] {
        if service_active(service) {
            conflicts += 1;
            println!("  {} сервис {service} активен", ui.icon(Level::Warn));
        }
    }
    if conflicts == 0 {
        println!("  {} других сервисов управления не найдено", ui.mark(true));
    }
    if let Some(proc) = gui_or_server_running() {
        problems += 1;
        println!("  {} OpenRGB уже запущен ({proc})", ui.icon(Level::Warn));
    } else {
        println!("  {} OpenRGB GUI/server не запущен", ui.mark(true));
    }
    match ppd_profile() {
        Some(profile) => println!("  {} PPD активен, профиль {profile}", ui.mark(true)),
        None => println!(
            "  {} PPD не найден (будет прямой governor)",
            ui.icon(Level::Warn)
        ),
    }
    if let Some(binary) = find_binary(config.rgb.binary.as_deref()) {
        println!("  {} openrgb: {}", ui.mark(true), binary.display());
    } else {
        problems += 1;
        println!("  {} openrgb не найден", ui.icon(Level::Error));
    }
    println!(
        "  {} сервис quietpc: {}",
        ui.mark(service_active("quietpc")),
        if service_active("quietpc") {
            "активен"
        } else {
            "не активен"
        }
    );

    println!();
    if problems == 0 {
        println!(
            "{} {}",
            ui.icon(Level::Ok),
            ui.paint(Tone::Ok, "проблем не найдено")
        );
    } else {
        println!(
            "{} {}",
            ui.icon(Level::Warn),
            ui.paint(Tone::Warn, format!("замечаний: {problems}"))
        );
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
