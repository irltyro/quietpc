# QuietPC

Супер-тихий режим для Linux-десктопа: одним действием выключает RGB, переводит
вентиляторы на тихие кривые и включает энергосбережение CPU/GPU. Выключение
режима возвращает заводские настройки.

Проверено на CachyOS (Arch-based), Ryzen 5 5600 + RX 6700 XT, плата JGINYUE
B450M-TI/ARGB. Должно работать на любом дистрибутиве с systemd, hwmon и
OpenRGB; путь к бинарнику OpenRGB настраивается.

## Что делает режим

| Подсистема | Включение режима | Выключение режима |
|---|---|---|
| RGB | Сохраняет профиль `quietpc-before`, переводит все устройства в чёрный цвет | Загружает сохранённый профиль |
| Вентиляторы | Захватывает PWM, применяет тихие кривые с гистерезисом | Возвращает исходные `pwm_enable` и PWM |
| CPU | PPD `power-saver`, иначе governor `powersave` | Возвращает исходный профиль/governor |
| GPU | AMD `power_dpm_force_performance_level=low` | Возвращает исходный уровень |

Всё это делает root-демон. Пользовательский TUI/CLI общается с ним через
Unix-сокет `/run/quietpc/control.sock`, поэтому не требует `sudo`.

## Безопасность важнее тишины

- CPU-вентилятор **никогда** не останавливается: минимум 20 % (по умолчанию 30 %).
- 90 °C CPU или 100 °C GPU → все вентиляторы на 100 %.
- 95 °C CPU или 105 °C GPU два тика подряд → управление возвращается прошивке.
- Исходные значения PWM сохраняются до включения режима и восстанавливаются
  при выключении, остановке сервиса, SIGTERM и перезагрузке (через `boot_id`).
- Если OpenRGB GUI/сервер уже запущен, RGB-часть пропускается, чтобы не
  конфликтовать за USB/чип подсветки.
- Демон не блокирует сон и гибернацию.

Подробности и аварийное восстановление: [docs/SAFETY.md](docs/SAFETY.md).

## Требования

- Linux с systemd, ядро с `hwmon` и `cpufreq`;
- Rust 1.85+ и cargo (только для сборки из исходников);
- OpenRGB для управления подсветкой;
- `power-profiles-daemon` желателен, но не обязателен;
- root-права для установки и работы демона.

## Установка

```bash
git clone <repo-url> quietpc
cd quietpc
sudo ./scripts/install.sh
```

Установщик:

1. собирает release-бинарник;
2. ставит его в `/usr/local/bin/quietpc`;
3. создаёт `/etc/quietpc/config.toml` с UID/GID пользователя из `SUDO_USER`;
4. ставит и запускает `quietpc.service`;
5. добавляет `options it87 ignore_resource_conflict=1` в `/etc/modprobe.d`,
   если параметр ещё нигде не задан (автозагрузку модуля не включает);
6. ставит ярлык приложения и документацию.

Полезные опции: `--user ИМЯ`, `--no-build`, `--no-enable`, `--no-desktop`.
Если конфиг уже существует, он не перезаписывается.

Перед первым включением режима закройте OpenRGB GUI — иначе демон не станет
трогать подсветку и запишет предупреждение в лог.

## Быстрый старт

```bash
quietpc doctor          # проверки: сервис, hwmon, OpenRGB, конфликты
quietpc tui             # интерактивное меню
quietpc on --wait       # включить и дождаться применения
quietpc status          # состояние
quietpc off --wait      # вернуть заводские настройки
```

`quietpc toggle --wait` переключает режим. `quietpc status --json` печатает
полный снимок состояния для скриптов.

### TUI

Запуск: `quietpc tui` или ярлык QuietPC. Интерфейс на русском, управление
клавиатурой (мышь поддерживается в меню).

- Главное меню: `↑`/`↓`, `Enter`, `r` — включить, `o` — выключить, `q` — выход.
- Вентиляторы: `Space` — вкл/выкл канал, `r` — роль (CPU/GPU/Case/Ignore),
  `p` — пресет (Silent/Balanced/Performance), `+`/`-` — минимальный PWM,
  `t` — тест 100 % на 3 секунды, `s` — сохранить настройки.
- RGB: `Space` — исключить устройство, `b` — сохранить базовый профиль,
  `s` — сохранить.
- Питание: `Space` — переключить CPU/GPU, `s` — сохранить.
- `?` — помощь, `Esc` — назад, `Ctrl+C` — выход.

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
exclude = ["Keyboard"]  # подстроки имён, регистр не важен
```

Пользовательские настройки из TUI (роли каналов, пресеты, исключения RGB)
хранятся отдельно в `/var/lib/quietpc/settings.json` и переживают перезапуск
демона.

## Как это устроено

```
quietpc tui / quietpc on|off|status
            │ JSON-строки через Unix-сокет (SO_PEERCRED)
            ▼
     quietpc daemon (root, systemd)
       ├── hwmon: /sys/class/hwmon (it87/nct6775/amdgpu)
       ├── OpenRGB CLI: профили, чёрный цвет, таймауты
       └── PPD / cpufreq / amdgpu power_dpm
```

- Демон опрашивает температуры и применяет кривые раз в 2 секунды.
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
- OpenRGB должен поддерживать вашу плату/контроллер. Список:
  `quietpc probe --rgb` (закрыв GUI).
- Режим не меняет лимиты мощности CPU/GPU и не трогает кулеры, которых нет
  в hwmon.
- Сон/гибернация не блокируются; после пробуждения демон продолжает
  применять кривые к тем же каналам.

## Разработка

```bash
cargo check --all-targets
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo run -- probe          # только чтение, без root
cargo run -- probe --rgb    # запускает OpenRGB, закройте GUI
```

Тесты не трогают железо: `tests/fake_sysfs.rs` строит временное дерево hwmon.
Если `/tmp` переполнен, задайте `TMPDIR` на обычный диск.

Диагностика на реальной машине:

```bash
quietpc probe          # hwmon, температуры, каналы
sudo quietpc probe --load   # попробовать загрузить it87/nct6775
quietpc doctor
journalctl -u quietpc -f
```

## Удаление

```bash
sudo ./scripts/uninstall.sh           # конфиг и состояние сохраняются
sudo ./scripts/uninstall.sh --purge   # удалить всё
```

Остановка сервиса возвращает вентиляторы, RGB и питание в исходное состояние.

## Лицензия

MIT, см. [LICENSE](LICENSE).
