//! Демонстрационный демон для скриншотов и разработки TUI.
//!
//! Не читает и не пишет в реальный sysfs. Поднимает Unix-сокет и отвечает
//! реалистичным `Snapshot`, чтобы можно было показать интерфейс без железа.
//!
//! ```bash
//! cargo run --example mock-daemon -- --socket /tmp/quietpc-demo.sock --animate
//! QUIETPC_CONFIG=/tmp/quietpc-demo.toml cargo run -- tui
//! ```

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use anyhow::{Context, Result};
use quietpc::config::Settings;
use quietpc::hardware::Temps;
use quietpc::protocol::{
    ChannelSnapshot, LogEntry, PowerSnapshot, Request, Response, RgbSnapshot, Snapshot,
};

const VERSION: u32 = 1;

struct State {
    active: bool,
    since: Instant,
    settings: Settings,
    animate: bool,
}

fn main() -> Result<()> {
    let mut socket = std::env::temp_dir().join("quietpc-mock.sock");
    let mut animate = false;
    let mut print_once = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => {
                socket = PathBuf::from(args.next().context("--socket требует путь")?);
            }
            "--animate" => animate = true,
            "--print" => print_once = true,
            "-h" | "--help" => {
                println!("mock-daemon [--socket PATH] [--animate] [--print]");
                return Ok(());
            }
            other => anyhow::bail!("неизвестная опция: {other}"),
        }
    }

    let state = Arc::new(Mutex::new(State {
        active: true,
        since: Instant::now(),
        settings: Settings::default(),
        animate,
    }));

    if print_once {
        println!(
            "{}",
            serde_json::to_string_pretty(&snapshot(&state.lock().unwrap()))?
        );
        return Ok(());
    }

    if socket.exists() {
        std::fs::remove_file(&socket).ok();
    }
    let listener =
        UnixListener::bind(&socket).with_context(|| format!("bind {}", socket.display()))?;
    eprintln!("mock daemon: {}", socket.display());
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let state = Arc::clone(&state);
        thread::spawn(move || {
            if let Err(err) = handle(stream, &state) {
                eprintln!("mock daemon: {err:#}");
            }
        });
    }
    Ok(())
}

fn handle(stream: UnixStream, state: &Mutex<State>) -> Result<()> {
    let mut reader = BufReader::new(&stream);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(());
    }
    let request: Request = serde_json::from_str(line.trim())?;
    let response = match request {
        Request::Status => Response::ok(snapshot(&state.lock().unwrap())),
        Request::On => {
            let mut state = state.lock().unwrap();
            if !state.active {
                state.active = true;
                state.since = Instant::now();
            }
            Response::ok(snapshot(&state))
        }
        Request::Off => {
            let mut state = state.lock().unwrap();
            state.active = false;
            Response::ok(snapshot(&state))
        }
        Request::Toggle => {
            let mut state = state.lock().unwrap();
            state.active = !state.active;
            state.since = Instant::now();
            Response::ok(snapshot(&state))
        }
        Request::SetSettings { settings } => {
            state.lock().unwrap().settings = settings;
            Response::empty()
        }
        Request::Probe => Response::ok(serde_json::json!({
            "channels": snapshot(&state.lock().unwrap()).channels,
        })),
        _ => Response::empty(),
    };

    let mut stream = &stream;
    let mut line = serde_json::to_string(&response)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    stream.flush()?;
    Ok(())
}

fn snapshot(state: &State) -> Snapshot {
    let uptime = if state.active {
        state.since.elapsed().as_secs()
    } else {
        0
    };
    let t = state.since.elapsed().as_secs_f64();
    let wobble = if state.animate {
        ((t * 0.6).sin() * 1.8 + (t * 0.23).cos() * 1.1) as f32
    } else {
        0.0
    };
    let cpu = 49.0 + wobble;
    let gpu = 41.0 + wobble * 0.6;
    let board = 31.0 + wobble * 0.2;
    let nvme = 40.0 + wobble * 0.3;
    let cpu_pwm = (92.0 + wobble * 3.0).clamp(0.0, 255.0) as u8;
    let case_pwm = (88.0 + wobble).clamp(0.0, 255.0) as u8;
    let gpu_pwm = (95.0 + wobble * 2.0).clamp(0.0, 255.0) as u8;
    let cpu_rpm = (980.0 + wobble * 18.0).clamp(0.0, 3000.0) as u32;
    let case_rpm = (720.0 + wobble * 9.0).clamp(0.0, 2000.0) as u32;
    let gpu_rpm = (1360.0 + wobble * 22.0).clamp(0.0, 4000.0) as u32;

    Snapshot {
        version: VERSION,
        active: state.active,
        phase: if state.active {
            "активен"
        } else {
            "выключен"
        }
        .into(),
        uptime_secs: uptime,
        temps: Temps {
            cpu_c: Some(cpu),
            gpu_edge_c: Some(gpu),
            gpu_junction_c: Some(gpu + 6.0),
            nvme_c: Some(nvme),
            board_c: Some(board),
        },
        channels: vec![
            channel(
                "nct6793:pwm2",
                "nct6793",
                2,
                "CPU Fan",
                "cpu",
                cpu_pwm,
                cpu_rpm,
                cpu,
                "PWM",
                Some(1),
            ),
            channel(
                "nct6793:pwm1",
                "nct6793",
                1,
                "SYS Fan",
                "case",
                case_pwm,
                case_rpm,
                board,
                "DC",
                Some(0),
            ),
            channel(
                "nct6793:pwm3",
                "nct6793",
                3,
                "SYS Fan 2",
                "case",
                case_pwm,
                case_rpm + 15,
                board,
                "PWM",
                Some(1),
            ),
            channel(
                "amdgpu:pwm1",
                "amdgpu",
                1,
                "GPU Fan",
                "gpu",
                gpu_pwm,
                gpu_rpm,
                gpu,
                "PWM",
                None,
            ),
        ],
        rgb: RgbSnapshot {
            enabled: true,
            devices: vec![
                "JGINYUE B450M ARGB".into(),
                "AMD Radeon RX 6700 XT".into(),
                "Клавиатура Keychron".into(),
            ],
            excluded: vec!["Клавиатура Keychron".into()],
            off_applied: state.active,
            baseline_saved: true,
            pending: false,
            error: None,
            last_action: if state.active {
                Some("подсветка выключена: 2/2 устройств".into())
            } else {
                Some("подсветка восстановлена".into())
            },
        },
        power: PowerSnapshot {
            enabled: true,
            cpu_enabled: state.settings.power_cpu,
            gpu_enabled: state.settings.power_gpu,
            ppd_profile: Some("power-saver".into()),
            governor: Some("powersave".into()),
            gpu_level: Some("low".into()),
            error: None,
        },
        settings: state.settings.clone(),
        logs: logs(state),
        last_error: None,
        socket_path: "/tmp/quietpc-demo.sock".into(),
        config_path: "/tmp/quietpc-demo.toml".into(),
    }
}

#[allow(clippy::too_many_arguments)]
fn channel(
    id: &str,
    hwmon: &str,
    pwm_index: u32,
    label: &str,
    role: &str,
    pwm: u8,
    rpm: u32,
    temp: f32,
    mode: &str,
    mode_value: Option<u8>,
) -> ChannelSnapshot {
    ChannelSnapshot {
        id: id.into(),
        hwmon: hwmon.into(),
        pwm_index,
        label: label.into(),
        role: role.into(),
        enabled: true,
        min_pwm: 64,
        max_pwm: 255,
        preset: "silent".into(),
        temp_source: if role == "cpu" {
            "cpu".into()
        } else {
            "board".into()
        },
        rpm: Some(rpm),
        pwm: Some(pwm),
        target_pwm: Some(pwm),
        temp_c: Some(temp),
        available: true,
        released: false,
        mode: mode.to_lowercase(),
        mode_value,
        original_enable: Some(2),
        original_pwm: Some(128),
        original_mode: mode_value,
    }
}

fn logs(state: &State) -> Vec<LogEntry> {
    let mut entries = vec![
        (
            "12:00:01",
            "info",
            "демон запущен, сокет /tmp/quietpc-demo.sock",
        ),
        ("12:00:02", "info", "канал nct6793:pwm2 назначен CPU"),
        (
            "12:00:02",
            "info",
            "каналы: nct6793:pwm1, pwm2, pwm3, amdgpu:pwm1",
        ),
        ("12:00:03", "info", "профиль RGB quietpc-before сохранён"),
        ("12:00:04", "info", "OpenRGB GUI/server не запущен"),
        ("12:00:05", "info", "подсветка выключена: 2/2 устройств"),
        ("12:00:05", "info", "PPD: power-saver, governor powersave"),
        ("12:00:06", "info", "AMD GPU: low performance level"),
    ];
    if state.active {
        entries.push(("12:00:06", "info", "тихий режим активен"));
    } else {
        entries.push((
            "12:00:07",
            "warn",
            "тихий режим выключен, настройки возвращены",
        ));
    }
    entries
        .into_iter()
        .map(|(time, level, message)| LogEntry {
            time: time.into(),
            level: level.into(),
            message: message.into(),
        })
        .collect()
}
