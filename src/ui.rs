//! Небольшой слой оформления для CLI: цвета, бейджи и полосы PWM.
//!
//! Здесь нет внешних зависимостей: только ANSI-последовательности и проверка
//! `IsTerminal`. При `NO_COLOR`, `TERM=dumb` или перенаправлении вывода всё
//! возвращается к чистому тексту, поэтому `quietpc status > file` остаётся
//! удобным для скриптов.

use std::fmt::Display;
use std::io::IsTerminal;

const RESET: &str = "\x1b[0m";

/// Смысловая роль цвета, а не конкретный оттенок.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Accent,
    Ok,
    Warn,
    Error,
    Muted,
    Text,
}

impl Tone {
    fn ansi(self) -> &'static str {
        match self {
            Tone::Accent => "36",
            Tone::Ok => "32",
            Tone::Warn => "33",
            Tone::Error => "31",
            Tone::Muted => "90",
            Tone::Text => "0",
        }
    }
}

/// Оформление вывода. `color = false` даёт обычный текст без escape-кодов.
#[derive(Clone, Copy, Debug)]
pub struct Ui {
    color: bool,
}

impl Ui {
    pub fn new(color: bool) -> Self {
        Self { color }
    }

    /// Оформление для stdout с учётом `NO_COLOR` и `TERM=dumb`.
    pub fn stdout() -> Self {
        Self::for_terminal(std::io::stdout().is_terminal())
    }

    /// Оформление для stderr с учётом `NO_COLOR` и `TERM=dumb`.
    pub fn stderr() -> Self {
        Self::for_terminal(std::io::stderr().is_terminal())
    }

    /// Цвет включается только на терминале и только если его не отключили явно.
    pub fn for_terminal(is_terminal: bool) -> Self {
        Self::new(is_terminal && !color_disabled())
    }

    pub fn color(&self) -> bool {
        self.color
    }

    pub fn paint(&self, tone: Tone, text: impl Display) -> String {
        let text = text.to_string();
        if !self.color {
            return text;
        }
        format!("\x1b[{}m{text}{RESET}", tone.ansi())
    }

    pub fn bold(&self, text: impl Display) -> String {
        if !self.color {
            return text.to_string();
        }
        format!("\x1b[1m{text}{RESET}")
    }

    pub fn bold_tone(&self, tone: Tone, text: impl Display) -> String {
        if !self.color {
            return text.to_string();
        }
        format!("\x1b[1;{}m{text}{RESET}", tone.ansi())
    }

    /// Заголовок раздела: `▌ Вентиляторы`.
    pub fn heading(&self, title: impl Display) -> String {
        format!("{} {}", self.paint(Tone::Accent, "▌"), self.bold(title))
    }

    /// Строка «ключ — значение» с выровненным ключом.
    pub fn kv(&self, key: &str, value: impl Display) -> String {
        format!(
            "  {} {value}",
            self.paint(Tone::Muted, format!("{key:<12}"))
        )
    }

    /// `✓` или `✗` для булева состояния.
    pub fn mark(&self, ok: bool) -> String {
        if ok {
            self.paint(Tone::Ok, "✓")
        } else {
            self.paint(Tone::Error, "✗")
        }
    }

    /// `✓` / `⚠` / `✗` по серьёзности замечания.
    pub fn icon(&self, level: Level) -> String {
        match level {
            Level::Ok => self.paint(Tone::Ok, "✓"),
            Level::Warn => self.paint(Tone::Warn, "⚠"),
            Level::Error => self.paint(Tone::Error, "✗"),
        }
    }

    /// Бейдж режима: ` ВКЛ ` на зелёном фоне или ` ВЫКЛ ` на сером.
    pub fn mode_badge(&self, active: bool) -> String {
        if !self.color {
            return if active { "[ВКЛ]" } else { "[ВЫКЛ]" }.to_string();
        }
        if active {
            "\x1b[1;42;30m ВКЛ \x1b[0m".to_string()
        } else {
            "\x1b[1;100;97m ВЫКЛ \x1b[0m".to_string()
        }
    }

    /// Температура с цветом по порогам и прочерком для отсутствующего датчика.
    pub fn temp(&self, value: Option<f32>) -> String {
        match value {
            Some(value) => {
                let tone = temp_tone(value);
                self.bold_tone(tone, format!("{value:.0}°C"))
            }
            None => self.paint(Tone::Muted, "—"),
        }
    }

    /// Полоса PWM шириной 10 клеток и процент.
    pub fn pwm_bar(&self, pwm: Option<u8>) -> String {
        let Some(pwm) = pwm else {
            return self.paint(Tone::Muted, "—");
        };
        let percent = (pwm as f32 / 2.55).round().clamp(0.0, 100.0) as u8;
        let filled = ((pwm as usize * 10 + 127) / 255).min(10);
        let tone = pwm_tone(percent);
        format!(
            "{}{} {}",
            self.paint(tone, "█".repeat(filled)),
            self.paint(Tone::Muted, "░".repeat(10 - filled)),
            self.paint(Tone::Muted, format!("{percent:>3}%")),
        )
    }
}

/// Уровень диагностического сообщения.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Error,
}

/// Чистая проверка отключения цвета: `NO_COLOR` (непустой) или `TERM=dumb`.
pub fn color_disabled() -> bool {
    if std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty()) {
        return true;
    }
    std::env::var_os("TERM").is_some_and(|value| value == "dumb")
}

fn temp_tone(value: f32) -> Tone {
    if value >= 90.0 {
        Tone::Error
    } else if value >= 75.0 {
        Tone::Warn
    } else {
        Tone::Ok
    }
}

fn pwm_tone(percent: u8) -> Tone {
    if percent >= 90 {
        Tone::Error
    } else if percent >= 75 {
        Tone::Warn
    } else {
        Tone::Accent
    }
}

/// `01:02:03` или `02:03` — компактный uptime.
pub fn duration(seconds: u64) -> String {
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

    #[test]
    fn plain_mode_has_no_escape_codes() {
        let ui = Ui::new(false);
        assert_eq!(ui.paint(Tone::Error, "ошибка"), "ошибка");
        assert_eq!(ui.bold("жирный"), "жирный");
        assert_eq!(ui.mode_badge(true), "[ВКЛ]");
        assert_eq!(ui.mark(false), "✗");
    }

    #[test]
    fn color_mode_wraps_text() {
        let ui = Ui::new(true);
        assert_eq!(ui.paint(Tone::Ok, "ok"), "\x1b[32mok\x1b[0m");
        assert!(ui.mode_badge(true).contains("ВКЛ"));
        assert!(ui.mode_badge(false).contains("ВЫКЛ"));
    }

    #[test]
    fn pwm_bar_fills_proportionally() {
        let ui = Ui::new(false);
        assert_eq!(ui.pwm_bar(Some(255)), "██████████ 100%");
        assert_eq!(ui.pwm_bar(Some(0)), "░░░░░░░░░░   0%");
        assert_eq!(ui.pwm_bar(None), "—");
        assert_eq!(ui.pwm_bar(Some(128)), "█████░░░░░  50%");
    }

    #[test]
    fn temperature_uses_thresholds() {
        assert_eq!(temp_tone(40.0), Tone::Ok);
        assert_eq!(temp_tone(75.0), Tone::Warn);
        assert_eq!(temp_tone(90.0), Tone::Error);
        let ui = Ui::new(false);
        assert_eq!(ui.temp(Some(47.4)), "47°C");
        assert_eq!(ui.temp(None), "—");
    }

    #[test]
    fn duration_is_compact() {
        assert_eq!(duration(3661), "01:01:01");
        assert_eq!(duration(125), "02:05");
    }
}
