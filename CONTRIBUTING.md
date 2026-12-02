# Contributing to QuietPC

Thanks for helping make Linux desktops quieter. QuietPC controls real fans, so
correctness and safety matter more than feature count.

## Before you start

- Read [AGENTS.md](AGENTS.md) — it lists the invariants that must not be broken.
- Read [docs/SAFETY.md](docs/SAFETY.md) if you touch fan curves, PWM, restore or
  emergency handling.
- For a large change, open an issue first so we can agree on the approach.

## Development setup

Requirements: Linux with systemd and hwmon, Rust 1.88+ (edition 2024), and
OpenRGB for RGB work. The daemon needs root; the TUI/CLI does not.

```bash
git clone https://github.com/irltyro/quietpc.git
cd quietpc
cargo build
```

You do not need real hardware to work on the interface:

```bash
cargo run --example mock-daemon -- --socket /tmp/quietpc-demo.sock --animate
```

Then point a client at it:

```bash
cat >/tmp/quietpc-demo.toml <<'EOF'
[daemon]
socket_path = "/tmp/quietpc-demo.sock"
EOF

QUIETPC_CONFIG=/tmp/quietpc-demo.toml cargo run -- tui
QUIETPC_CONFIG=/tmp/quietpc-demo.toml cargo run -- status
```

The mock daemon only answers JSON lines on a Unix socket. It never reads or
writes sysfs and never calls OpenRGB.

## Checks

Run all of these before opening a pull request:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo build --release
```

If `/tmp` is a small tmpfs, put test temp files on a real disk:

```bash
TMPDIR="$HOME/.cache/quietpc-test-tmp" cargo test
```

Tests must never write to real sysfs, run `modprobe`, install services or touch
system files. Integration tests build a temporary hwmon tree
(`tests/fake_sysfs.rs`).

## Code and documentation

- User-facing strings, logs and the TUI are in Russian; identifiers, file names
  and APIs are in English.
- Keep `status --json` stable. It is a scripting interface.
- New config fields need `#[serde(default)]`, a `Default` value, clamping in
  `sanitized()`, an example in `packaging/config.toml.example`, README updates
  and tests where practical.
- No new network dependencies, no telemetry, no cloud calls.
- Use `Sysfs` for sysfs access instead of `std::fs` (except reading
  `/proc/sys/kernel/random/boot_id`).
- Avoid `unwrap()`/`expect()` in production code.
- Public documentation is bilingual: [README.md](README.md) (English) and
  [README.ru.md](README.ru.md) (Russian). Internal `docs/*.md`, `AGENTS.md` and
  `CHANGELOG.md` are in Russian.
- When behaviour changes, update `CHANGELOG.md` and the relevant README section
  in both languages.

## Commits

Use small, atomic commits with an imperative subject and a short prefix, for
example:

```
ui: add fan PWM bars to the dashboard
cli: colorize doctor output
docs: add English README
```

Russian or English is fine — keep it consistent within a series.

## Pull requests

- Describe what changed and why.
- List the commands you ran and whether you tested on hardware.
- For UI changes, add screenshots or a short recording with demo data only.
- Confirm the safety checklist in the PR template.
- Link the issue the PR closes, if any.

## License

By contributing you agree that your work is licensed under the MIT license, as
described in [LICENSE](LICENSE).
