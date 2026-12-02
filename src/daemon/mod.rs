mod rgb;

use std::collections::VecDeque;
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use chrono::Local;

use crate::config::{FanMode, Settings};
use crate::hardware::{FanManager, Temps};
use crate::ipc;
use crate::openrgb::{gui_or_server_running, stop_openrgb_gui};
use crate::power::PowerManager;
use crate::protocol::{
    ChannelSnapshot, LogEntry, PROTOCOL_VERSION, PowerSnapshot, Response, RgbSnapshot, Snapshot,
};
use crate::state::{PersistentState, boot_id};
use crate::sysfs::Sysfs;

use self::rgb::{RgbJob, RgbResult, RgbWorker};

#[derive(Debug)]
enum Command {
    On,
    Off,
    Toggle,
    Probe,
    SetSettings(Settings),
    TestFan {
        id: String,
        duty: Option<u8>,
        mode: Option<FanMode>,
        seconds: Option<u64>,
    },
    SaveRgbBaseline,
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingRgb {
    Off,
    Restore,
    Baseline,
}

struct Controller {
    config: crate::config::Config,
    config_path: std::path::PathBuf,
    state: PersistentState,
    state_path: std::path::PathBuf,
    settings_path: std::path::PathBuf,
    settings: Settings,
    fans: FanManager,
    power: PowerManager,
    rgb: RgbWorker,
    active: bool,
    phase: String,
    logs: RingLog,
    snapshot: Arc<RwLock<Snapshot>>,
    temps: Temps,
    power_snap: PowerSnapshot,
    rgb_devices: Vec<String>,
    rgb_error: Option<String>,
    rgb_last_action: Option<String>,
    rgb_pending: Option<PendingRgb>,
    rgb_retry_at: Option<Instant>,
    last_power_poll: Instant,
    last_error: Option<String>,
    started: Instant,
}

impl Controller {
    fn new(
        config: crate::config::Config,
        config_path: std::path::PathBuf,
        state: PersistentState,
        settings: Settings,
        snapshot: Arc<RwLock<Snapshot>>,
    ) -> Self {
        let sysfs = Sysfs::new();
        let fans = FanManager::new(sysfs.clone(), &config.fans, &settings, false);
        let power = PowerManager::new(sysfs, &config.power, state.power_backup.clone());
        let rgb = RgbWorker::new(config.rgb.clone(), config.daemon.state_dir.clone());
        let power_snap = power.snapshot(settings.power_cpu, settings.power_gpu);
        let active = state.active;
        let phase = if active { "on" } else { "off" }.to_string();
        let state_path = config.daemon.state_dir.join("state.json");
        let settings_path = config.daemon.state_dir.join("settings.json");
        Self {
            config,
            config_path,
            state,
            state_path,
            settings_path,
            settings,
            fans,
            power,
            rgb,
            active,
            phase,
            logs: RingLog::new(),
            snapshot,
            temps: Temps::default(),
            power_snap,
            rgb_devices: Vec::new(),
            rgb_error: None,
            rgb_last_action: None,
            rgb_pending: None,
            rgb_retry_at: None,
            last_power_poll: Instant::now(),
            last_error: None,
            started: Instant::now(),
        }
    }

    fn run(mut self, rx: Receiver<Command>) {
        if self.state.active {
            self.log(
                "info",
                "восстанавливаю тихий режим после перезапуска демона",
            );
            self.resume();
        }
        self.refresh_snapshot();

        let tick = Duration::from_millis(
            self.config
                .fans
                .poll_interval_ms
                .min(self.config.daemon.poll_interval_ms)
                .max(500),
        );
        loop {
            match rx.recv_timeout(tick) {
                Ok(Command::Shutdown) => break,
                Ok(command) => {
                    if self.handle(command) {
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.poll_rgb();
            self.tick();
            self.refresh_snapshot();
        }
        self.shutdown();
    }

    fn handle(&mut self, command: Command) -> bool {
        match command {
            Command::On => self.activate(),
            Command::Off => self.deactivate(),
            Command::Toggle => {
                if self.active {
                    self.deactivate();
                } else {
                    self.activate();
                }
            }
            Command::Probe => {
                if self.fans.channels().is_empty() {
                    self.fans.probe_modules();
                } else {
                    self.fans.rediscover();
                }
                self.log(
                    "info",
                    format!(
                        "диагностика: найдено {} каналов",
                        self.fans.channels().len()
                    ),
                );
            }
            Command::SetSettings(settings) => self.apply_settings(settings),
            Command::TestFan {
                id,
                duty,
                mode,
                seconds,
            } => self.test_fan(&id, duty, mode, seconds),
            Command::SaveRgbBaseline => self.save_baseline(),
            Command::Shutdown => return true,
        }
        false
    }

    fn activate(&mut self) {
        if self.active {
            return;
        }
        self.phase = "applying".into();
        self.log("info", "включаю супер-тихий режим");
        self.active = true;

        if self.config.fans.enabled {
            if self.config.fans.probe_modules && self.fans.needs_module_probe() {
                self.fans.probe_modules();
            }
            self.temps = self.fans.read_temps();
            let originals = self.fans.activate(&self.temps);
            self.state.fan_originals = originals;
            if self.fans.channels().is_empty() {
                self.log(
                    "warn",
                    "PWM-каналы не найдены: корпусные/CPU-вентиляторы останутся на BIOS",
                );
            }
        }

        if self.config.power.enabled {
            self.power.set_backup(self.state.power_backup.clone());
            self.power
                .apply(self.settings.power_cpu, self.settings.power_gpu);
            self.state.power_backup = self.power.backup().cloned();
            self.last_power_poll = Instant::now();
            self.power_snap = self
                .power
                .snapshot(self.settings.power_cpu, self.settings.power_gpu);
        }

        if self.config.rgb.enabled {
            if self.state.rgb_baseline_saved {
                self.queue_rgb_off();
            } else {
                self.queue_rgb_baseline();
            }
        }

        self.state.active = true;
        self.save_state();
        self.phase = "on".into();
    }

    fn resume(&mut self) {
        self.active = true;
        self.phase = "on".into();
        if self.config.fans.enabled {
            self.temps = self.fans.read_temps();
            if self.state.fan_originals.is_empty() {
                let originals = self.fans.activate(&self.temps);
                self.state.fan_originals = originals;
            } else {
                self.fans.seed_originals(&self.state.fan_originals);
                self.fans.apply(&self.temps);
            }
        }
        if self.config.power.enabled {
            self.power.set_backup(self.state.power_backup.clone());
            self.power
                .apply(self.settings.power_cpu, self.settings.power_gpu);
            self.state.power_backup = self.power.backup().cloned();
            self.power_snap = self
                .power
                .snapshot(self.settings.power_cpu, self.settings.power_gpu);
        }
        if self.config.rgb.enabled && !self.state.rgb_off_applied {
            if self.state.rgb_baseline_saved {
                self.queue_rgb_off();
            } else {
                self.queue_rgb_baseline();
            }
        }
        self.save_state();
    }

    fn deactivate(&mut self) {
        self.phase = "releasing".into();
        self.log(
            "info",
            "выключаю тихий режим, возвращаю заводские настройки",
        );
        self.fans.restore_all();
        self.state.fan_originals.clear();
        self.power.restore();
        self.state.power_backup = None;
        self.power_snap = self
            .power
            .snapshot(self.settings.power_cpu, self.settings.power_gpu);
        if self.state.rgb_off_applied && self.state.rgb_baseline_saved {
            self.queue_rgb_restore();
        }
        self.active = false;
        self.state.active = false;
        self.save_state();
        self.phase = "off".into();
    }

    fn tick(&mut self) {
        self.temps = self.fans.read_temps();
        if self.active && self.config.fans.enabled {
            self.fans.apply(&self.temps);
        }

        if self.active
            && !self.state.rgb_off_applied
            && self.rgb_pending.is_none()
            && self.state.rgb_baseline_saved
        {
            let due = self
                .rgb_retry_at
                .map(|at| Instant::now() >= at)
                .unwrap_or(true);
            if due {
                self.queue_rgb_off();
            }
        }

        if self.last_power_poll.elapsed() >= Duration::from_secs(5) {
            self.power_snap = self
                .power
                .snapshot(self.settings.power_cpu, self.settings.power_gpu);
            self.last_power_poll = Instant::now();
        }
    }

    fn apply_settings(&mut self, settings: Settings) {
        self.settings = settings;
        if let Err(err) = self.settings.save_atomic(&self.settings_path) {
            self.log("error", format!("не удалось сохранить настройки: {err}"));
        }
        self.fans.set_settings(self.settings.clone());
        if self.active {
            self.temps = self.fans.read_temps();
            let originals = self.fans.activate(&self.temps);
            self.state.fan_originals = originals;
            self.save_state();
        }
        self.log("info", "настройки сохранены");
    }

    fn test_fan(
        &mut self,
        id: &str,
        duty: Option<u8>,
        mode: Option<FanMode>,
        seconds: Option<u64>,
    ) {
        let duty = duty.unwrap_or(255);
        let seconds = seconds.unwrap_or(3);
        self.log(
            "info",
            format!(
                "тест канала {id}: {}% на {seconds} с{}",
                (duty as f32 / 2.55).round(),
                mode.map(|m| format!(", режим {}", m.as_str()))
                    .unwrap_or_default()
            ),
        );
        match self.fans.test_channel(id, Some(duty), mode, seconds) {
            Ok(()) => {
                if self.active && self.config.fans.enabled {
                    self.temps = self.fans.read_temps();
                    self.fans.apply(&self.temps);
                }
                self.log("info", format!("тест канала {id} завершён"));
            }
            Err(err) => self.log("error", format!("тест канала {id}: {err}")),
        }
    }

    fn save_baseline(&mut self) {
        if !self.config.rgb.enabled {
            return;
        }
        if self.active || self.state.rgb_off_applied {
            self.log(
                "warn",
                "сначала выключите тихий режим: профиль запоминается только при включённой подсветке",
            );
            return;
        }
        self.queue_rgb_baseline();
    }

    /// Make sure no OpenRGB GUI/server holds the devices before we start.
    ///
    /// A running OpenRGB has the controller open and our CLI calls would fight
    /// it, so quiet mode closes it automatically. `rgb.kill_running = false`
    /// restores the old behaviour (skip RGB with an explanation).
    fn prepare_rgb(&mut self) -> bool {
        let Some(proc) = gui_or_server_running() else {
            return true;
        };
        if !self.config.rgb.kill_running {
            self.rgb_error = Some(format!(
                "OpenRGB уже запущен ({proc}); закройте GUI и повторите"
            ));
            return false;
        }
        self.log("info", format!("закрываю запущенный OpenRGB ({proc})"));
        match stop_openrgb_gui(Duration::from_secs(3)) {
            Ok(count) => {
                self.rgb_error = None;
                self.log("info", format!("OpenRGB закрыт (процессов: {count})"));
                true
            }
            Err(err) => {
                self.rgb_error = Some(format!("не удалось закрыть OpenRGB: {err}"));
                self.log("warn", format!("не удалось закрыть OpenRGB: {err}"));
                false
            }
        }
    }

    fn queue_rgb_baseline(&mut self) {
        if self.rgb_pending.is_some() {
            return;
        }
        if !self.prepare_rgb() {
            return;
        }
        let profile = self.config.rgb.baseline_profile.clone();
        if self.rgb.send(RgbJob::SaveBaseline { profile }) {
            self.rgb_pending = Some(PendingRgb::Baseline);
            self.log("info", "сохраняю профиль подсветки quietpc-before");
        }
    }

    fn queue_rgb_off(&mut self) {
        if self.rgb_pending.is_some() {
            return;
        }
        if !self.prepare_rgb() {
            self.rgb_retry_at = Some(Instant::now() + Duration::from_secs(60));
            return;
        }
        let mut exclude = self.config.rgb.exclude.clone();
        exclude.extend(self.settings.rgb_excluded.iter().cloned());
        exclude.sort();
        exclude.dedup();
        if self.rgb.send(RgbJob::Off { exclude }) {
            self.rgb_pending = Some(PendingRgb::Off);
            self.log("info", "выключаю RGB-подсветку через OpenRGB");
        }
    }

    fn queue_rgb_restore(&mut self) {
        if self.rgb_pending.is_some() {
            return;
        }
        if let Some(proc) = gui_or_server_running() {
            self.rgb_error = Some(format!(
                "OpenRGB уже запущен ({proc}); закройте GUI и повторите"
            ));
            return;
        }
        let profile = self.config.rgb.baseline_profile.clone();
        if self.rgb.send(RgbJob::Restore { profile }) {
            self.rgb_pending = Some(PendingRgb::Restore);
            self.log("info", "восстанавливаю подсветку из профиля quietpc-before");
        }
    }

    fn poll_rgb(&mut self) {
        while let Some(result) = self.rgb.try_recv() {
            self.rgb_pending = None;
            match result {
                RgbResult::Off(report) => {
                    self.rgb_devices = report.devices.iter().map(|d| d.name.clone()).collect();
                    let ok = report.ok_count();
                    self.rgb_last_action = Some(report.summary());
                    if let Some(err) = report.error {
                        self.rgb_error = Some(err);
                    } else {
                        self.rgb_error = None;
                    }
                    if ok > 0 {
                        self.state.rgb_off_applied = true;
                        self.rgb_retry_at = None;
                    } else {
                        self.rgb_retry_at = Some(Instant::now() + Duration::from_secs(60));
                    }
                    self.save_state();
                    self.log(
                        if ok > 0 { "info" } else { "warn" },
                        format!("RGB: {}", self.rgb_last_action.clone().unwrap_or_default()),
                    );
                }
                RgbResult::Restored(result) => match result {
                    Ok(()) => {
                        self.state.rgb_off_applied = false;
                        self.rgb_error = None;
                        self.rgb_last_action = Some("подсветка восстановлена".into());
                        self.save_state();
                        self.log("info", "RGB: подсветка восстановлена");
                    }
                    Err(err) => {
                        self.rgb_error = Some(err.clone());
                        self.log("error", format!("RGB: восстановление: {err}"));
                    }
                },
                RgbResult::Baseline(result) => {
                    match result {
                        Ok(()) => {
                            self.state.rgb_baseline_saved = true;
                            self.rgb_error = None;
                            self.rgb_last_action = Some("профиль подсветки сохранён".into());
                            self.save_state();
                            self.log("info", "RGB: профиль quietpc-before сохранён");
                            if self.active {
                                self.queue_rgb_off();
                            }
                        }
                        Err(err) => {
                            self.rgb_error = Some(err.clone());
                            self.log(
                            "error",
                            format!("RGB: не удалось сохранить профиль, подсветка не выключена: {err}"),
                        );
                        }
                    }
                }
            }
        }
    }

    fn shutdown(&mut self) {
        if self.active {
            self.deactivate();
        }
        // Give an in-flight RGB restore a chance to finish.
        for _ in 0..80 {
            if self.rgb_pending.is_none() {
                break;
            }
            self.poll_rgb();
            thread::sleep(Duration::from_millis(100));
        }
        self.state.active = false;
        self.save_state();
        self.log("info", "демон остановлен");
    }

    fn save_state(&mut self) {
        if let Err(err) = self.state.save_atomic(&self.state_path) {
            log::error!("не удалось сохранить состояние: {err}");
        }
    }

    fn log(&mut self, level: &str, message: impl Into<String>) {
        self.logs.push(level, message.into());
    }

    fn snapshot(&self) -> Snapshot {
        let channels = self.fans.snapshot(&self.temps);
        self.build_snapshot(channels)
    }

    fn refresh_snapshot(&mut self) {
        let channels = self.fans.snapshot(&self.temps);
        let snapshot = self.build_snapshot(channels);
        if let Ok(mut guard) = self.snapshot.write() {
            *guard = snapshot;
        }
    }

    fn build_snapshot(&self, channels: Vec<ChannelSnapshot>) -> Snapshot {
        let rgb = RgbSnapshot {
            enabled: self.config.rgb.enabled,
            devices: self.rgb_devices.clone(),
            excluded: {
                let mut v = self.config.rgb.exclude.clone();
                v.extend(self.settings.rgb_excluded.iter().cloned());
                v.sort();
                v.dedup();
                v
            },
            off_applied: self.state.rgb_off_applied,
            baseline_saved: self.state.rgb_baseline_saved,
            pending: self.rgb_pending.is_some(),
            error: self.rgb_error.clone(),
            last_action: self.rgb_last_action.clone(),
        };
        let last_error = self
            .last_error
            .clone()
            .or_else(|| self.fans.last_error().map(str::to_string))
            .or_else(|| self.rgb_error.clone())
            .or_else(|| self.power_snap.error.clone());
        Snapshot {
            version: PROTOCOL_VERSION,
            active: self.active,
            phase: self.phase.clone(),
            uptime_secs: self.started.elapsed().as_secs(),
            temps: self.temps.clone(),
            channels,
            rgb,
            power: self.power_snap.clone(),
            settings: self.settings.clone(),
            logs: self.logs.entries(),
            last_error,
            socket_path: self.config.daemon.socket_path.display().to_string(),
            config_path: self.config_path.display().to_string(),
        }
    }
}

struct RingLog {
    entries: VecDeque<LogEntry>,
}

impl RingLog {
    fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(200),
        }
    }

    fn push(&mut self, level: &str, message: String) {
        match level {
            "error" => log::error!("{message}"),
            "warn" => log::warn!("{message}"),
            _ => log::info!("{message}"),
        }
        self.entries.push_back(LogEntry {
            time: Local::now().format("%H:%M:%S").to_string(),
            level: level.to_string(),
            message,
        });
        while self.entries.len() > 200 {
            self.entries.pop_front();
        }
    }

    fn entries(&self) -> Vec<LogEntry> {
        self.entries.iter().cloned().collect()
    }
}

pub fn run(config: crate::config::Config, config_path: std::path::PathBuf) -> Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        bail!("демону нужен root: запустите через systemd или sudo quietpc daemon");
    }

    let state_dir = config.daemon.state_dir.clone();
    fs::create_dir_all(&state_dir).with_context(|| format!("создание {}", state_dir.display()))?;
    let state_path = state_dir.join("state.json");
    let settings_path = state_dir.join("settings.json");

    let mut state = PersistentState::load(&state_path)?;
    let was_active = state.active;
    let boot_changed = state.reconcile_boot(&boot_id());
    if boot_changed {
        if was_active {
            log::warn!("состояние прошлой загрузки не применяю: BIOS — безопасная база");
        }
        if config.daemon.resume_on_boot && was_active {
            state.active = true;
            state.fan_originals.clear();
            state.power_backup = None;
        }
        state.save_atomic(&state_path)?;
    }

    let settings = Settings::load(&settings_path)?;
    let snapshot = Arc::new(RwLock::new(empty_snapshot(
        &config,
        &config_path,
        &settings,
    )));
    let controller = Controller::new(
        config.clone(),
        config_path,
        state,
        settings,
        snapshot.clone(),
    );
    let initial = controller.snapshot();
    if let Ok(mut guard) = snapshot.write() {
        *guard = initial;
    }

    let (tx, rx) = mpsc::channel();
    let controller_thread = thread::Builder::new()
        .name("quietpc-controller".into())
        .spawn(move || controller.run(rx))
        .context("не удалось запустить контроллер")?;

    let listener = ipc::bind_listener(
        &config.daemon.socket_path,
        config.daemon.allowed_uid,
        config.daemon.allowed_gid,
    )?;
    listener.set_nonblocking(true)?;
    log::info!(
        "quietpc daemon запущен, сокет {}",
        config.daemon.socket_path.display()
    );

    let term = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGTERM, term.clone())?;
    signal_hook::flag::register(signal_hook::consts::SIGINT, term.clone())?;

    while !term.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                let tx = tx.clone();
                let snapshot = snapshot.clone();
                let allowed_uid = config.daemon.allowed_uid;
                thread::Builder::new()
                    .name("quietpc-client".into())
                    .spawn(move || serve_client(stream, allowed_uid, tx, snapshot))
                    .ok();
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(100));
            }
            Err(err) => {
                log::warn!("accept: {err}");
                thread::sleep(Duration::from_millis(200));
            }
        }
    }

    let _ = tx.send(Command::Shutdown);
    let _ = controller_thread.join();
    let _ = fs::remove_file(&config.daemon.socket_path);
    log::info!("quietpc daemon остановлен");
    Ok(())
}

fn serve_client(
    mut stream: std::os::unix::net::UnixStream,
    allowed_uid: u32,
    tx: Sender<Command>,
    snapshot: Arc<RwLock<Snapshot>>,
) {
    let uid = match ipc::peer_uid(&stream) {
        Ok(uid) => uid,
        Err(err) => {
            let _ = ipc::write_response(&mut stream, &Response::err(format!("peercred: {err}")));
            return;
        }
    };
    if uid != allowed_uid {
        let _ = ipc::write_response(
            &mut stream,
            &Response::err(format!(
                "доступ запрещён: uid {uid}, разрешён только {allowed_uid}"
            )),
        );
        return;
    }

    let request = match ipc::read_request(&stream) {
        Ok(request) => request,
        Err(err) => {
            let _ = ipc::write_response(&mut stream, &Response::err(err.to_string()));
            return;
        }
    };

    use crate::protocol::Request;
    let response = match request {
        Request::Ping => Response::empty(),
        Request::Status => match snapshot.read() {
            Ok(guard) => Response::ok(guard.clone()),
            Err(_) => Response::err("снимок состояния недоступен"),
        },
        Request::On => command(&tx, Command::On),
        Request::Off => command(&tx, Command::Off),
        Request::Toggle => command(&tx, Command::Toggle),
        Request::Probe => command(&tx, Command::Probe),
        Request::SetSettings { settings } => command(&tx, Command::SetSettings(settings)),
        Request::TestFan {
            id,
            duty,
            mode,
            seconds,
        } => {
            if id.trim().is_empty() {
                Response::err("пустой id канала")
            } else {
                command(
                    &tx,
                    Command::TestFan {
                        id,
                        duty,
                        mode,
                        seconds,
                    },
                )
            }
        }
        Request::SaveRgbBaseline => command(&tx, Command::SaveRgbBaseline),
        Request::Shutdown => command(&tx, Command::Shutdown),
    };
    let _ = ipc::write_response(&mut stream, &response);
}

fn command(tx: &Sender<Command>, command: Command) -> Response {
    match tx.send(command) {
        Ok(()) => Response::empty(),
        Err(err) => Response::err(format!("демон не принимает команды: {err}")),
    }
}

fn empty_snapshot(
    config: &crate::config::Config,
    config_path: &std::path::Path,
    settings: &Settings,
) -> Snapshot {
    Snapshot {
        version: PROTOCOL_VERSION,
        active: false,
        phase: "off".into(),
        uptime_secs: 0,
        temps: Temps::default(),
        channels: Vec::new(),
        rgb: RgbSnapshot {
            enabled: config.rgb.enabled,
            excluded: config.rgb.exclude.clone(),
            ..RgbSnapshot::default()
        },
        power: PowerSnapshot::default(),
        settings: settings.clone(),
        logs: Vec::new(),
        last_error: None,
        socket_path: config.daemon.socket_path.display().to_string(),
        config_path: config_path.display().to_string(),
    }
}
