# Changelog

Формат: [Keep a Changelog](https://keepachangelog.com/ru/1.1.0/),
версионирование — [SemVer](https://semver.org/lang/ru/).

## [0.1.0] — 2026-12-02

### Добавлено

- Root-демон QuietPC с управлением через Unix-сокет и проверкой UID
  (`SO_PEERCRED`).
- Режим «супер-тихо»: выключение RGB через OpenRGB, тихие кривые вентиляторов,
  энергосбережение CPU/GPU.
- Сохранение и восстановление исходных `pwm_enable`/PWM, профиля PPD,
  governor и уровня AMD GPU.
- Три пресета кривых (Silent/Balanced/Performance) с плавным ramp и
  гистерезисом.
- Аварийная защита: 90 °C CPU / 100 °C GPU → 100 %, затем возврат управления
  прошивке при 95/105 °C.
- Запрет остановки CPU-вентилятора и опускания ниже аппаратных минимумов.
- Инвалидация состояния прошлой загрузки по `boot_id`.
- TUI на ratatui (русский интерфейс), настройка ролей, пресетов, минимумов,
  исключений RGB и питания.
- CLI: `tui`, `on`, `off`, `toggle`, `status`, `probe`, `doctor`, `daemon`.
- Фоновый поток OpenRGB с таймаутами и обнаружением запущенного GUI/server.
- Диагностика `probe` (read-only) и `probe --load` для it87/nct6775.
- systemd-юнит, установщик/удалитель, пример конфига, ярлык приложения.
- Документация: README, AGENTS.md, SAFETY.md, ARCHITECTURE.md.
- Тесты на временном hwmon-дереве, юнит-тесты регулятора и IPC.
