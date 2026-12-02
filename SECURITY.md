# Security policy

QuietPC runs a root daemon that writes to `/sys/class/hwmon`, starts OpenRGB and
changes CPU/GPU power settings. A bug can therefore affect hardware safety, not
only data. Please report security issues privately.

## Supported versions

| Version | Supported |
|---|---|
| `0.1.x` | Yes |
| Older / unreleased snapshots | No |

## Reporting a vulnerability

Use GitHub's private vulnerability reporting:

<https://github.com/irltyro/quietpc/security/advisories/new>

Do **not** open a public issue for a vulnerability. Please include:

- affected version or commit;
- steps to reproduce;
- impact (privilege boundary, fan behaviour, data, denial of service);
- relevant logs with personal data removed;
- a suggested fix, if you have one.

You will get an acknowledgement as soon as possible. This is a hobby project,
so there is no guaranteed response time and no bug bounty. Please give a
reasonable window for a fix before publishing details.

## Scope

In scope:

- escaping the Unix-socket UID check or the root/client privilege boundary;
- making the daemon write outside the intended hwmon/sysfs paths;
- bypassing fan minimums, emergency thresholds or firmware hand-back;
- command injection through configuration, device names or OpenRGB output;
- symlink or path tricks around `state.json`, `settings.json`, profiles or the
  control socket;
- crashes or hangs that leave fans in an unsafe state.

Out of scope:

- physical access and an already-root attacker;
- unsupported boards where hwmon does not expose the fans;
- OpenRGB upstream bugs (report them to the OpenRGB project);
- the phantom `AUXTIN*` sensor issue already documented in `CHANGELOG.md`;
- social engineering and denial of service against your own machine.

## Safe testing

Do not test exploits on hardware you cannot afford to overheat. Use the mock
daemon and the temporary hwmon tree from `tests/fake_sysfs.rs` when possible.
Never attach BIOS dumps, tokens, private keys or full home-directory listings to
a report.
