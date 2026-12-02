#!/usr/bin/env bash
# Установка QuietPC. Запускать только осознанно: скрипт меняет систему.
set -euo pipefail

PROJECT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_PATH="/usr/local/bin/quietpc"
UNIT_PATH="/etc/systemd/system/quietpc.service"
CONFIG_DIR="/etc/quietpc"
CONFIG_PATH="$CONFIG_DIR/config.toml"
STATE_DIR="/var/lib/quietpc"
DOC_DIR="/usr/share/doc/quietpc"
ICON_DIR="/usr/share/icons/hicolor/scalable/apps"
MODPROBE_FILE="/etc/modprobe.d/quietpc-it87.conf"

TARGET_USER="${QUIETPC_USER:-${SUDO_USER:-}}"
BUILD=1
ENABLE=1
DESKTOP=1
BIN_SOURCE=""

# Цвета только на терминале и только если их не отключили явно.
if [[ -t 1 && -z "${NO_COLOR:-}" && "${TERM:-}" != "dumb" ]]; then
  C_ACCENT=$'\033[36m'
  C_OK=$'\033[32m'
  C_WARN=$'\033[33m'
  C_ERR=$'\033[31m'
  C_MUTED=$'\033[90m'
  C_BOLD=$'\033[1m'
  C_RESET=$'\033[0m'
else
  C_ACCENT="" C_OK="" C_WARN="" C_ERR="" C_MUTED="" C_BOLD="" C_RESET=""
fi

step() { printf '%s==>%s %s\n' "$C_ACCENT" "$C_RESET" "$*"; }
ok() { printf '%s✓%s %s\n' "$C_OK" "$C_RESET" "$*"; }
warn() { printf '%s⚠%s %s\n' "$C_WARN" "$C_RESET" "$*"; }
fail() { printf '%s✗%s %s\n' "$C_ERR" "$C_RESET" "$*" >&2; }

usage() {
  cat <<'EOF'
Использование: sudo ./scripts/install.sh [опции]

Опции:
  --user ИМЯ        пользователь, которому разрешено управление (по умолчанию SUDO_USER)
  --bin ПУТЬ        установить готовый бинарник (отключает сборку)
  --no-build        не собирать, использовать готовый бинарник рядом со скриптом
  --no-enable       установить, но не запускать сервис
  --no-desktop      не устанавливать ярлык и иконку приложения
  -h, --help        эта справка

Без --bin скрипт ищет ./quietpc рядом со скриптом, затем target/release/quietpc.
Скрипт не трогает существующий /etc/quietpc/config.toml.
EOF
}

while (($#)); do
  case "$1" in
    --user)
      TARGET_USER="${2:?--user требует имя}"
      shift 2
      ;;
    --bin)
      BIN_SOURCE="${2:?--bin требует путь}"
      BUILD=0
      shift 2
      ;;
    --no-build) BUILD=0; shift ;;
    --no-enable) ENABLE=0; shift ;;
    --no-desktop) DESKTOP=0; shift ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      fail "Неизвестная опция: $1"
      usage >&2
      exit 2
      ;;
  esac
done

if [[ $EUID -ne 0 ]]; then
  fail "Запустите через sudo: sudo ./scripts/install.sh"
  exit 1
fi

if [[ -z "$TARGET_USER" || "$TARGET_USER" == "root" ]]; then
  TARGET_USER="$(getent passwd | awk -F: '$3 >= 1000 && $3 < 60000 && $7 !~ /(nologin|false)$/ {print $1; exit}')"
fi
if [[ -z "$TARGET_USER" ]] || ! id "$TARGET_USER" >/dev/null 2>&1; then
  fail "Не удалось определить обычного пользователя. Укажите: --user ИМЯ"
  exit 1
fi
TARGET_UID="$(id -u "$TARGET_USER")"
TARGET_GID="$(id -g "$TARGET_USER")"

step "QuietPC: установка для пользователя $C_BOLD$TARGET_USER$C_RESET ($TARGET_UID:$TARGET_GID)"

for svc in fancontrol coolercontrol; do
  if systemctl is-active --quiet "$svc" 2>/dev/null; then
    warn "сервис $svc активен и тоже управляет вентиляторами — возможен конфликт"
    printf '   %sотключите: sudo systemctl disable --now %s%s\n' "$C_MUTED" "$svc" "$C_RESET"
  fi
done

if ((BUILD)); then
  if ! command -v cargo >/dev/null; then
    fail "cargo не найден. Установите Rust или используйте --bin ПУТЬ."
    exit 1
  fi
  step "Сборка release-бинарника"
  (cd "$PROJECT_DIR" && cargo build --release)
fi

if [[ -n "$BIN_SOURCE" ]]; then
  SOURCE_BIN="$BIN_SOURCE"
elif [[ -x "$PROJECT_DIR/quietpc" ]]; then
  SOURCE_BIN="$PROJECT_DIR/quietpc"
elif [[ -x "$PROJECT_DIR/target/release/quietpc" ]]; then
  SOURCE_BIN="$PROJECT_DIR/target/release/quietpc"
else
  fail "Не найден бинарник. Соберите его или укажите --bin ПУТЬ."
  exit 1
fi
if [[ ! -x "$SOURCE_BIN" ]]; then
  fail "Бинарник не исполняемый: $SOURCE_BIN"
  exit 1
fi

step "Файлы"
install -d -m 0755 "$(dirname "$BIN_PATH")"
install -m 0755 "$SOURCE_BIN" "$BIN_PATH"
install -d -m 0700 "$STATE_DIR"
install -d -m 0755 "$CONFIG_DIR" "$DOC_DIR"
ok "бинарник: $BIN_PATH"

if [[ -f "$CONFIG_PATH" ]]; then
  printf '   %sконфиг уже существует, не перезаписываю: %s%s\n' "$C_MUTED" "$CONFIG_PATH" "$C_RESET"
else
  sed -e "s/^allowed_uid = .*/allowed_uid = $TARGET_UID/" \
      -e "s/^allowed_gid = .*/allowed_gid = $TARGET_GID/" \
      "$PROJECT_DIR/packaging/config.toml.example" >"$CONFIG_PATH"
  chmod 0644 "$CONFIG_PATH"
  ok "создан $CONFIG_PATH"
fi

install -m 0644 "$PROJECT_DIR/packaging/quietpc.service" "$UNIT_PATH"
for doc in README.md README.ru.md CHANGELOG.md LICENSE docs/SAFETY.md docs/ARCHITECTURE.md; do
  if [[ -f "$PROJECT_DIR/$doc" ]]; then
    install -m 0644 "$PROJECT_DIR/$doc" "$DOC_DIR/$(basename "$doc")"
  fi
done
ok "документация: $DOC_DIR"

if ((DESKTOP)); then
  install -d -m 0755 /usr/share/applications "$ICON_DIR"
  install -m 0644 "$PROJECT_DIR/packaging/quietpc.desktop" /usr/share/applications/quietpc.desktop
  install -m 0644 "$PROJECT_DIR/packaging/quietpc.svg" "$ICON_DIR/quietpc.svg"
  if command -v gtk-update-icon-cache >/dev/null; then
    gtk-update-icon-cache -q -t /usr/share/icons/hicolor || true
  fi
  ok "ярлык и иконка установлены"
fi

# it87 часто конфликтует с ACPI-описанием ресурсов на дешёвых платах.
# Параметр нужен только в момент загрузки модуля; автозагрузку не включаем,
# чтобы вне тихого режима вентиляторами продолжал управлять BIOS.
if grep -RqsE '^[[:space:]]*options[[:space:]]+it87([[:space:]]|$)' /etc/modprobe.d /etc/modprobe.conf 2>/dev/null; then
  printf '   %sпараметры it87 уже заданы в /etc/modprobe.d — не меняю%s\n' "$C_MUTED" "$C_RESET"
else
  printf 'options it87 ignore_resource_conflict=1\n' >"$MODPROBE_FILE"
  ok "создан $MODPROBE_FILE"
fi

step "systemd"
systemctl daemon-reload
if ((ENABLE)); then
  systemctl enable quietpc.service
  # restart, not `enable --now`: on an already running service `start` is a
  # no-op, so an updated binary would keep running the old daemon.
  systemctl restart quietpc.service
  sleep 1
  systemctl --no-pager --lines=5 status quietpc.service || true
  ok "сервис quietpc запущен"
else
  printf '   %sсервис установлен, но не запущен (--no-enable)%s\n' "$C_MUTED" "$C_RESET"
fi

cat <<EOF

${C_OK}${C_BOLD}Готово.${C_RESET}
  Проверка:      quietpc doctor
  Меню:          quietpc tui
  Включить:      quietpc on --wait
  Выключить:     quietpc off --wait
  Логи:          journalctl -u quietpc -f

Первый запуск режима загрузит it87 (если нужно) и сохранит профиль RGB
"quietpc-before" в /var/lib/quietpc/openrgb. Запущенный OpenRGB GUI/server
закрывается автоматически при включении режима ([rgb] kill_running).
EOF
