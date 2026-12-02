# Архитектура QuietPC

## Обзор

```
┌──────────────────────────────┐
│ quietpc tui / on / off ...   │  обычный пользователь
│ (ratatui + clap)             │
└──────────────┬───────────────┘
               │ Unix socket, JSON lines
               │ /run/quietpc/control.sock
               │ SO_PEERCRED + права 0660
┌──────────────▼───────────────┐
│ quietpc daemon (root)        │
│  ┌────────────────────────┐  │
│  │ Controller (1 поток)   │  │  poll 0.5–30 c
│  │  fans / power / state  │  │
│  └───────┬────────────────┘  │
│          │ mpsc              │
│  ┌───────▼────────────────┐  │
│  │ RgbWorker (1 поток)    │  │  OpenRGB CLI + timeout
│  └────────────────────────┘  │
└──────┬───────────┬───────────┘
       │           │
   /sys/class    OpenRGB, PPD,
   /hwmon        cpufreq, amdgpu
```

Демон — единственный процесс, который пишет в железо. TUI и CLI никогда не
ходят в sysfs напрямую: это исключает гонки между окнами и командами.

## Компоненты

### CLI (`src/main.rs`)

- разбирает аргументы clap (конфиг можно задать через `--config` или
  `QUIETPC_CONFIG`);
- `tui`, `on`, `off`, `toggle`, `status`, `probe`, `doctor`, `daemon`;
- `--wait` опрашивает статус до завершения применения (до 90 с);
- `probe` по умолчанию только читает; `--load` требует root и может вызвать
  `modprobe`; `--rgb` запускает OpenRGB;
- `doctor` проверяет сервис, hwmon, конфликтующие сервисы, OpenRGB и PPD.

### Конфиг (`src/config.rs`)

Два уровня:

1. `/etc/quietpc/config.toml` — системные параметры (root). Загружается с
   `#[serde(default)]`, затем `sanitized()` зажимает опасные значения
   (интервалы, пороги, минимумы).
2. `/var/lib/quietpc/settings.json` — пользовательские настройки из TUI:
   роли каналов, включение, пресеты, минимумы, исключения RGB, тумблеры
   питания. Пишутся атомарно (временный файл + rename).

### sysfs (`src/sysfs.rs`)

Тонкая обёртка: `read_string`, `read_u32`, `write_string`, `indices_with_prefix`,
`hwmon_paths`. Все пути проходят через `resolve()`; в тестах `with_root()`
подменяет корень на временный каталог. Запись в fake-root усекает обычные
файлы, в реальном sysfs — нет.

### Вентиляторы (`src/hardware.rs`)

**Обнаружение.** Если найдены только каналы `amdgpu` (или ничего), это обычно
значит, что не загружен Super I/O драйвер. Демон при включении режима и
`probe --load` вызывают `modprobe` для `it87`/`nct6775`/`nct6683`; наличие
GPU-канала не блокирует эту попытку.

Роль CPU по умолчанию получает первый не-GPU канал, но затем
`apply_cpu_heuristic()` проверяет метки и обороты: если ровно один не-GPU канал
показывает RPM, CPU-роль переносится на него (`pwm2` вместо пустого `pwm1` —
частая ситуация). Явная роль пользователя из `settings.json` не меняется.

Температура платы выбирается консервативно: сначала датчик с меткой
`SYSTIN`/`SYSTEM`/`MOTHERBOARD`, иначе первый правдоподобный не-`AUXTIN`/
`TSI`/`PCH`/`SMBUS` канал. Значения вне 0..150 °C отбрасываются.

Для каждого `hwmon*/pwmN` с `pwmN_enable` создаётся канал:

- `id = "<hwmon name>:pwmN"` (при коллизии — `#2`);
- роль: `amdgpu` → GPU, первый остальной канал → CPU, дальше Case;
- канал активен, если есть `fanN_input` и роль не Ignore;
- имя берётся из `pwmN_label` / `fanN_label`;
- `mode_supported` — есть ли `pwmN_mode` (не все каналы NCT/IT87 умеют DC);
- `mode` — пользовательский выбор: авто (не трогать режим прошивки), PWM или
  DC. Для роли CPU DC запрещён.

**Кривые.** Пресеты Silent/Balanced/Performance заданы точками
(температура °C → процент). Между точками — линейная интерполяция, затем
перевод в 0..255 с округлением вниз. Итог зажимается в
`[min_pwm, max_pwm]`.

**Регулятор.** Раз в тик:

1. читаются температуры (`k10temp`/`coretemp` → CPU, `amdgpu` temp1/temp2 →
   GPU edge/junction, `nvme` → NVMe, остальные → плата);
2. проверяются аварийные и release-пороги;
3. для каждого канала выбирается температура (Auto/CPU/GPU/Board);
4. `ramp()` ограничивает шаг и не снижает обороты при недостаточном падении
   температуры (гистерезис);
5. `write_pwm()` включает ручной режим (`pwm_enable=1`), при необходимости
   переключает `pwmN_mode` (PWM/DC), пишет PWM, обновляет
   `last_pwm/last_target`.

**Восстановление.** Исходные `pwm_enable`, PWM и `pwm_mode` захватываются до
первой записи. `restore_all()` возвращает PWM и `pwm_mode` в ручном режиме,
затем `pwm_enable`. `release_all()` при аварии делает то же и помечает каналы
`released`, после чего демон в них не пишет. Одноразовый `test_channel()`
снимает собственную копию состояния и восстанавливает её после теста.

### Питание (`src/power.rs`)

- CPU: если доступен `powerprofilesctl` — сохранить текущий профиль и
  выставить `power-saver`; иначе сохранить governor и выставить `powersave`
  на всех CPU. При активных TLP/tuned прямой governor не трогается.
- GPU: `/sys/class/drm/card*/device/power_dpm_force_performance_level` →
  `low`; исходное значение сохраняется.
- `restore()` возвращает профиль/governor/уровень GPU.

### RGB (`src/openrgb.rs`, `src/daemon/rgb.rs`)

- Бинарник ищется в конфиге, `/usr/bin/openrgb`, затем в `PATH`.
- Каждый вызов — отдельный процесс:
  `openrgb --config <state>/openrgb --noautoconnect --loglevel 1 ...`
  с `HOME`/`XDG_CONFIG_HOME` внутри state-каталога.
- `wait_timeout` ограничивает вызов (`timeout_secs`, по умолчанию 25 с).
- Вызовы сериализуются `flock`-блокировкой `openrgb.lock`, чтобы демон и
  `probe --rgb` не управляли контроллером одновременно.
- Перед работой проверяется, не запущен ли GUI/server; при конфликте RGB
  пропускается.
- Первое включение: `-sp quietpc-before` (сохранить профиль), затем для
  каждого устройства `-d <index> -m Static -c 000000`.
- Выключение: `-p quietpc-before`.
- Исключения — подстроки имён, регистр не важен.
- Все операции идут через `RgbWorker` (mpsc), поэтому медленный контроллер не
  блокирует опрос температур. Результат забирается в `poll_rgb()`; при неудаче
  выключение RGB повторяется через 60 с.

### IPC (`src/ipc.rs`)

- `UnixListener` в `/run/quietpc/control.sock`, права `0660`,
  `chown` на `allowed_uid:allowed_gid`.
- Каждый клиент — отдельный поток; запрос — одна JSON-строка, ответ — одна
  строка.
- `SO_PEERCRED` проверяет UID; чужой UID получает `ok:false`.
- Таймауты чтения/записи — 10 с.

Типы запросов: `ping`, `status`, `on`, `off`, `toggle`, `probe`,
`set_settings`, `test_fan`, `save_rgb_baseline`, `shutdown`.

Пример:

```json
{"cmd":"on"}
{"version":1,"ok":true,"data":null}
```

### Состояние (`src/state.rs`)

`/var/lib/quietpc/state.json`:

```json
{
  "version": 1,
  "boot_id": "…",
  "active": false,
  "fan_originals": {"it87:pwm1": {"enable": 2, "pwm": 128, "mode": 1}},
  "rgb_baseline_saved": true,
  "rgb_off_applied": false,
  "power_backup": {"ppd_profile": "balanced", "governor": null, "gpu_level": "auto"},
  "updated_at": 0
}
```

При старте демон сравнивает `boot_id` с текущим. Если загрузка сменилась,
`active` сбрасывается, исходники и power backup очищаются — настройки прошлой
загрузки не применяются. `resume_on_boot=true` позволяет включить режим
заново, но исходники всё равно захватываются заново.

Запись атомарная (`.json.tmp` + rename).

## Жизненный цикл режима

### Включение (`on`)

1. phase = `applying`; при пустом списке каналов — `probe_modules()`.
2. `fans.activate()`: сохранить оригиналы, применить кривые.
3. `power.apply()`: PPD/governor/GPU, сохранить backup.
4. RGB: если базовый профиль ещё не сохранён — сохранить, иначе выключить
   подсветку. Операция ставится в очередь.
5. `state.active = true`, phase = `on`.

### Периодический тик

`poll_rgb()` → забрать результат фоновой задачи; `tick()` → обновить
температуры, применить кривые (если active), раз в секунду обновить питание;
`refresh_snapshot()` → опубликовать снимок для status/TUI.

### Выключение (`off`, SIGTERM, shutdown)

1. phase = `releasing`.
2. `fans.restore_all()` — вернуть PWM, `pwm_mode` и `pwm_enable`.
3. `power.restore()` — вернуть PPD/governor/GPU.
4. Если подсветка выключалась — поставить restore профиля.
5. `active = false`, сохранить состояние.
6. При остановке демона — подождать до 8 с завершения RGB-задачи.

## Обработка ошибок

- Ошибка канала не роняет демон: канал помечается `available=false`,
  причина — в `last_error` и логе.
- OpenRGB-ошибка не откатывает вентиляторы и питание; она видна в статусе,
  выключение RGB повторяется.
- Ошибка PPD/governor фиксируется в `PowerSnapshot.error`, остальные
  подсистемы продолжают работать.
- Демон не делает `unwrap()` на границах железа; отсутствующие файлы — это
  нормальный сценарий (ноутбуки, виртуалки).

## Тестирование

- Юнит-тесты: интерполяция, минимумы, ramp/hysteresis, парсинг OpenRGB,
  санитайзинг конфига, boot reconciliation, IPC peercred.
- `tests/fake_sysfs.rs`: временное дерево `sys/class/hwmon/hwmon0` с it87,
  двумя каналами и температурами. Проверяет захват каналов, минимумы,
  восстановление оригиналов и аварийный разгон.
- Реальное железо проверяется только вручную через `probe`/`doctor`.
