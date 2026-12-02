use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
    MouseButton, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{Frame, Terminal};

use crate::config::{ChannelSetting, FanMode, FanRole, Settings};
use crate::ipc;
use crate::protocol::{ChannelSnapshot, Request, Response, Snapshot};

const MENU: [&str; 8] = [
    "Статус",
    "Включить режим",
    "Выключить режим",
    "Вентиляторы",
    "RGB",
    "Питание",
    "Журнал",
    "Выход",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Main,
    Fans,
    Rgb,
    Power,
    Logs,
}

struct Client {
    tx: Sender<Request>,
    rx: Receiver<Result<Response, String>>,
}

impl Client {
    fn new(socket: PathBuf) -> Self {
        let (request_tx, request_rx) = mpsc::channel::<Request>();
        let (response_tx, response_rx) = mpsc::channel::<Result<Response, String>>();
        thread::Builder::new()
            .name("quietpc-tui-ipc".into())
            .spawn(move || {
                while let Ok(request) = request_rx.recv() {
                    let result = ipc::request(&socket, &request, Duration::from_secs(35))
                        .map_err(|e| e.to_string());
                    if response_tx.send(result).is_err() {
                        break;
                    }
                }
            })
            .ok();
        Self {
            tx: request_tx,
            rx: response_rx,
        }
    }

    fn send(&self, request: Request) -> bool {
        self.tx.send(request).is_ok()
    }

    fn try_recv(&self) -> Option<Result<Response, String>> {
        self.rx.try_recv().ok()
    }
}

struct App {
    screen: Screen,
    menu: usize,
    selected: usize,
    snapshot: Option<Snapshot>,
    settings: Option<Settings>,
    client: Client,
    status_pending: bool,
    last_status: Instant,
    error: Option<String>,
    message: Option<String>,
    confirm_off: bool,
    help: bool,
    quit: bool,
    log_scroll: usize,
}

impl App {
    fn new(socket: PathBuf) -> Self {
        Self {
            screen: Screen::Main,
            menu: 0,
            selected: 0,
            snapshot: None,
            settings: None,
            client: Client::new(socket),
            status_pending: false,
            last_status: Instant::now() - Duration::from_secs(5),
            error: None,
            message: None,
            confirm_off: false,
            help: false,
            quit: false,
            log_scroll: 0,
        }
    }

    fn send(&mut self, request: Request) {
        if !self.client.send(request) {
            self.error = Some("не удалось отправить запрос демону".into());
        }
    }

    fn request_status(&mut self) {
        if !self.status_pending {
            self.status_pending = self.client.send(Request::Status);
            self.last_status = Instant::now();
        }
    }

    fn poll(&mut self) {
        while let Some(result) = self.client.try_recv() {
            self.status_pending = false;
            match result {
                Ok(response) => {
                    if let Some(data) = response.data {
                        match serde_json::from_value::<Snapshot>(data) {
                            Ok(snapshot) => {
                                if self.settings.is_none() {
                                    self.settings = Some(snapshot.settings.clone());
                                }
                                if self.screen == Screen::Main || self.screen == Screen::Logs {
                                    self.settings = Some(snapshot.settings.clone());
                                }
                                self.snapshot = Some(snapshot);
                                self.error = None;
                            }
                            Err(err) => self.error = Some(format!("некорректный статус: {err}")),
                        }
                    }
                }
                Err(err) => self.error = Some(err),
            }
        }
    }

    fn settings_mut(&mut self) -> &mut Settings {
        if self.settings.is_none() {
            self.settings = Some(
                self.snapshot
                    .as_ref()
                    .map(|s| s.settings.clone())
                    .unwrap_or_default(),
            );
        }
        self.settings.as_mut().expect("settings initialized")
    }

    fn active(&self) -> bool {
        self.snapshot.as_ref().map(|s| s.active).unwrap_or(false)
    }

    fn channels(&self) -> &[ChannelSnapshot] {
        self.snapshot
            .as_ref()
            .map(|s| s.channels.as_slice())
            .unwrap_or(&[])
    }

    fn selected_channel(&self) -> Option<&ChannelSnapshot> {
        self.channels().get(self.selected)
    }

    fn handle_key(&mut self, key: crossterm::event::KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if self.help {
            self.help = false;
            return;
        }
        if self.confirm_off {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    self.confirm_off = false;
                    self.send(Request::Off);
                    self.message = Some("выключаю режим…".into());
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.confirm_off = false;
                }
                _ => {}
            }
            return;
        }

        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.quit = true;
            return;
        }
        if key.code == KeyCode::Char('?') {
            self.help = true;
            return;
        }

        match self.screen {
            Screen::Main => self.handle_main_key(key.code),
            Screen::Fans => self.handle_fans_key(key.code),
            Screen::Rgb => self.handle_rgb_key(key.code),
            Screen::Power => self.handle_power_key(key.code),
            Screen::Logs => self.handle_logs_key(key.code),
        }
    }

    fn handle_main_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.menu = self.menu.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.menu = (self.menu + 1).min(MENU.len() - 1);
            }
            KeyCode::Enter | KeyCode::Char(' ') => match self.menu {
                0 => self.screen = Screen::Main,
                1 => {
                    self.send(Request::On);
                    self.message = Some("включаю тихий режим…".into());
                }
                2 => {
                    if self.active() {
                        self.confirm_off = true;
                    } else {
                        self.message = Some("режим уже выключен".into());
                    }
                }
                3 => {
                    self.screen = Screen::Fans;
                    self.selected = 0;
                }
                4 => {
                    self.screen = Screen::Rgb;
                    self.selected = 0;
                }
                5 => {
                    self.screen = Screen::Power;
                }
                6 => {
                    self.screen = Screen::Logs;
                    self.log_scroll = 0;
                }
                7 => self.quit = true,
                _ => {}
            },
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('r') => {
                self.send(Request::On);
                self.message = Some("включаю тихий режим…".into());
            }
            KeyCode::Char('o') if self.active() => self.confirm_off = true,
            _ => {}
        }
    }

    fn handle_fans_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = Screen::Main,
            KeyCode::Up | KeyCode::Char('k') => {
                self.selected = self.selected.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let len = self.channels().len();
                if len > 0 {
                    self.selected = (self.selected + 1).min(len - 1);
                }
            }
            KeyCode::Char(' ') => {
                if let Some(channel) = self.selected_channel().cloned() {
                    let id = channel.id.clone();
                    let enabled = channel.enabled;
                    let entry = self.entry(&id);
                    entry.enabled = !enabled;
                }
            }
            KeyCode::Char('r') => {
                if let Some(channel) = self.selected_channel().cloned() {
                    let id = channel.id.clone();
                    let role = parse_role(&channel.role);
                    let entry = self.entry(&id);
                    entry.role = role.cycle();
                    entry.enabled = entry.role != FanRole::Ignore;
                }
            }
            KeyCode::Char('p') => {
                if let Some(channel) = self.selected_channel().cloned() {
                    let id = channel.id.clone();
                    let preset = parse_preset(&channel.preset);
                    let entry = self.entry(&id);
                    entry.preset = preset.cycle();
                }
            }
            KeyCode::Char('+') | KeyCode::Char('=') => {
                if let Some(channel) = self.selected_channel().cloned() {
                    let id = channel.id.clone();
                    let current = channel.min_pwm;
                    let entry = self.entry(&id);
                    entry.min_pwm = Some(current.saturating_add(13));
                }
            }
            KeyCode::Char('-') => {
                if let Some(channel) = self.selected_channel().cloned() {
                    let id = channel.id.clone();
                    let current = channel.min_pwm;
                    let entry = self.entry(&id);
                    entry.min_pwm = Some(current.saturating_sub(13));
                }
            }
            KeyCode::Char('m') => {
                if let Some(channel) = self.selected_channel().cloned() {
                    let id = channel.id.clone();
                    let mode = parse_mode(&channel.mode);
                    let entry = self.entry(&id);
                    entry.mode = mode.cycle();
                }
            }
            KeyCode::Char('t') => {
                if let Some(channel) = self.selected_channel().cloned() {
                    let id = channel.id.clone();
                    let mode = self
                        .settings
                        .as_ref()
                        .and_then(|s| s.channels.get(&id))
                        .map(|s| s.mode)
                        .unwrap_or_else(|| parse_mode(&channel.mode));
                    self.send(Request::TestFan {
                        id,
                        duty: None,
                        mode: Some(mode),
                        seconds: None,
                    });
                    self.message = Some(format!(
                        "тест {}: 100% на 3 секунды (режим {})",
                        channel.label,
                        mode.as_str()
                    ));
                }
            }
            KeyCode::Char('s') => {
                if let Some(settings) = self.settings.clone() {
                    self.send(Request::SetSettings { settings });
                    self.message = Some("настройки отправлены".into());
                    self.screen = Screen::Main;
                }
            }
            _ => {}
        }
    }

    fn handle_rgb_key(&mut self, code: KeyCode) {
        let devices = self
            .snapshot
            .as_ref()
            .map(|s| s.rgb.devices.clone())
            .unwrap_or_default();
        match code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = Screen::Main,
            KeyCode::Up | KeyCode::Char('k') => {
                self.selected = self.selected.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if !devices.is_empty() {
                    self.selected = (self.selected + 1).min(devices.len() - 1);
                }
            }
            KeyCode::Char(' ') => {
                if let Some(name) = devices.get(self.selected).cloned() {
                    let settings = self.settings_mut();
                    if let Some(pos) = settings.rgb_excluded.iter().position(|e| e == &name) {
                        settings.rgb_excluded.remove(pos);
                    } else {
                        settings.rgb_excluded.push(name);
                    }
                }
            }
            KeyCode::Char('b') => {
                self.send(Request::SaveRgbBaseline);
                self.message = Some("запоминаю текущую подсветку…".into());
            }
            KeyCode::Char('s') => {
                if let Some(settings) = self.settings.clone() {
                    self.send(Request::SetSettings { settings });
                    self.message = Some("настройки RGB отправлены".into());
                    self.screen = Screen::Main;
                }
            }
            _ => {}
        }
    }

    fn handle_power_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = Screen::Main,
            KeyCode::Up | KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('k') => {
                self.selected = if self.selected == 0 { 1 } else { 0 };
            }
            KeyCode::Char(' ') => {
                let selected = self.selected;
                let settings = self.settings_mut();
                if selected == 0 {
                    settings.power_cpu = !settings.power_cpu;
                } else {
                    settings.power_gpu = !settings.power_gpu;
                }
            }
            KeyCode::Char('s') => {
                if let Some(settings) = self.settings.clone() {
                    self.send(Request::SetSettings { settings });
                    self.message = Some("настройки питания отправлены".into());
                    self.screen = Screen::Main;
                }
            }
            _ => {}
        }
    }

    fn handle_logs_key(&mut self, code: KeyCode) {
        let len = self.snapshot.as_ref().map(|s| s.logs.len()).unwrap_or(0);
        match code {
            KeyCode::Esc | KeyCode::Char('q') => self.screen = Screen::Main,
            KeyCode::Up | KeyCode::Char('k') => {
                self.log_scroll = self.log_scroll.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.log_scroll = (self.log_scroll + 1).min(len.saturating_sub(1));
            }
            _ => {}
        }
    }

    fn entry(&mut self, id: &str) -> &mut ChannelSetting {
        let settings = self.settings_mut();
        settings.channels.entry(id.to_string()).or_default()
    }

    fn handle_mouse(&mut self, mouse: crossterm::event::MouseEvent) {
        if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
            return;
        }
        if self.screen != Screen::Main || self.help || self.confirm_off {
            return;
        }
        if mouse.column < 30 && mouse.row >= 4 && mouse.row < 4 + MENU.len() as u16 {
            self.menu = (mouse.row - 4) as usize;
        }
    }
}

fn parse_role(value: &str) -> FanRole {
    match value {
        "cpu" => FanRole::Cpu,
        "gpu" => FanRole::Gpu,
        "ignore" => FanRole::Ignore,
        _ => FanRole::Case,
    }
}

fn parse_preset(value: &str) -> crate::config::CurvePreset {
    match value {
        "баланс" | "balanced" => crate::config::CurvePreset::Balanced,
        "производительность" | "performance" => {
            crate::config::CurvePreset::Performance
        }
        _ => crate::config::CurvePreset::Silent,
    }
}

fn parse_mode(value: &str) -> FanMode {
    match value {
        "pwm" => FanMode::Pwm,
        "dc" => FanMode::Dc,
        _ => FanMode::Auto,
    }
}

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            std::io::stdout(),
            LeaveAlternateScreen,
            DisableMouseCapture,
            crossterm::cursor::Show
        );
    }
}

pub fn run(socket: PathBuf) -> Result<()> {
    enable_raw_mode()?;
    let mut stdout = std::io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        crossterm::cursor::Hide
    )?;
    let _guard = TerminalGuard;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let mut app = App::new(socket);
    let mut last_tick = Instant::now();

    while !app.quit {
        if event::poll(Duration::from_millis(200))? {
            match event::read()? {
                Event::Key(key) => app.handle_key(key),
                Event::Mouse(mouse) => app.handle_mouse(mouse),
                Event::Resize(_, _) => {}
                _ => {}
            }
        }

        if last_tick.elapsed() >= Duration::from_secs(1) {
            app.request_status();
            last_tick = Instant::now();
        }
        app.poll();
        terminal.draw(|frame| draw(frame, &mut app))?;
    }

    Ok(())
}

fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(area);

    draw_header(frame, outer[0], app);

    let body = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(28), Constraint::Min(10)])
        .split(outer[1]);
    draw_menu(frame, body[0], app);
    match app.screen {
        Screen::Main => draw_dashboard(frame, body[1], app),
        Screen::Fans => draw_fans(frame, body[1], app),
        Screen::Rgb => draw_rgb(frame, body[1], app),
        Screen::Power => draw_power(frame, body[1], app),
        Screen::Logs => draw_logs(frame, body[1], app),
    }
    draw_footer(frame, outer[2], app);

    if app.confirm_off {
        draw_confirm(
            frame,
            area,
            "Выключить тихий режим?",
            "Подсветка, вентиляторы и питание вернутся к заводским настройкам.",
        );
    }
    if app.help {
        draw_help(frame, area);
    }
}

fn draw_header(frame: &mut Frame, area: Rect, app: &App) {
    let active = app.active();
    let phase = app
        .snapshot
        .as_ref()
        .map(|s| s.phase.as_str())
        .unwrap_or("нет связи");
    let status = if active { "ВКЛ" } else { "ВЫКЛ" };
    let color = if active {
        Color::Green
    } else {
        Color::DarkGray
    };
    let mut spans = vec![
        Span::styled(
            " QUIETPC ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(
            format!("РЕЖИМ: {status} "),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("[{phase}]  "), Style::default().fg(Color::DarkGray)),
    ];
    if let Some(snapshot) = &app.snapshot {
        if let Some(cpu) = snapshot.temps.cpu_c {
            spans.push(Span::styled(
                format!("CPU {cpu:.0}°C  "),
                Style::default().fg(temp_color(cpu)),
            ));
        }
        if let Some(gpu) = snapshot.temps.gpu_c() {
            spans.push(Span::styled(
                format!("GPU {gpu:.0}°C  "),
                Style::default().fg(temp_color(gpu)),
            ));
        }
        if let Some(err) = &app.error {
            spans.push(Span::styled(
                format!("⚠ {err}"),
                Style::default().fg(Color::Red),
            ));
        }
    } else if let Some(err) = &app.error {
        spans.push(Span::styled(
            format!("⚠ {err}"),
            Style::default().fg(Color::Red),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_menu(frame: &mut Frame, area: Rect, app: &App) {
    let items: Vec<ListItem> = MENU
        .iter()
        .map(|item| ListItem::new(format!(" {item}")))
        .collect();
    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::DarkGray))
                .title(" меню "),
        )
        .highlight_style(
            Style::default()
                .bg(Color::Cyan)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("›");
    let mut state = ListState::default();
    state.select(Some(app.menu));
    frame.render_stateful_widget(list, area, &mut state);
}

fn draw_dashboard(frame: &mut Frame, area: Rect, app: &App) {
    let snapshot = match &app.snapshot {
        Some(snapshot) => snapshot,
        None => {
            frame.render_widget(
                Paragraph::new(Text::from(vec![
                    Line::from("Нет связи с демоном."),
                    Line::from("Проверьте: systemctl status quietpc"),
                    Line::from("Установка: sudo ./scripts/install.sh"),
                ]))
                .block(Block::default().borders(Borders::ALL).title(" статус "))
                .wrap(Wrap { trim: false }),
                area,
            );
            return;
        }
    };

    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(vec![
        Span::styled("Режим: ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            if snapshot.active {
                "активен"
            } else {
                "выключен"
            },
            Style::default()
                .fg(if snapshot.active {
                    Color::Green
                } else {
                    Color::Gray
                })
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!("   фаза: {}", snapshot.phase)),
        Span::raw(format!(
            "   uptime: {}",
            format_duration(snapshot.uptime_secs)
        )),
    ]));
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled("Температуры: ", Style::default().fg(Color::DarkGray)),
        Span::raw(format!(
            "CPU {}   GPU {} / {}   NVMe {}   плата {}",
            fmt_temp(snapshot.temps.cpu_c),
            fmt_temp(snapshot.temps.gpu_edge_c),
            fmt_temp(snapshot.temps.gpu_junction_c),
            fmt_temp(snapshot.temps.nvme_c),
            fmt_temp(snapshot.temps.board_c),
        )),
    ]));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Вентиляторы:",
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )));
    if snapshot.channels.is_empty() {
        lines.push(Line::from(Span::styled(
            "  каналы не найдены — корпусные/CPU остаются на BIOS",
            Style::default().fg(Color::Yellow),
        )));
    }
    for channel in &snapshot.channels {
        let color = if channel.released {
            Color::Red
        } else if channel.enabled {
            Color::Green
        } else {
            Color::DarkGray
        };
        lines.push(Line::from(vec![
            Span::styled("  ● ", Style::default().fg(color)),
            Span::raw(format!("{:<24}", truncate(&channel.label, 24))),
            Span::raw(format!(
                " {:>4}%  {:>6} rpm  {:>5}  {}",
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
            )),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled("RGB: ", Style::default().fg(Color::Cyan)),
        Span::raw(if snapshot.rgb.off_applied {
            "выключено".to_string()
        } else if snapshot.rgb.pending {
            "применяется…".to_string()
        } else {
            "включено".to_string()
        }),
        Span::raw(format!(
            "   устройств: {}   профиль сохранён: {}",
            snapshot.rgb.devices.len(),
            if snapshot.rgb.baseline_saved {
                "да"
            } else {
                "нет"
            }
        )),
    ]));
    if let Some(err) = &snapshot.rgb.error {
        lines.push(Line::from(Span::styled(
            format!("  RGB: {err}"),
            Style::default().fg(Color::Red),
        )));
    }
    lines.push(Line::from(vec![
        Span::styled("Питание: ", Style::default().fg(Color::Cyan)),
        Span::raw(format!(
            "PPD {}   governor {}   GPU {}",
            snapshot.power.ppd_profile.as_deref().unwrap_or("—"),
            snapshot.power.governor.as_deref().unwrap_or("—"),
            snapshot.power.gpu_level.as_deref().unwrap_or("—"),
        )),
    ]));
    if let Some(err) = &snapshot.power.error {
        lines.push(Line::from(Span::styled(
            format!("  питание: {err}"),
            Style::default().fg(Color::Red),
        )));
    }
    if let Some(err) = &snapshot.last_error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("⚠ {err}"),
            Style::default().fg(Color::Red),
        )));
    }
    if let Some(msg) = &app.message {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            msg.clone(),
            Style::default().fg(Color::Yellow),
        )));
    }

    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .block(Block::default().borders(Borders::ALL).title(" статус "))
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn draw_fans(frame: &mut Frame, area: Rect, app: &App) {
    let channels = app.channels();
    let mut lines = Vec::new();
    lines.push(Line::from(
        "↑/↓ выбор  space вкл/выкл  r роль  p пресет  m режим (авто/pwm/dc)  +/- минимум  t тест  s сохранить",
    ));
    lines.push(Line::from(""));
    if channels.is_empty() {
        lines.push(Line::from(Span::styled(
            "Каналы не найдены. Нажмите 'p' на главном экране (диагностика) или проверьте BIOS.",
            Style::default().fg(Color::Yellow),
        )));
    }
    for (idx, channel) in channels.iter().enumerate() {
        let selected = idx == app.selected;
        let style = if selected {
            Style::default()
                .bg(Color::Cyan)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        let setting = app
            .settings
            .as_ref()
            .and_then(|s| s.channels.get(&channel.id));
        let min_pwm = setting.and_then(|s| s.min_pwm).unwrap_or(channel.min_pwm);
        let mode = setting
            .map(|s| s.mode)
            .unwrap_or_else(|| parse_mode(&channel.mode));
        let live_mode = channel
            .mode_value
            .map(|v| if v == 0 { "DC" } else { "PWM" })
            .unwrap_or("—");
        lines.push(Line::from(vec![
            Span::styled(format!(" {:<24}", truncate(&channel.label, 24)), style),
            Span::raw(format!(
                " {:>4}  min {:>3}  max {:>3}  {}  {}  режим {} ({})",
                channel.role,
                pct(min_pwm),
                pct(channel.max_pwm),
                channel.preset,
                channel.temp_source,
                mode.as_str(),
                live_mode,
            )),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Изменения применяются после 's'. Тест временно включает 100% на 3 секунды.",
        Style::default().fg(Color::DarkGray),
    )));
    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" вентиляторы "),
            )
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn draw_rgb(frame: &mut Frame, area: Rect, app: &App) {
    let snapshot = app.snapshot.as_ref();
    let devices = snapshot.map(|s| s.rgb.devices.clone()).unwrap_or_default();
    let excluded = app
        .settings
        .as_ref()
        .map(|s| s.rgb_excluded.clone())
        .unwrap_or_default();
    let mut lines = Vec::new();
    lines.push(Line::from(
        "↑/↓ выбор  space исключить  b запомнить текущую подсветку  s сохранить",
    ));
    lines.push(Line::from(""));
    if devices.is_empty() {
        lines.push(Line::from(Span::styled(
            "Устройства ещё не обнаружены. Включите режим или нажмите 'p' для диагностики.",
            Style::default().fg(Color::Yellow),
        )));
    }
    for (idx, device) in devices.iter().enumerate() {
        let selected = idx == app.selected;
        let is_excluded = excluded.iter().any(|e| device.contains(e));
        let style = if selected {
            Style::default()
                .bg(Color::Cyan)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD)
        } else if is_excluded {
            Style::default().fg(Color::DarkGray)
        } else {
            Style::default()
        };
        lines.push(Line::from(vec![Span::styled(
            format!(" {} {}", if is_excluded { "○" } else { "●" }, device),
            style,
        )]));
    }
    if let Some(snapshot) = snapshot {
        lines.push(Line::from(""));
        lines.push(Line::from(format!(
            "Профиль quietpc-before: {}   подсветка: {}",
            if snapshot.rgb.baseline_saved {
                "сохранён"
            } else {
                "не сохранён"
            },
            if snapshot.rgb.off_applied {
                "выключена"
            } else {
                "включена"
            },
        )));
        if let Some(err) = &snapshot.rgb.error {
            lines.push(Line::from(Span::styled(
                err.clone(),
                Style::default().fg(Color::Red),
            )));
        }
    }
    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .block(Block::default().borders(Borders::ALL).title(" RGB "))
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn draw_power(frame: &mut Frame, area: Rect, app: &App) {
    let settings = app.settings.clone().unwrap_or_default();
    let snapshot = app.snapshot.as_ref();
    let mut lines = Vec::new();
    lines.push(Line::from("↑/↓ выбор  space переключить  s сохранить"));
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled(
            format!(
                " {} CPU: power-saver",
                if app.selected == 0 { "›" } else { " " }
            ),
            Style::default().fg(if settings.power_cpu {
                Color::Green
            } else {
                Color::DarkGray
            }),
        ),
        Span::raw(if settings.power_cpu {
            "  [вкл]"
        } else {
            "  [выкл]"
        }),
    ]));
    lines.push(Line::from(vec![
        Span::styled(
            format!(" {} GPU: low", if app.selected == 1 { "›" } else { " " }),
            Style::default().fg(if settings.power_gpu {
                Color::Green
            } else {
                Color::DarkGray
            }),
        ),
        Span::raw(if settings.power_gpu {
            "  [вкл]"
        } else {
            "  [выкл]"
        }),
    ]));
    lines.push(Line::from(""));
    if let Some(snapshot) = snapshot {
        lines.push(Line::from(format!(
            "Текущий PPD: {}   governor: {}   GPU: {}",
            snapshot.power.ppd_profile.as_deref().unwrap_or("—"),
            snapshot.power.governor.as_deref().unwrap_or("—"),
            snapshot.power.gpu_level.as_deref().unwrap_or("—"),
        )));
        if let Some(err) = &snapshot.power.error {
            lines.push(Line::from(Span::styled(
                err.clone(),
                Style::default().fg(Color::Red),
            )));
        }
    }
    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .block(Block::default().borders(Borders::ALL).title(" питание "))
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn draw_logs(frame: &mut Frame, area: Rect, app: &App) {
    let logs = app
        .snapshot
        .as_ref()
        .map(|s| s.logs.clone())
        .unwrap_or_default();
    let mut lines: Vec<Line> = logs
        .iter()
        .rev()
        .skip(app.log_scroll)
        .take(area.height.saturating_sub(4) as usize)
        .map(|entry| {
            let color = match entry.level.as_str() {
                "error" => Color::Red,
                "warn" => Color::Yellow,
                _ => Color::Gray,
            };
            Line::from(vec![
                Span::styled(
                    format!("{} ", entry.time),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(format!("{:<5} ", entry.level), Style::default().fg(color)),
                Span::raw(entry.message.clone()),
            ])
        })
        .collect();
    if lines.is_empty() {
        lines.push(Line::from("Журнал пуст."));
    }
    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .block(Block::default().borders(Borders::ALL).title(" журнал "))
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn draw_footer(frame: &mut Frame, area: Rect, app: &App) {
    let text = match app.screen {
        Screen::Main => "↑/↓ выбор   Enter действие   ? помощь   q выход",
        Screen::Fans => {
            "↑/↓ выбор   space/r/p/+/- редактирование   t тест   s сохранить   Esc назад"
        }
        Screen::Rgb => "↑/↓ выбор   space исключить   b профиль   s сохранить   Esc назад",
        Screen::Power => "↑/↓ выбор   space переключить   s сохранить   Esc назад",
        Screen::Logs => "↑/↓ прокрутка   Esc назад",
    };
    let message = app
        .message
        .as_deref()
        .or(app.error.as_deref())
        .unwrap_or(text);
    let color = if app.error.is_some() {
        Color::Red
    } else {
        Color::DarkGray
    };
    frame.render_widget(
        Paragraph::new(Span::styled(message, Style::default().fg(color))),
        area,
    );
}

fn draw_confirm(frame: &mut Frame, area: Rect, title: &str, text: &str) {
    let popup = centered(area, 60, 7);
    frame.render_widget(Clear, popup);
    let paragraph = Paragraph::new(Text::from(vec![
        Line::from(text),
        Line::from(""),
        Line::from(Span::styled(
            "Enter/y — выключить   Esc/n — отмена",
            Style::default().fg(Color::Yellow),
        )),
    ]))
    .alignment(Alignment::Center)
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Yellow))
            .title(format!(" {title} ")),
    )
    .wrap(Wrap { trim: true });
    frame.render_widget(paragraph, popup);
}

fn draw_help(frame: &mut Frame, area: Rect) {
    let popup = centered(area, 72, 18);
    frame.render_widget(Clear, popup);
    let lines = vec![
        Line::from("QuietPC — супер-тихий режим"),
        Line::from(""),
        Line::from("Главное меню: Enter — действие, ↑/↓ — выбор."),
        Line::from("Включение: RGB off + тихие кривые + power-saver."),
        Line::from("Выключение: восстанавливает исходные PWM/PPD/RGB."),
        Line::from(""),
        Line::from("Вентиляторы: space включает канал, r меняет роль,"),
        Line::from("p — пресет, +/- — минимум, t — тест 100% на 3 сек."),
        Line::from("RGB: space исключает устройство из выключения."),
        Line::from("Питание: отдельные переключатели CPU/GPU."),
        Line::from(""),
        Line::from("CPU-вентилятор никогда не останавливается."),
        Line::from("Авария: 90°C CPU / 100°C GPU → 100%, затем авто."),
        Line::from(""),
        Line::from("Esc — закрыть помощь"),
    ];
    let paragraph = Paragraph::new(Text::from(lines)).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Cyan))
            .title(" помощь "),
    );
    frame.render_widget(paragraph, popup);
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect {
        x: area.x + (area.width.saturating_sub(width)) / 2,
        y: area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    }
}

fn fmt_temp(value: Option<f32>) -> String {
    value
        .map(|v| format!("{v:.0}°C"))
        .unwrap_or_else(|| "—".into())
}

fn temp_color(value: f32) -> Color {
    if value >= 90.0 {
        Color::Red
    } else if value >= 75.0 {
        Color::Yellow
    } else {
        Color::Green
    }
}

fn pct(pwm: u8) -> String {
    format!("{}%", (pwm as f32 / 2.55).round() as u8)
}

fn truncate(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    let mut s: String = value.chars().take(max.saturating_sub(1)).collect();
    s.push('…');
    s
}

fn format_duration(seconds: u64) -> String {
    let h = seconds / 3600;
    let m = (seconds % 3600) / 60;
    let s = seconds % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}
