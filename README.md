# QuietPC

**English** · [Русский](README.ru.md)

![QuietPC banner](docs/assets/banner.png)

[![CI](https://github.com/irltyro/quietpc/actions/workflows/ci.yml/badge.svg)](https://github.com/irltyro/quietpc/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/irltyro/quietpc?display_name=tag)](https://github.com/irltyro/quietpc/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust 1.88+](https://img.shields.io/badge/rust-1.88%2B-orange.svg)](Cargo.toml)
[![Linux](https://img.shields.io/badge/platform-Linux-lightgrey.svg)](#requirements)

QuietPC turns a noisy Linux desktop into a quiet one with a single switch:
it turns RGB off, applies gentle fan curves and enables CPU/GPU power saving.
Switching the mode off restores the factory state.

Tested on CachyOS (Arch-based), Ryzen 5 5600 + RX 6700 XT and a JGINYUE
B450M-TI/ARGB motherboard. It should work on any distribution with systemd,
hwmon and OpenRGB; the OpenRGB binary path is configurable.

## Screenshots

| Dashboard | Fan settings |
|---|---|
| [![QuietPC dashboard](docs/assets/dashboard.png)](docs/assets/dashboard.png) | [![QuietPC fan settings](docs/assets/fans.png)](docs/assets/fans.png) |

## Why

- **One switch instead of five apps.** RGB, fans and power saving change
  together; one command (or a TUI key) restores everything.
- **Safety before silence.** The CPU fan never stops, emergency temperatures
  force full speed, and original PWM settings are always saved first.
- **Root daemon, unprivileged UI.** The TUI/CLI talks to the daemon over a
  local Unix socket; day-to-day use does not need `sudo`.
- **No cloud, no telemetry.** Only local sysfs, OpenRGB and standard
  power-management interfaces.

## What the mode does

| Subsystem | Enable quiet mode | Disable quiet mode |
|---|---|---|
| RGB | Saves the `quietpc-before` profile, sets devices to black | Restores the saved profile |
| Fans | Captures PWM, switches a channel to DC/PWM if needed, applies quiet curves with hysteresis | Restores original `pwm_enable`, PWM and `pwm_mode` |
| CPU | PPD `power-saver`, otherwise governor `powersave` | Restores the original profile/governor |
| GPU | AMD `power_dpm_force_performance_level=low` | Restores the original level |

All of this is done by a root daemon. The user-facing TUI/CLI talks to it over
the Unix socket `/run/quietpc/control.sock`, so it does not need `sudo`.

## Safety first

- The CPU fan **never** stops: 20 % minimum by default (30 % in the example
  config).
- 90 °C CPU or 100 °C GPU → all fans at 100 %.
- 95 °C CPU or 105 °C GPU for two consecutive ticks → control returns to the
  firmware.
- Original PWM, `pwm_enable` and `pwm_mode` values are captured before the
  first write and restored on disable, service stop, SIGTERM and reboot
  (tracked with `boot_id`).
- The CPU channel is never switched to DC mode: a 3-pin fan can stop at low
  duty cycle. DC is available only for case channels.
- If an OpenRGB GUI/server is already running, enabling quiet mode closes it
  automatically (SIGTERM, then SIGKILL after 3 s). Disable this with
  `[rgb] kill_running = false`.
- The daemon does not block suspend or hibernation.

A full threat model and recovery guide: [docs/SAFETY.md](docs/SAFETY.md)
(Russian).

## Requirements

- Linux with systemd, a kernel with `hwmon` and `cpufreq`;
- Rust 1.88+ and cargo (only when building from source);
- OpenRGB for RGB control;
- `power-profiles-daemon` is recommended but optional;
- root access to install and run the daemon.

## Installation

### From a release (no Rust toolchain)

Download the archive for `x86_64-unknown-linux-gnu` from
[Releases](https://github.com/irltyro/quietpc/releases), verify the checksum,
then:

```bash
sha256sum -c quietpc-*.tar.gz.sha256
tar xf quietpc-*.tar.gz
cd quietpc-*/
sudo ./scripts/install.sh --no-build
```

`install.sh` finds the prebuilt `quietpc` binary next to the script. You can
also pass an explicit path:

```bash
sudo ./scripts/install.sh --bin /path/to/quietpc
```

The installer:

1. installs the binary to `/usr/local/bin/quietpc`;
2. creates `/etc/quietpc/config.toml` with the UID/GID of `SUDO_USER`;
3. installs and starts `quietpc.service`;
4. adds `options it87 ignore_resource_conflict=1` to `/etc/modprobe.d` if
   no such option exists yet (it does not enable module autoloading);
5. installs the desktop entry, icon, README and documentation.

Useful options: `--user NAME`, `--bin PATH`, `--no-build`, `--no-enable`,
`--no-desktop`. An existing config is never overwritten.

### From source

```bash
git clone https://github.com/irltyro/quietpc.git
cd quietpc
sudo ./scripts/install.sh
```

You do not need to close OpenRGB manually before the first activation. If a
GUI or server is running, QuietPC closes it automatically and writes this to
the log; disable this with `[rgb] kill_running = false`.

## Quick start

```bash
quietpc doctor          # service, hwmon, OpenRGB, conflicts
quietpc tui             # interactive menu
quietpc on --wait       # enable and wait for completion
quietpc status          # current state
quietpc off --wait      # restore factory settings
```

`quietpc toggle --wait` flips the mode. `quietpc status --json` prints the
full snapshot for scripts. Human-readable output is colored only on a
terminal; `NO_COLOR=1` and redirection produce clean text.

### TUI

Start with `quietpc tui` or the QuietPC desktop entry. The interface is in
Russian and keyboard-driven (the main menu also supports the mouse).

- Main menu: `↑`/`↓`, `Enter`; `r` enables, `o` disables, `q` quits.
- Fans: `Space` toggles a channel, `r` cycles the role (CPU/GPU/Case/Ignore),
  `p` cycles the preset (Silent/Balanced/Performance), `m` cycles the channel
  mode (auto/PWM/DC), `+`/`-` adjust the minimum PWM, `t` tests 100 % for
  3 seconds, `s` saves.
- RGB: `Space` excludes a device, `b` saves the baseline profile, `s` saves.
- Power: `Space` toggles CPU/GPU power saving, `s` saves.
- `?` opens help, `Esc` goes back (or `q` in submenus), `Ctrl+C` quits.

## Configuration

File: `/etc/quietpc/config.toml` (example:
[packaging/config.toml.example](packaging/config.toml.example)). After edits:

```bash
sudo systemctl restart quietpc
```

Key settings:

```toml
[fans]
cpu_min_pwm = 76        # ~30 %, never below 20 %
case_min_pwm = 64       # ~25 %
gpu_min_pwm = 51        # ~20 %
allow_gpu_zero = true   # GPU may stop at <= 45 °C
ramp_step = 16          # smooth ramp, ~6 % per tick
hysteresis_c = 3.0
emergency_cpu_c = 90.0
release_cpu_c = 95.0

[rgb]
binary = "/usr/bin/openrgb"
baseline_profile = "quietpc-before"
kill_running = true      # close a running OpenRGB before enabling
exclude = ["Keyboard"]  # case-insensitive name substrings
```

Settings made in the TUI (channel roles, presets, RGB exclusions) are stored
separately in `/var/lib/quietpc/settings.json` and survive daemon restarts.

## How it works

```mermaid
flowchart LR
  U[User] -->|no sudo| C[quietpc CLI / TUI]
  C -->|JSON lines over Unix socket<br/>SO_PEERCRED| D[quietpc daemon<br/>root + systemd]
  D --> H[/sys/class/hwmon/]
  D --> O[OpenRGB CLI]
  D --> P[PPD / cpufreq / amdgpu]
  D --> S[(state.json<br/>settings.json)]
```

- The daemon polls temperatures and applies curves periodically.
- OpenRGB runs as short-lived processes with a timeout: a hung JGINYUE
  controller cannot block the main loop.
- State (`state.json`) is tied to `boot_id`: after a reboot, settings from the
  previous boot are not applied; BIOS is the safe baseline.
- The socket is `0660` and owned by `allowed_uid:allowed_gid`; other UIDs are
  rejected.

More details: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) (Russian).

## Limitations

- Do not run `fancontrol`, `coolercontrol`, TLP/tuned and QuietPC on the same
  channels. `quietpc doctor` warns about active conflicts.
- On some boards `it87` conflicts with ACPI; `ignore_resource_conflict=1`
  helps (the installer adds it). If channels still do not appear, configure
  the fans in BIOS.
- Laptop EC fans often do not expose PWM through hwmon; such channels stay
  under firmware control.
- If a 3-pin case fan does not react to PWM, switch its channel to DC:
  Fans screen → `m` (auto → PWM → DC) → `t` to test → `s`. Channels without
  `pwmN_mode` support PWM only. DC is intentionally forbidden for the CPU
  channel.
- OpenRGB must support your board/controller. Check with
  `quietpc probe --rgb`.
- The mode does not change CPU/GPU power limits and does not touch coolers
  that hwmon does not expose.
- Suspend/hibernation are not blocked; after resume the daemon keeps applying
  curves to the same channels.

## Troubleshooting

```bash
quietpc probe                # hwmon, temperatures, channels (read-only)
sudo quietpc probe --load    # try loading it87/nct6775
quietpc doctor               # conflicts, permissions, service
journalctl -u quietpc -f     # daemon log
```

If the first probe shows `role=cpu` on a channel with `0 rpm`, the daemon will
move the CPU role to the only spinning non-GPU channel on startup. You can
inspect and change roles in the TUI with `r`.

## Development

```bash
cargo check --all-targets
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check

cargo run -- probe          # read-only, no root
cargo run -- probe --rgb    # starts OpenRGB; close the GUI first
```

Tests never touch real hardware: `tests/fake_sysfs.rs` builds a temporary
hwmon tree. If `/tmp` is a small tmpfs, point `TMPDIR` at a real disk.

See [CONTRIBUTING.md](CONTRIBUTING.md) and [AGENTS.md](AGENTS.md) for the
invariants that must not be broken. Internal docs are in Russian.

## Security

QuietPC runs a root daemon that writes to hwmon. Please report vulnerabilities
privately using [SECURITY.md](SECURITY.md) or GitHub Security Advisories, not in
a public issue.

## Uninstall

```bash
sudo ./scripts/uninstall.sh           # keeps config and state
sudo ./scripts/uninstall.sh --purge   # removes everything
```

Stopping the service restores fans, RGB and power settings.

## License

MIT, see [LICENSE](LICENSE).
