# AGENTS.md

Инструкции для ИИ-агентов и разработчиков, работающих с репозиторием QuietPC.
Пользовательская документация — `README.md`, гарантии безопасности —
`docs/SAFETY.md`, устройство — `docs/ARCHITECTURE.md`.

## Что это

Rust-приложение из двух частей:

1. root-демон `quietpc daemon` под systemd;
2. непривилегированный TUI/CLI, который общается с демоном по Unix-сокету.

Демон управляет `/sys/class/hwmon`, вызывает OpenRGB CLI и переключает
PPD/governor/AMD GPU. Главная цель — тишина, главное ограничение — безопасность
железа.

## Команды

```bash
cargo check --all-targets
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check

cargo run -- probe             # read-only диагностика
cargo run -- probe --rgb       # вызывает OpenRGB (закройте GUI!)
cargo run -- doctor
cargo run -- tui               # требует запущенного демона
cargo run --example mock-daemon -- --socket /tmp/quietpc-demo.sock --animate
```

Для скриншотов и работы над TUI без железа используйте `mock-daemon`: он
отвечает на Unix-сокете теми же JSON-строками, что и настоящий демон, но не
читает и не пишет sysfs. Укажите его сокет в тестовом конфиге через
`[daemon] socket_path` и запускайте клиент с `QUIETPC_CONFIG`.

Перед коммитом обязательны все четыре проверки: check, test, clippy без
warnings, fmt. Если `/tmp` переполнен (tmpfs), запускайте тесты с
`TMPDIR=$HOME/.cache/quietpc-test-tmp`.

## Карта кода

| Файл | Ответственность |
|---|---|
| `src/main.rs` | clap CLI, `probe`, `doctor`, ожидание применения |
| `src/config.rs` | TOML-конфиг, санитайзинг, пользовательские `Settings` |
| `src/sysfs.rs` | тонкая обёртка над sysfs; `with_root` для тестов |
| `src/hardware.rs` | поиск каналов, кривые, ramp/hysteresis, аварийные пороги, restore |
| `src/power.rs` | PPD, governor, `power_dpm_force_performance_level`, backup/restore |
| `src/openrgb.rs` | запуск CLI с таймаутом, парсинг устройств, профили, lock |
| `src/daemon/mod.rs` | контроллер, команды, сокет, state machine |
| `src/daemon/rgb.rs` | отдельный поток для долгих вызовов OpenRGB |
| `src/ipc.rs` | Unix socket, `SO_PEERCRED`, JSON lines |
| `src/protocol.rs` | типы Request/Response/Snapshot |
| `src/state.rs` | `state.json`, `boot_id`, `FanOriginal` |
| `src/tui/mod.rs` | ratatui-интерфейс на русском |
| `src/ui.rs` | оформление CLI: `NO_COLOR`, tty, значки, шкалы, цвета температур |
| `examples/mock-daemon.rs` | демо-демон для TUI и скриншотов без железа |
| `tests/fake_sysfs.rs` | интеграционный тест на временном hwmon-дереве |

## Инварианты (не нарушать)

- CPU-канал: PWM никогда не 0 и не ниже `max(cpu_min_pwm, 20 %)`.
- GPU нулевой PWM разрешён только при `allow_gpu_zero` и температуре <= 45 °C.
- Остальные каналы не опускаются ниже своего `min_pwm`.
- Авария: `emergency_cpu_c` (90 °C) / `emergency_gpu_c` (100 °C) → 100 %.
- `release_cpu_c` / `release_gpu_c` два тика подряд → вернуть `pwm_enable`
  прошивке и больше не писать в канал.
- Исходные `pwm_enable`/PWM/`pwm_mode` захватываются **до** первой записи и
  восстанавливаются при off, shutdown, SIGTERM.
- CPU-канал никогда не переводится в DC-режим; DC разрешён только каналам с
  `pwmN_mode` и ролью не CPU.
- После смены `boot_id` состояние прошлой загрузки не применяется.
- При включении режима запущенный OpenRGB GUI/server закрывается (SIGTERM,
  затем SIGKILL), чтобы не делить USB/HID-доступ. При выключении/восстановлении
  чужой OpenRGB не трогается: RGB-часть пропускается с причиной.
- Демон работает только под root; клиент — только через сокет, без прямого
  доступа к sysfs.
- Никаких блокирующих вызовов OpenRGB в основном цикле: только через
  `RgbWorker` и с таймаутом.
- Тесты и `cargo run -- probe` не должны писать в реальный sysfs, запускать
  `modprobe` или менять системные файлы.
- Наличие GPU-канала (`amdgpu`) не отменяет попытку загрузить it87/nct6775:
  `needs_module_probe()` должен оставаться true, пока нет ни одного канала
  материнской платы.
- Температура платы — только правдоподобные датчики (`SYSTIN` и т.п.);
  `AUXTIN*`/`TSI*`/`SMBUS*` и значения вне 0..150 °C игнорируются. Не
  возвращать «максимум по всем tempN_input»: это уже приводило к 100 % на
  простое.
- Если CPU-вентилятор не первый канал, `apply_cpu_heuristic()` переносит роль
  CPU на единственный вращающийся не-GPU канал. Явная роль из `Settings` имеет
  приоритет; эвристику не применять к каналам с пользовательскими настройками.

## Соглашения

- Пользовательские строки, логи и TUI — по-русски; идентификаторы, имена
  файлов и API — по-английски.
- Ошибки на границе демона/CLI — `anyhow`; ошибки уровня канала/подсистемы —
  `String`, чтобы не терять частичный результат.
- Новые поля конфига: добавить в структуру с `#[serde(default)]`, значение в
  `Default`, при необходимости — clamp в `sanitized()`, затем обновить
  `packaging/config.toml.example`, README и тесты.
- Новые sysfs-пути писать только через `Sysfs`, не через `std::fs` напрямую
  (кроме `/proc` чтения `boot_id`).
- Не логировать секреты; не добавлять сетевые зависимости.
- Никаких `unwrap()`/`expect()` в рабочем коде; в тестах допустимо.
- Не менять публичные гарантии без обновления `docs/SAFETY.md` и CHANGELOG.
- Публичная документация двуязычная: `README.md` (английский) и
  `README.ru.md` (русский). Внутренние `docs/*.md`, `AGENTS.md` и
  `CHANGELOG.md` — на русском. При изменении поведения обновляйте оба README.
- `status --json` — стабильный интерфейс для скриптов; не ломать его поля.
- Скриншоты и демонстрационные материалы делаются только через
  `mock-daemon`, без реальных данных пользователя.

## Git

- Основная ветка — `main`.
- Осмысленные атомарные коммиты; сообщения в повелительном наклонении,
  можно по-русски или по-английски, но единообразно.
- Не коммитить `target/`, `*.log`, локальные конфиги и профили OpenRGB.
- Не выполнять `git push`, установку в систему и `modprobe` без явного
  разрешения пользователя.

## Проверка перед релизом

1. `cargo check --all-targets && cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`
2. `cargo build --release`
3. `cargo run -- probe` на целевой машине (read-only).
4. Проверить `scripts/install.sh` в тестовой VM или после бэкапа.
5. Убедиться, что `systemctl stop quietpc` возвращает вентиляторы в авторежим.
