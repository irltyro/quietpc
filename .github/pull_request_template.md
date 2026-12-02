## Summary

<!-- What changed and why? Link related issues. -->

## Type of change

- [ ] Bug fix
- [ ] New feature
- [ ] UI / CLI polish
- [ ] Documentation
- [ ] Packaging / CI
- [ ] Refactor without behaviour changes

## Testing

<!-- Commands you ran and, if relevant, hardware you tested on. -->

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo build --release
```

- [ ] Tested with the mock daemon (`cargo run --example mock-daemon -- --animate`)
- [ ] Tested on real hardware (describe board and channels)
- [ ] Not tested on hardware (explain why)

## Safety checklist

- [ ] The CPU fan still never stops and stays at or above its minimum PWM.
- [ ] Emergency thresholds and firmware hand-back still work.
- [ ] Original `pwm_enable`, PWM and `pwm_mode` are still restored.
- [ ] `status --json` output is unchanged, or the change is documented.
- [ ] Tests do not write to real sysfs, run `modprobe` or touch system files.
- [ ] User-facing strings and TUI remain in Russian; docs are updated where needed.

## Screenshots

<!-- For UI changes, add before/after images. Use demo data only. -->
