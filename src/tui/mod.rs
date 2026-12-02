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
use ratatui::widgets::{
    Block, BorderType, Borders, Cell, Clear, Gauge, List, ListItem, ListState, Paragraph, Row,
    Sparkline, Table, TableState, Wrap,
};
use ratatui::{Frame, Terminal};

use crate::config::{ChannelSetting, FanMode, FanRole, Settings};
use crate::hardware::Temps;
use crate::ipc;
use crate::protocol::{ChannelSnapshot, Request, Response, Snapshot};

const HISTORY_LEN: usize = 90;

const ACCENT: Color = Color::Cyan;
const OK: Color = Color::Green;
const WARN: Color = Color::Yellow;
const ERR: Color = Color::Red;
const MUTED: Color = Color::DarkGray;
const TEXT: Color = Color::Gray;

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
    cpu_history: Vec<u64>,
    gpu_history: Vec<u64>,
    board_history: Vec<u64>,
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
            cpu_history: Vec::new(),
            gpu_history: Vec::new(),
            board_history: Vec::new(),
        }
    }

    fn record_history(&mut self, temps: &Temps) {
        push_series(&mut self.cpu_history, temps.cpu_c);
        push_series(&mut self.gpu_history, temps.gpu_c());
        push_series(&mut self.board_history, temps.board_c);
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
                                self.record_history(&snapshot.temps);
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
            Constraint::Length(2),
            Constraint::Min(8),
            Constraint::Length(1),
        ])
        .split(area);

    draw_header(frame, outer[0], app);

    if area.width >= 66 {
        let menu_width = if area.width >= 100 { 28 } else { 24 };
        let body = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(menu_width), Constraint::Min(24)])
            .split(outer[1]);
        draw_menu(frame, body[0], app);
        draw_screen(frame, body[1], app);
    } else {
        draw_screen(frame, outer[1], app);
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

fn draw_screen(frame: &mut Frame, area: Rect, app: &App) {
    match app.screen {
        Screen::Main => draw_dashboard(frame, area, app),
        Screen::Fans => draw_fans(frame, area, app),
        Screen::Rgb => draw_rgb(frame, area, app),
        Screen::Power => draw_power(frame, area, app),
        Screen::Logs => draw_logs(frame, area, app),
    }
}

fn draw_header(frame: &mut Frame, area: Rect, app: &App) {
    let active = app.active();
    let phase = app
        .snapshot
        .as_ref()
        .map(|s| s.phase.as_str())
        .unwrap_or("нет связи");
    let mut first = vec![
        Span::styled(" QuietPC ", fg_bold(ACCENT)),
        Span::styled("│", fg(MUTED)),
        Span::styled(if active { " ВКЛ " } else { " ВЫКЛ " }, mode_style(active)),
        Span::styled(format!("  {phase}"), fg(MUTED)),
    ];
    if let Some(snapshot) = &app.snapshot {
        first.push(Span::styled(
            format!("   ↑ {}", format_duration(snapshot.uptime_secs)),
            fg(MUTED),
        ));
    }
    if let Some(err) = &app.error {
        first.push(Span::styled(format!("   ⚠ {err}"), fg(ERR)));
    }

    let mut second = vec![Span::styled(" ", Style::default())];
    if let Some(snapshot) = &app.snapshot {
        push_temp(&mut second, "CPU", snapshot.temps.cpu_c);
        push_temp(&mut second, "GPU", snapshot.temps.gpu_c());
        push_temp(&mut second, "NVMe", snapshot.temps.nvme_c);
        push_temp(&mut second, "плата", snapshot.temps.board_c);
    } else {
        second.push(Span::styled(
            "нет связи с демоном — systemctl status quietpc",
            fg(WARN),
        ));
    }

    frame.render_widget(
        Paragraph::new(Text::from(vec![Line::from(first), Line::from(second)])),
        area,
    );
}

fn mode_style(active: bool) -> Style {
    if mono() {
        return Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED);
    }
    if active {
        Style::default()
            .bg(OK)
            .fg(Color::Black)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .bg(Color::DarkGray)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD)
    }
}

fn push_temp(spans: &mut Vec<Span<'static>>, label: &'static str, value: Option<f32>) {
    spans.push(Span::styled(format!("{label} "), fg(MUTED)));
    match value {
        Some(value) => spans.push(Span::styled(
            format!("{value:.0}°C"),
            fg_bold(temp_color(value)),
        )),
        None => spans.push(Span::styled("—", fg(MUTED))),
    }
    spans.push(Span::styled("   ", Style::default()));
}

fn draw_menu(frame: &mut Frame, area: Rect, app: &App) {
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(6), Constraint::Length(5)])
        .split(area);

    let items: Vec<ListItem> = MENU
        .iter()
        .map(|item| ListItem::new(Line::from(format!(" {item}"))))
        .collect();
    let list = List::new(items)
        .block(panel("РАЗДЕЛЫ"))
        .highlight_style(selected_style())
        .highlight_symbol("▶ ");
    let mut state = ListState::default();
    state.select(Some(app.menu));
    frame.render_stateful_widget(list, parts[0], &mut state);

    let active = app.active();
    let rgb = app
        .snapshot
        .as_ref()
        .map(|s| {
            if s.rgb.off_applied {
                "выкл"
            } else if s.rgb.pending {
                "…"
            } else {
                "вкл"
            }
        })
        .unwrap_or("—");
    let lines = vec![
        Line::from(vec![
            Span::styled(" Режим  ", fg(MUTED)),
            Span::styled(
                if active { "ВКЛ" } else { "ВЫКЛ" },
                fg_bold(if active { OK } else { MUTED }),
            ),
        ]),
        Line::from(vec![
            Span::styled(" Каналы ", fg(MUTED)),
            Span::styled(app.channels().len().to_string(), fg_bold(TEXT)),
        ]),
        Line::from(vec![
            Span::styled(" RGB    ", fg(MUTED)),
            Span::styled(rgb.to_string(), fg_bold(TEXT)),
        ]),
    ];
    frame.render_widget(
        Paragraph::new(Text::from(lines)).block(panel("СВОДКА")),
        parts[1],
    );
}

fn draw_dashboard(frame: &mut Frame, area: Rect, app: &App) {
    let Some(snapshot) = &app.snapshot else {
        draw_connection(frame, area);
        return;
    };

    let wide = area.width >= 96;
    let two_rows = !wide && area.height >= 20;
    let cards_height = if two_rows { 10 } else { 5 };
    let bottom_height = if area.height >= 24 { 6 } else { 5 };

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(cards_height),
            Constraint::Min(4),
            Constraint::Length(bottom_height),
        ])
        .split(area);

    if wide || !two_rows {
        let cards = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(25); 4])
            .split(rows[0]);
        draw_temp_card(
            frame,
            cards[0],
            "CPU",
            snapshot.temps.cpu_c,
            &app.cpu_history,
        );
        draw_temp_card(
            frame,
            cards[1],
            "GPU",
            snapshot.temps.gpu_c(),
            &app.gpu_history,
        );
        draw_temp_card(
            frame,
            cards[2],
            "NVME",
            snapshot.temps.nvme_c,
            &app.board_history,
        );
        draw_temp_card(
            frame,
            cards[3],
            "ПЛАТА",
            snapshot.temps.board_c,
            &app.board_history,
        );
    } else {
        let card_rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(rows[0]);
        let top = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(card_rows[0]);
        let bottom = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(card_rows[1]);
        draw_temp_card(frame, top[0], "CPU", snapshot.temps.cpu_c, &app.cpu_history);
        draw_temp_card(
            frame,
            top[1],
            "GPU",
            snapshot.temps.gpu_c(),
            &app.gpu_history,
        );
        draw_temp_card(
            frame,
            bottom[0],
            "NVME",
            snapshot.temps.nvme_c,
            &app.board_history,
        );
        draw_temp_card(
            frame,
            bottom[1],
            "ПЛАТА",
            snapshot.temps.board_c,
            &app.board_history,
        );
    }

    if snapshot.channels.is_empty() {
        frame.render_widget(
            Paragraph::new(Text::from(vec![
                Line::from(Span::styled("Каналы вентиляторов не найдены.", fg(WARN))),
                Line::from(Span::styled(
                    "Запустите `quietpc probe` или проверьте настройки вентиляторов в BIOS.",
                    fg(MUTED),
                )),
            ]))
            .block(panel("ВЕНТИЛЯТОРЫ")),
            rows[1],
        );
    } else {
        let header = Row::new(vec!["Канал", "PWM", "Обороты", "°C", "Режим"])
            .style(fg(MUTED).add_modifier(Modifier::BOLD));
        let table_rows: Vec<Row> = snapshot.channels.iter().map(compact_row).collect();
        let table = Table::new(
            table_rows,
            [
                Constraint::Min(12),
                Constraint::Length(13),
                Constraint::Length(7),
                Constraint::Length(5),
                Constraint::Length(9),
            ],
        )
        .header(header)
        .column_spacing(1)
        .block(panel("ВЕНТИЛЯТОРЫ"));
        frame.render_widget(table, rows[1]);
    }

    let cards = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(rows[2]);
    draw_rgb_card(frame, cards[0], snapshot);
    draw_power_card(frame, cards[1], snapshot);
}

fn draw_temp_card(
    frame: &mut Frame,
    area: Rect,
    title: &'static str,
    value: Option<f32>,
    history: &[u64],
) {
    let block = panel(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 {
        return;
    }

    let color = value.map(temp_color).unwrap_or(MUTED);
    let ratio = value
        .map(|v| (v.clamp(0.0, 110.0) as f64) / 110.0)
        .unwrap_or(0.0);
    let gauge = Gauge::default()
        .ratio(ratio)
        .gauge_style(Style::default().fg(color).bg(if mono() {
            Color::Reset
        } else {
            Color::Black
        }))
        .label(Span::styled(fmt_temp(value), fg_bold(color)));
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(0)])
        .split(inner);
    frame.render_widget(gauge, rows[0]);
    if rows[1].height > 0 {
        frame.render_widget(
            Sparkline::default().data(history).max(110).style(fg(color)),
            rows[1],
        );
    }
}

fn draw_connection(frame: &mut Frame, area: Rect) {
    let lines = vec![
        Line::from(Span::styled("Нет связи с демоном", fg_bold(ERR))),
        Line::from(""),
        Line::from(Span::styled("Проверьте сервис и сокет:", fg(MUTED))),
        Line::from(Span::styled("  systemctl status quietpc", fg(TEXT))),
        Line::from(Span::styled("  quietpc doctor", fg(TEXT))),
        Line::from(""),
        Line::from(Span::styled(
            "Установка: sudo ./scripts/install.sh",
            fg(MUTED),
        )),
    ];
    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .alignment(Alignment::Left)
            .block(panel("СТАТУС"))
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn draw_fans(frame: &mut Frame, area: Rect, app: &App) {
    let channels = app.channels();
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(4),
            Constraint::Length(6),
        ])
        .split(area);

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("↑/↓", fg_bold(ACCENT)),
            Span::styled(" выбор  ", fg(MUTED)),
            Span::styled("space", fg_bold(ACCENT)),
            Span::styled(" вкл/выкл  ", fg(MUTED)),
            Span::styled("r", fg_bold(ACCENT)),
            Span::styled(" роль  ", fg(MUTED)),
            Span::styled("p", fg_bold(ACCENT)),
            Span::styled(" пресет  ", fg(MUTED)),
            Span::styled("m", fg_bold(ACCENT)),
            Span::styled(" режим  ", fg(MUTED)),
            Span::styled("+/-", fg_bold(ACCENT)),
            Span::styled(" минимум  ", fg(MUTED)),
            Span::styled("t", fg_bold(ACCENT)),
            Span::styled(" тест  ", fg(MUTED)),
            Span::styled("s", fg_bold(ACCENT)),
            Span::styled(" сохранить", fg(MUTED)),
        ])),
        parts[0],
    );

    if channels.is_empty() {
        frame.render_widget(
            Paragraph::new(Text::from(vec![
                Line::from(Span::styled("Каналы не найдены.", fg(WARN))),
                Line::from(Span::styled(
                    "Проверьте `quietpc probe` и настройки вентиляторов в BIOS.",
                    fg(MUTED),
                )),
            ]))
            .block(panel("КАНАЛЫ")),
            parts[1],
        );
    } else {
        let header = Row::new(vec!["Канал", "PWM", "Обороты", "°C", "Режим"])
            .style(fg(MUTED).add_modifier(Modifier::BOLD));
        let rows: Vec<Row> = channels.iter().map(compact_row).collect();
        let table = Table::new(
            rows,
            [
                Constraint::Min(12),
                Constraint::Length(13),
                Constraint::Length(7),
                Constraint::Length(5),
                Constraint::Length(9),
            ],
        )
        .header(header)
        .column_spacing(1)
        .block(panel("КАНАЛЫ"))
        .row_highlight_style(selected_style())
        .highlight_symbol("▶ ");
        let mut state = TableState::default();
        state.select(Some(app.selected.min(channels.len() - 1)));
        frame.render_stateful_widget(table, parts[1], &mut state);
    }

    let mut details = Vec::new();
    if let Some(channel) = app.selected_channel() {
        details.push(Line::from(vec![
            Span::styled(format!(" {}", truncate(&channel.label, 36)), fg_bold(TEXT)),
            Span::styled(format!("   {}", channel.id), fg(MUTED)),
        ]));
        details.push(Line::from(vec![
            Span::styled(" роль ", fg(MUTED)),
            Span::styled(channel.role.clone(), fg(role_color(&channel.role))),
            Span::styled("   пресет ", fg(MUTED)),
            Span::styled(channel.preset.clone(), fg(TEXT)),
            Span::styled("   температура ", fg(MUTED)),
            Span::styled(channel.temp_source.clone(), fg(TEXT)),
            Span::styled("   доступен ", fg(MUTED)),
            Span::styled(
                if channel.available { "да" } else { "нет" },
                fg(if channel.available { OK } else { ERR }),
            ),
        ]));
        details.push(Line::from(vec![
            Span::styled(" минимум ", fg(MUTED)),
            Span::styled(pct(channel.min_pwm), fg(TEXT)),
            Span::styled("   максимум ", fg(MUTED)),
            Span::styled(pct(channel.max_pwm), fg(TEXT)),
            Span::styled("   режим ", fg(MUTED)),
            Span::styled(mode_text(channel), fg(mode_color(channel))),
            Span::styled("   live ", fg(MUTED)),
            Span::styled(live_mode(channel), fg(mode_color(channel))),
        ]));
        details.push(Line::from(vec![
            Span::styled(" исходные ", fg(MUTED)),
            Span::styled(
                format!(
                    "enable={} pwm={} mode={}",
                    opt_u8(channel.original_enable),
                    opt_u8(channel.original_pwm),
                    opt_u8(channel.original_mode)
                ),
                fg(TEXT),
            ),
            if channel.released {
                Span::styled("   управление возвращено прошивке", fg(ERR))
            } else {
                Span::styled("", Style::default())
            },
        ]));
    } else {
        details.push(Line::from(Span::styled("Выберите канал ↑/↓", fg(MUTED))));
    }
    frame.render_widget(
        Paragraph::new(Text::from(details)).block(panel("ДЕТАЛИ")),
        parts[2],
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
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(4),
            Constraint::Length(5),
        ])
        .split(area);

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("↑/↓", fg_bold(ACCENT)),
            Span::styled(" выбор  ", fg(MUTED)),
            Span::styled("space", fg_bold(ACCENT)),
            Span::styled(" исключить  ", fg(MUTED)),
            Span::styled("b", fg_bold(ACCENT)),
            Span::styled(" запомнить подсветку  ", fg(MUTED)),
            Span::styled("s", fg_bold(ACCENT)),
            Span::styled(" сохранить", fg(MUTED)),
        ])),
        parts[0],
    );

    if devices.is_empty() {
        frame.render_widget(
            Paragraph::new(Text::from(vec![
                Line::from(Span::styled("Устройства ещё не обнаружены.", fg(WARN))),
                Line::from(Span::styled(
                    "Включите режим — демон опросит OpenRGB.",
                    fg(MUTED),
                )),
            ]))
            .block(panel("УСТРОЙСТВА")),
            parts[1],
        );
    } else {
        let items: Vec<ListItem> = devices
            .iter()
            .map(|device| {
                let is_excluded = excluded.iter().any(|e| device.contains(e));
                let marker = if is_excluded { "○" } else { "●" };
                let color = if is_excluded { MUTED } else { OK };
                ListItem::new(Line::from(vec![
                    Span::styled(format!(" {marker} "), fg(color)),
                    Span::styled(device.clone(), fg(if is_excluded { MUTED } else { TEXT })),
                ]))
            })
            .collect();
        let list = List::new(items)
            .block(panel("УСТРОЙСТВА"))
            .highlight_style(selected_style())
            .highlight_symbol("▶ ");
        let mut state = ListState::default();
        state.select(Some(app.selected.min(devices.len() - 1)));
        frame.render_stateful_widget(list, parts[1], &mut state);
    }

    let mut lines = Vec::new();
    if let Some(snapshot) = snapshot {
        lines.push(Line::from(vec![
            Span::styled(" профиль ", fg(MUTED)),
            Span::styled(
                if snapshot.rgb.baseline_saved {
                    "сохранён"
                } else {
                    "не сохранён"
                },
                fg(if snapshot.rgb.baseline_saved {
                    OK
                } else {
                    WARN
                }),
            ),
            Span::styled("   подсветка ", fg(MUTED)),
            Span::styled(
                if snapshot.rgb.off_applied {
                    "выключена"
                } else if snapshot.rgb.pending {
                    "применяется…"
                } else {
                    "включена"
                },
                fg(if snapshot.rgb.off_applied { OK } else { TEXT }),
            ),
        ]));
        if let Some(action) = &snapshot.rgb.last_action {
            lines.push(Line::from(Span::styled(format!(" {action}"), fg(MUTED))));
        }
        if let Some(err) = &snapshot.rgb.error {
            lines.push(Line::from(Span::styled(format!(" ⚠ {err}"), fg(ERR))));
        }
    }
    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .block(panel("ПРОФИЛЬ"))
            .wrap(Wrap { trim: true }),
        parts[2],
    );
}

fn draw_power(frame: &mut Frame, area: Rect, app: &App) {
    let settings = app.settings.clone().unwrap_or_default();
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(7),
            Constraint::Min(4),
        ])
        .split(area);

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("↑/↓", fg_bold(ACCENT)),
            Span::styled(" выбор  ", fg(MUTED)),
            Span::styled("space", fg_bold(ACCENT)),
            Span::styled(" переключить  ", fg(MUTED)),
            Span::styled("s", fg_bold(ACCENT)),
            Span::styled(" сохранить", fg(MUTED)),
        ])),
        parts[0],
    );

    let cpu_selected = app.selected == 0;
    let gpu_selected = app.selected == 1;
    let lines = vec![
        Line::from(vec![
            Span::styled(if cpu_selected { " ▶ " } else { "   " }, fg_bold(ACCENT)),
            Span::styled("CPU  ", fg_bold(TEXT)),
            Span::styled("power-saver", fg(MUTED)),
            Span::styled(
                if settings.power_cpu {
                    "   [вкл]"
                } else {
                    "   [выкл]"
                },
                fg_bold(if settings.power_cpu { OK } else { MUTED }),
            ),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::styled(if gpu_selected { " ▶ " } else { "   " }, fg_bold(ACCENT)),
            Span::styled("GPU  ", fg_bold(TEXT)),
            Span::styled("low performance level", fg(MUTED)),
            Span::styled(
                if settings.power_gpu {
                    "   [вкл]"
                } else {
                    "   [выкл]"
                },
                fg_bold(if settings.power_gpu { OK } else { MUTED }),
            ),
        ]),
    ];
    frame.render_widget(
        Paragraph::new(Text::from(lines)).block(panel("ЭНЕРГОСБЕРЕЖЕНИЕ")),
        parts[1],
    );

    let mut live = Vec::new();
    if let Some(snapshot) = &app.snapshot {
        live.push(Line::from(vec![
            Span::styled(" PPD ", fg(MUTED)),
            Span::styled(
                snapshot
                    .power
                    .ppd_profile
                    .clone()
                    .unwrap_or_else(|| "—".into()),
                fg(TEXT),
            ),
        ]));
        live.push(Line::from(vec![
            Span::styled(" governor ", fg(MUTED)),
            Span::styled(
                snapshot
                    .power
                    .governor
                    .clone()
                    .unwrap_or_else(|| "—".into()),
                fg(TEXT),
            ),
        ]));
        live.push(Line::from(vec![
            Span::styled(" GPU ", fg(MUTED)),
            Span::styled(
                snapshot
                    .power
                    .gpu_level
                    .clone()
                    .unwrap_or_else(|| "—".into()),
                fg(TEXT),
            ),
        ]));
        if let Some(err) = &snapshot.power.error {
            live.push(Line::from(Span::styled(format!(" ⚠ {err}"), fg(ERR))));
        }
    }
    frame.render_widget(
        Paragraph::new(Text::from(live)).block(panel("ТЕКУЩЕЕ СОСТОЯНИЕ")),
        parts[2],
    );
}

fn draw_rgb_card(frame: &mut Frame, area: Rect, snapshot: &Snapshot) {
    let state = if snapshot.rgb.off_applied {
        ("выключено", OK)
    } else if snapshot.rgb.pending {
        ("применяется…", ACCENT)
    } else {
        ("включено", TEXT)
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled(" ● ", fg(state.1)),
            Span::styled(state.0, fg_bold(state.1)),
        ]),
        Line::from(Span::styled(
            format!(" устройств: {}", snapshot.rgb.devices.len()),
            fg(MUTED),
        )),
    ];
    if let Some(err) = &snapshot.rgb.error {
        lines.push(Line::from(Span::styled(format!(" ⚠ {err}"), fg(ERR))));
    }
    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .block(panel("RGB"))
            .wrap(Wrap { trim: true }),
        area,
    );
}

fn draw_power_card(frame: &mut Frame, area: Rect, snapshot: &Snapshot) {
    let mut lines = vec![Line::from(vec![
        Span::styled(" PPD ", fg(MUTED)),
        Span::styled(
            snapshot
                .power
                .ppd_profile
                .clone()
                .unwrap_or_else(|| "—".into()),
            fg_bold(TEXT),
        ),
    ])];
    if let Some(governor) = &snapshot.power.governor {
        lines.push(Line::from(vec![
            Span::styled(" governor ", fg(MUTED)),
            Span::styled(governor.clone(), fg(TEXT)),
        ]));
    }
    if let Some(level) = &snapshot.power.gpu_level {
        lines.push(Line::from(vec![
            Span::styled(" GPU ", fg(MUTED)),
            Span::styled(level.clone(), fg(TEXT)),
        ]));
    }
    if let Some(err) = &snapshot.power.error {
        lines.push(Line::from(Span::styled(format!(" ⚠ {err}"), fg(ERR))));
    }
    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .block(panel("ПИТАНИЕ"))
            .wrap(Wrap { trim: true }),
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
        .take(area.height.saturating_sub(2) as usize)
        .map(|entry| {
            let (label, color) = match entry.level.as_str() {
                "error" => ("ERR", ERR),
                "warn" => ("WRN", WARN),
                _ => ("INF", MUTED),
            };
            Line::from(vec![
                Span::styled(format!(" {} ", entry.time), fg(MUTED)),
                Span::styled(format!("{label} "), fg_bold(color)),
                Span::styled(entry.message.clone(), fg(TEXT)),
            ])
        })
        .collect();
    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            " Журнал пуст. События появятся после включения режима.",
            fg(MUTED),
        )));
    }
    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .block(panel("ЖУРНАЛ"))
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn draw_footer(frame: &mut Frame, area: Rect, app: &App) {
    let hints = match app.screen {
        Screen::Main => "↑/↓ выбор · Enter действие · ? помощь · q выход",
        Screen::Fans => "↑/↓ выбор · space/r/p/m/+/- · t тест · s сохранить · Esc назад",
        Screen::Rgb => "↑/↓ выбор · space исключить · b профиль · s сохранить · Esc назад",
        Screen::Power => "↑/↓ выбор · space переключить · s сохранить · Esc назад",
        Screen::Logs => "↑/↓ прокрутка · Esc назад · ? помощь",
    };

    let (icon, text, color) = if let Some(err) = &app.error {
        ("⚠", err.as_str(), ERR)
    } else if let Some(message) = &app.message {
        ("•", message.as_str(), ACCENT)
    } else if let Some(err) = app.snapshot.as_ref().and_then(|s| s.last_error.as_deref()) {
        ("⚠", err, WARN)
    } else {
        ("?", hints, MUTED)
    };
    let line = Line::from(vec![
        Span::styled(format!(" {icon} "), fg_bold(color)),
        Span::styled(text.to_string(), fg(color)),
        Span::styled("   ? помощь · Ctrl+C выход", fg(MUTED)),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn draw_confirm(frame: &mut Frame, area: Rect, title: &str, text: &str) {
    let popup = centered(area, 64, 7);
    frame.render_widget(Clear, popup);
    let paragraph = Paragraph::new(Text::from(vec![
        Line::from(Span::styled(text.to_string(), fg(TEXT))),
        Line::from(""),
        Line::from(vec![
            Span::styled("Enter/y", fg_bold(WARN)),
            Span::styled(" — выключить   ", fg(MUTED)),
            Span::styled("Esc/n", fg_bold(MUTED)),
            Span::styled(" — отмена", fg(MUTED)),
        ]),
    ]))
    .alignment(Alignment::Center)
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(fg(WARN))
            .title(Span::styled(format!(" {title} "), fg_bold(WARN))),
    )
    .wrap(Wrap { trim: true });
    frame.render_widget(paragraph, popup);
}

fn draw_help(frame: &mut Frame, area: Rect) {
    let popup = centered(area, 78, 19);
    frame.render_widget(Clear, popup);
    let keys = [
        ("↑ / ↓", "выбор пункта"),
        ("Enter", "открыть / выполнить"),
        ("r / o", "включить / выключить режим"),
        ("Space", "переключить канал или устройство"),
        ("m", "режим канала: авто / PWM / DC"),
        ("t", "тест канала 100% на 3 секунды"),
        ("s", "сохранить настройки"),
        ("?", "эта справка"),
        ("Esc", "назад"),
        ("Ctrl+C", "выход"),
    ];
    let mut lines = vec![Line::from(Span::styled("Горячие клавиши", fg_bold(ACCENT)))];
    lines.push(Line::from(""));
    for (key, description) in keys {
        lines.push(Line::from(vec![
            Span::styled(format!(" {key:<10}"), fg_bold(WARN)),
            Span::styled(description, fg(TEXT)),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        " CPU-вентилятор никогда не останавливается. 90°C CPU / 100°C GPU → 100%.",
        fg(MUTED),
    )));
    let paragraph = Paragraph::new(Text::from(lines)).block(panel("ПОМОЩЬ"));
    frame.render_widget(paragraph, popup);
}

fn compact_row(channel: &ChannelSnapshot) -> Row<'static> {
    let status = if channel.released {
        ERR
    } else if channel.enabled {
        OK
    } else {
        MUTED
    };
    let rpm_color = if channel.rpm.unwrap_or(0) > 0 {
        TEXT
    } else {
        MUTED
    };
    Row::new(vec![
        Cell::from(Line::from(vec![
            Span::styled("● ", fg(status)),
            Span::styled(truncate(&channel.label, 22), fg(TEXT)),
        ])),
        Cell::from(pwm_bar(channel.pwm)),
        Cell::from(Span::styled(rpm_text(channel.rpm), fg(rpm_color))),
        Cell::from(Span::styled(
            fmt_temp(channel.temp_c),
            fg(channel.temp_c.map(temp_color).unwrap_or(MUTED)),
        )),
        Cell::from(Span::styled(mode_text(channel), fg(mode_color(channel)))),
    ])
}

fn pwm_bar(pwm: Option<u8>) -> Line<'static> {
    let Some(pwm) = pwm else {
        return Line::from(Span::styled("—", fg(MUTED)));
    };
    let percent = (pwm as f32 / 2.55).round() as u8;
    let filled = ((pwm as usize * 8 + 127) / 255).min(8);
    let color = if percent >= 90 {
        ERR
    } else if percent >= 75 {
        WARN
    } else {
        ACCENT
    };
    Line::from(vec![
        Span::styled("█".repeat(filled), fg(color)),
        Span::styled("░".repeat(8 - filled), fg(MUTED)),
        Span::styled(format!(" {percent:>3}%"), fg(MUTED)),
    ])
}

fn rpm_text(value: Option<u32>) -> String {
    value.map(|v| v.to_string()).unwrap_or_else(|| "—".into())
}

fn mode_text(channel: &ChannelSnapshot) -> String {
    format!("{}/{}", channel.mode, live_mode(channel))
}

fn live_mode(channel: &ChannelSnapshot) -> &'static str {
    match channel.mode_value {
        Some(0) => "DC",
        Some(_) => "PWM",
        None => "—",
    }
}

fn mode_color(channel: &ChannelSnapshot) -> Color {
    if channel.released {
        ERR
    } else if channel.mode_value == Some(0) {
        WARN
    } else {
        TEXT
    }
}

fn role_color(role: &str) -> Color {
    match role {
        "cpu" => ACCENT,
        "gpu" => Color::Magenta,
        "ignore" => MUTED,
        _ => TEXT,
    }
}

fn opt_u8(value: Option<u8>) -> String {
    value.map(|v| v.to_string()).unwrap_or_else(|| "—".into())
}

fn push_series(series: &mut Vec<u64>, value: Option<f32>) {
    let Some(value) = value else {
        return;
    };
    if !value.is_finite() {
        return;
    }
    series.push(value.clamp(0.0, 120.0).round() as u64);
    if series.len() > HISTORY_LEN {
        series.remove(0);
    }
}

fn mono() -> bool {
    static MONO: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *MONO.get_or_init(|| {
        std::env::var_os("NO_COLOR")
            .map(|value| !value.is_empty())
            .unwrap_or(false)
    })
}

fn fg(color: Color) -> Style {
    if mono() {
        Style::default()
    } else {
        Style::default().fg(color)
    }
}

fn fg_bold(color: Color) -> Style {
    fg(color).add_modifier(Modifier::BOLD)
}

fn selected_style() -> Style {
    if mono() {
        Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
    } else {
        Style::default()
            .bg(ACCENT)
            .fg(Color::Black)
            .add_modifier(Modifier::BOLD)
    }
}

fn panel(title: &'static str) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(fg(MUTED))
        .title(Span::styled(format!(" {title} "), fg_bold(ACCENT)))
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width.saturating_sub(2)).max(10);
    let height = height.min(area.height.saturating_sub(2)).max(4);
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
        ERR
    } else if value >= 75.0 {
        WARN
    } else {
        OK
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;
    use crate::protocol::{ChannelSnapshot, LogEntry, PowerSnapshot, RgbSnapshot, Snapshot};
    use ratatui::backend::TestBackend;

    fn sample_snapshot() -> Snapshot {
        Snapshot {
            version: 1,
            active: true,
            phase: "active".into(),
            uptime_secs: 3661,
            temps: Temps {
                cpu_c: Some(47.0),
                gpu_edge_c: Some(38.0),
                gpu_junction_c: Some(44.0),
                nvme_c: Some(39.0),
                board_c: Some(30.0),
            },
            channels: vec![
                ChannelSnapshot {
                    id: "nct6793:pwm2".into(),
                    hwmon: "nct6793".into(),
                    pwm_index: 2,
                    label: "CPU Fan".into(),
                    role: "cpu".into(),
                    enabled: true,
                    min_pwm: 76,
                    max_pwm: 255,
                    preset: "silent".into(),
                    temp_source: "auto".into(),
                    rpm: Some(980),
                    pwm: Some(110),
                    target_pwm: Some(110),
                    temp_c: Some(47.0),
                    available: true,
                    released: false,
                    mode: "авто".into(),
                    mode_value: Some(1),
                    original_enable: Some(2),
                    original_pwm: Some(128),
                    original_mode: Some(1),
                },
                ChannelSnapshot {
                    id: "nct6793:pwm1".into(),
                    hwmon: "nct6793".into(),
                    pwm_index: 1,
                    label: "SYS Fan".into(),
                    role: "case".into(),
                    enabled: true,
                    min_pwm: 64,
                    max_pwm: 255,
                    preset: "silent".into(),
                    temp_source: "board".into(),
                    rpm: Some(720),
                    pwm: Some(90),
                    target_pwm: Some(90),
                    temp_c: Some(30.0),
                    available: true,
                    released: false,
                    mode: "dc".into(),
                    mode_value: Some(0),
                    original_enable: Some(2),
                    original_pwm: Some(89),
                    original_mode: Some(0),
                },
            ],
            rgb: RgbSnapshot {
                enabled: true,
                devices: vec!["JGINYUE ARGB".into(), "Keyboard".into()],
                excluded: vec!["Keyboard".into()],
                off_applied: true,
                baseline_saved: true,
                pending: false,
                error: None,
                last_action: Some("выключено 1/1 устройств".into()),
            },
            power: PowerSnapshot {
                enabled: true,
                cpu_enabled: true,
                gpu_enabled: true,
                ppd_profile: Some("power-saver".into()),
                governor: Some("powersave".into()),
                gpu_level: Some("low".into()),
                error: None,
            },
            settings: Settings::default(),
            logs: vec![LogEntry {
                time: "12:00:00".into(),
                level: "info".into(),
                message: "тихий режим включён".into(),
            }],
            last_error: None,
            socket_path: "/run/quietpc/control.sock".into(),
            config_path: "/etc/quietpc/config.toml".into(),
        }
    }

    fn render(app: &mut App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[test]
    fn dashboard_renders_key_sections() {
        let mut app = App::new(PathBuf::from("/tmp/quietpc-tui-test.sock"));
        app.snapshot = Some(sample_snapshot());
        app.settings = Some(Settings::default());
        let text = render(&mut app, 110, 34);
        assert!(text.contains("QuietPC"));
        assert!(text.contains("ВЕНТИЛЯТОРЫ"));
        assert!(text.contains("CPU Fan"));
        assert!(text.contains("power-saver"));
    }

    #[test]
    fn fans_screen_renders_table_and_details() {
        let mut app = App::new(PathBuf::from("/tmp/quietpc-tui-test.sock"));
        app.snapshot = Some(sample_snapshot());
        app.settings = Some(Settings::default());
        app.screen = Screen::Fans;
        let text = render(&mut app, 110, 34);
        assert!(text.contains("КАНАЛЫ"));
        assert!(text.contains("ДЕТАЛИ"));
        assert!(text.contains("nct6793:pwm2"));
    }

    #[test]
    fn helpers_format_values() {
        assert_eq!(pct(255), "100%");
        assert_eq!(format_duration(3661), "01:01:01");
        assert_eq!(truncate("abcdef", 4), "abc…");
        assert_eq!(live_mode(&sample_snapshot().channels[0]), "PWM");
    }
}
