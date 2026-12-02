# QuietPC

[English](README.md) · **Русский**

![Баннер QuietPC](docs/assets/banner.png)

[![CI](https://github.com/irltyro/quietpc/actions/workflows/ci.yml/badge.svg)](https://github.com/irltyro/quietpc/actions/workflows/ci.yml)
[![Последний релиз](https://img.shields.io/github/v/release/irltyro/quietpc?display_name=tag)](https://github.com/irltyro/quietpc/releases)
[![Лицензия: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust 1.88+](https://img.shields.io/badge/rust-1.88%2B-orange.svg)](Cargo.toml)
[![Linux](https://img.shields.io/badge/platform-Linux-lightgrey.svg)](#требования)

QuietPC превращает шумный Linux-десктоп в тихий одним переключателем: выключает
RGB, включает тихие кривые вентиляторов и энергосбережение CPU/GPU. Выключение
режима возвращает заводские настройки.

Проверено на CachyOS (Arch-based), Ryzen 5 5600 + RX 6700 XT, плата JGINYUE
B450M-TI/ARGB. Должно работать на любом дистрибутиве с systemd, hwmon и
OpenRGB; путь к бинарнику OpenRGB настраивается.

## Скриншоты

| Главный экран | Настройки вентиляторов |
|---|---|
| [![Главный экран QuietPC](docs/assets/dashboard.png)](docs/assets/dashboard.png) | [![Настройки вентиляторов QuietPC](docs/assets/fans.png)](docs/assets/fans.png) |

## Зачем это

- **Один переключатель вместо пяти приложений.** RGB, вентиляторы и питание
  меняются вместе; одна команда или клавиша в TUI возвращает всё обратно.
- **Безопасность важнее тишины.** CPU-вентилятор никогда не останавливается,
  аварийные температуры включают полные обороты, исходные настройки PWM
  сохраняются заранее.
- **Root-демон, непривилегированный интерфейс.** TUI/CLI общается с демоном по
  локальному Unix-сокету; для повседневной работы `sudo` не нужен.
- **Без облака и телеметрии.** Только локальный sysfs, OpenRGB и стандартные
  интерфейсы управления питанием.

## Что делает режим

| Подсистема | Включение режима | Выключение режима |
|---|---|---|
| RGB | Сохраняет профиль `quietpc-before`, переводит все устройства в чёрный цвет | Загружает сохранённый профиль |
| Вентиляторы | Захватывает PWM, при необходимости переключает канал в DC/PWM, применяет тихие кривые с гистерезисом | Возвращает исходные `pwm_enable`, PWM и `pwm_mode` |
| CPU | PPD `power-saver`, иначе governor `powersave` | Возвращает исходный профиль/governor |
| GPU | AMD `power_dpm_force_performance_level=low` | Возвращает исходный уровень |

Всё это делает root-демон. Пользовательский TUI/CLI общается с ним через
Unix-сокет `/run/quietpc/control.sock`, поэтому не требует `sudo`.

## Безопасность важнее тишины

- CPU-вентилятор **никогда** не останавливается: минимум 20 % (по умолчанию
  30 % в примере конфига).
- 90 °C CPU или 100 °C GPU → все вентиляторы на 100 %.
- 95 °C CPU или 105 °C GPU два тика подряд → управление возвращается прошивке.
- Исходные значения PWM, `pwm_enable` и `pwm_mode` сохраняются до включения
  режима и восстанавливаются при выключении, остановке сервиса, SIGTERM и
  перезагрузке (через `boot_id`).
- CPU-канал никогда не переводится в DC-режим: 3-контактный вентилятор может
  остановиться на низкой скважности. DC доступен только корпусным каналам.
- Если OpenRGB GUI/сервер уже запущен, при включении тихого режима он
  автоматически закрывается (SIGTERM, затем SIGKILL через 3 секунды).
  Отключается через `[rgb] kill_running = false`.
- Демон не блокирует сон и гибернацию.

Подробности и аварийное восстановление: [docs/SAFETY.md](docs/SAFETY.md).

## Требования

- Linux с systemd, ядро с `hwmon` и `cpufreq`;
- Rust 1.88+ и cargo (только для сборки из исходников);
- OpenRGB для управления подсветкой;
- `power-profiles-daemon` желателен, но не обязателен;
- root-права для установки и работы демона.

## Установка

### Из релиза (без Rust)

Скачайте архив для `x86_64-unknown-linux-gnu` из
[Releases](https://github.com/irltyro/quietpc/releases), проверьте контрольную
сумму и выполните:

```bash
sha256sum -c quietpc-*.tar.gz.sha256
tar xf quietpc-*.tar.gz
cd quietpc-*/
sudo ./scripts/install.sh --no-build
```

`install.sh` найдёт готовый бинарник `quietpc` рядом со скриптом. Можно указать
путь явно:

```bash
sudo ./scripts/install.sh --bin /путь/к/quietpc
```

Установщик:

1. ставит бинарник в `/usr/local/bin/quietpc`;
2. создаёт `/etc/quietpc/config.toml` с UID/GID пользователя из `SUDO_USER`;
3. ставит и запускает `quietpc.service`;
4. добавляет `options it87 ignore_resource_conflict=1` в `/etc/modprobe.d`,
   если параметр ещё нигде не задан (автозагрузку модуля не включает);
5. ставит ярлык приложения, иконку, README и документацию.

Полезные опции: `--user ИМЯ`, `--bin ПУТЬ`, `--no-build`, `--no-enable`,
`--no-desktop`. Существующий конфиг никогда не перезаписывается.

### Из исходников

```bash
git clone https://github.com/irltyro/quietpc.git
cd quietpc
sudo ./scripts/install.sh
```

Перед первым включением режима не обязательно закрывать OpenRGB вручную: если
он запущен, QuietPC закроет его автоматически и запишет это в журнал.

## Быстрый старт

```bash
quietpc doctor          # сервис, hwmon, OpenRGB, конфликты
quietpc tui             # интерактивное меню
quietpc on --wait       # включить и дождаться применения
quietpc status          # состояние
quietpc off --wait      # вернуть заводские настройки
```

`quietpc toggle --wait` переключает режим. `quietpc status --json` печатает
полный снимок состояния для скриптов. Человекочитаемый вывод раскрашивается
только на терминале; `NO_COLOR=1` и перенаправление в файл дают чистый текст.

### TUI

Запуск: `quietpc tui` или ярлык QuietPC. Интерфейс на русском, управление
клавиатурой (мышь поддерживается в меню).

- Главное меню: `↑`/`↓`, `Enter`; `r` — включить, `o` — выключить, `q` — выход.
- Вентиляторы: `Space` — вкл/выкл канал, `r` — роль (CPU/GPU/Case/Ignore),
  `p` — пресет (Silent/Balanced/Performance), `m` — режим канала
  (авто/PWM/DC), `+`/`-` — минимальный PWM, `t` — тест 100 % на 3 секунды,
  `s` — сохранить настройки.
- RGB: `Space` — исключить устройство, `b` — сохранить базовый профиль,
  `s` — сохранить.
- Питание: `Space` — переключить CPU/GPU, `s` — сохранить.
- `?` — помощь, `Esc` — назад (`q` в подменю), `Ctrl+C` — выход.

## Конфигурация

Файл: `/etc/quietpc/config.toml` (пример —
[packaging/config.toml.example](packaging/config.toml.example)). После правок:

```bash
sudo systemctl restart quietpc
```

Ключевые параметры:

```toml
[fans]
cpu_min_pwm = 76        # ~30 %, ниже 20 % не опускается
case_min_pwm = 64       # ~25 %
gpu_min_pwm = 51        # ~20 %
allow_gpu_zero = true   # GPU может стоять при <= 45 °C
ramp_step = 16          # плавность, ~6 % за тик
hysteresis_c = 3.0
emergency_cpu_c = 90.0
release_cpu_c = 95.0

[rgb]
binary = "/usr/bin/openrgb"
baseline_profile = "quietpc-before"
kill_running = true      # закрыть запущенный OpenRGB перед включением
exclude = ["Keyboard"]  # подстроки имён, регистр не важен
```

Пользовательские настройки из TUI (роли каналов, пресеты, исключения RGB)
хранятся отдельно в `/var/lib/quietpc/settings.json` и переживают перезапуск
демона.

## Как это устроено

```mermaid
flowchart LR
  U[Пользователь] -->|без sudo| C[quietpc CLI / TUI]
  C -->|JSON-строки через Unix-сокет<br/>SO_PEERCRED| D[quietpc daemon<br/>root + systemd]
  D --> H[/sys/class/hwmon/]
  D --> O[OpenRGB CLI]
  D --> P[PPD / cpufreq / amdgpu]
  D --> S[(state.json<br/>settings.json)]
```

- Демон периодически опрашивает температуры и применяет кривые.
- OpenRGB вызывается отдельными короткими процессами с таймаутом: зависший
  JGINYUE-контроллер не блокирует основной цикл.
- Состояние (`state.json`) привязано к `boot_id`: после ребута настройки
  прошлой загрузки не применяются, безопасной базой считается BIOS.
- Сокет имеет права `0660` и владельца `allowed_uid:allowed_gid`; чужие UID
  получают отказ.

Подробнее: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Конфликты и ограничения

- Не запускайте одновременно `fancontrol`, `coolercontrol`, TLP/tuned и
  QuietPC на одних и тех же каналах. `quietpc doctor` предупреждает.
- На некоторых платах `it87` конфликтует с ACPI; помогает
  `ignore_resource_conflict=1` (уже добавляется установщиком). Если каналы
  так и не появились — настройте вентиляторы в BIOS.
- Ноутбучные EC-вентиляторы часто не отдают PWM через hwmon; такие каналы
  останутся под управлением прошивки.
- Если 3-контактный корпусной вентилятор не реагирует на PWM, переключите его
  канал в DC: экран «Вентиляторы» → `m` (авто → PWM → DC) → `t` для проверки →
  `s`. Каналы без `pwmN_mode` в hwmon поддерживают только PWM. Для CPU-канала
  DC намеренно запрещён.
- OpenRGB должен поддерживать вашу плату/контроллер. Список:
  `quietpc probe --rgb`.
- Режим не меняет лимиты мощности CPU/GPU и не трогает кулеры, которых нет
  в hwmon.
- Сон/гибернация не блокируются; после пробуждения демон продолжает
  применять кривые к тем же каналам.

## Диагностика

```bash
quietpc probe                # hwmon, температуры, каналы (только чтение)
sudo quietpc probe --load    # попробовать загрузить it87/nct6775
quietpc doctor               # конфликты, права, сервис
journalctl -u quietpc -f     # журнал демона
```

Если `probe` показывает `role=cpu` у канала с `0 rpm`, а другой канал крутится,
демон при старте автоматически перенесёт CPU-роль на единственный вращающийся
канал. Проверить и поправить роли можно в TUI клавишей `r`.

## Разработка

```bash
cargo check --all-targets
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check

cargo run -- probe          # только чтение, без root
cargo run -- probe --rgb    # запускает OpenRGB
```

Тесты не трогают железо: `tests/fake_sysfs.rs` строит временное дерево hwmon.
Если `/tmp` переполнен, задайте `TMPDIR` на обычный диск.

Правила и инварианты: [AGENTS.md](AGENTS.md) и [CONTRIBUTING.md](CONTRIBUTING.md).
Внутренние документы — на русском.

## Безопасность

QuietPC запускает root-демон, который пишет в hwmon. Об уязвимостях сообщайте
приватно по инструкции в [SECURITY.md](SECURITY.md) или через GitHub Security
Advisories, а не в публичном issue.

## Удаление

```bash
sudo ./scripts/uninstall.sh           # конфиг и состояние сохраняются
sudo ./scripts/uninstall.sh --purge   # удалить всё
```

Остановка сервиса возвращает вентиляторы, RGB и питание в исходное состояние.

## Лицензия

MIT, см. [LICENSE](LICENSE).
