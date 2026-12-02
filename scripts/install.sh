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
MODPROBE_FILE="/etc/modprobe.d/quietpc-it87.conf"

TARGET_USER="${QUIETPC_USER:-${SUDO_USER:-}}"
BUILD=1
ENABLE=1
DESKTOP=1

usage() {
  cat <<'EOF'
Использование: sudo ./scripts/install.sh [опции]

Опции:
  --user ИМЯ        пользователь, которому разрешено управление (по умолчанию SUDO_USER)
  --no-build        не собирать, использовать готовый target/release/quietpc
  --no-enable       установить, но не запускать сервис
  --no-desktop      не устанавливать ярлык приложения
  -h, --help        эта справка

Скрипт не трогает существующий /etc/quietpc/config.toml.
EOF
}

while (($#)); do
  case "$1" in
    --user)
      TARGET_USER="${2:?--user требует имя}"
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
      echo "Неизвестная опция: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [[ $EUID -ne 0 ]]; then
  echo "Запустите через sudo: sudo ./scripts/install.sh" >&2
  exit 1
fi

if [[ -z "$TARGET_USER" || "$TARGET_USER" == "root" ]]; then
  TARGET_USER="$(getent passwd | awk -F: '$3 >= 1000 && $3 < 60000 && $7 !~ /(nologin|false)$/ {print $1; exit}')"
fi
if [[ -z "$TARGET_USER" ]] || ! id "$TARGET_USER" >/dev/null 2>&1; then
  echo "Не удалось определить обычного пользователя. Укажите: --user ИМЯ" >&2
  exit 1
fi
TARGET_UID="$(id -u "$TARGET_USER")"
TARGET_GID="$(id -g "$TARGET_USER")"

echo "==> QuietPC: установка для пользователя $TARGET_USER ($TARGET_UID:$TARGET_GID)"

for svc in fancontrol coolercontrol; do
  if systemctl is-active --quiet "$svc" 2>/dev/null; then
    echo "ВНИМАНИЕ: сервис $svc активен. Он тоже управляет вентиляторами —"
    echo "         возможен конфликт. Отключите его: sudo systemctl disable --now $svc"
  fi
done

if ((BUILD)); then
  if ! command -v cargo >/dev/null; then
    echo "cargo не найден. Установите Rust или используйте --no-build с готовым бинарником." >&2
    exit 1
  fi
  echo "==> Сборка release-бинарника"
  (cd "$PROJECT_DIR" && cargo build --release)
fi
if [[ ! -x "$PROJECT_DIR/target/release/quietpc" ]]; then
  echo "Нет $PROJECT_DIR/target/release/quietpc" >&2
  exit 1
fi

echo "==> Файлы"
install -d -m 0755 "$(dirname "$BIN_PATH")"
install -m 0755 "$PROJECT_DIR/target/release/quietpc" "$BIN_PATH"
install -d -m 0700 "$STATE_DIR"
install -d -m 0755 "$CONFIG_DIR" "$DOC_DIR"

if [[ -f "$CONFIG_PATH" ]]; then
  echo "    конфиг уже существует, не перезаписываю: $CONFIG_PATH"
else
  sed -e "s/^allowed_uid = .*/allowed_uid = $TARGET_UID/" \
      -e "s/^allowed_gid = .*/allowed_gid = $TARGET_GID/" \
      "$PROJECT_DIR/packaging/config.toml.example" >"$CONFIG_PATH"
  chmod 0644 "$CONFIG_PATH"
  echo "    создан $CONFIG_PATH"
fi

install -m 0644 "$PROJECT_DIR/packaging/quietpc.service" "$UNIT_PATH"
install -m 0644 "$PROJECT_DIR/README.md" "$DOC_DIR/README.md"
if [[ -f "$PROJECT_DIR/docs/SAFETY.md" ]]; then
  install -m 0644 "$PROJECT_DIR/docs/SAFETY.md" "$DOC_DIR/SAFETY.md"
fi
if ((DESKTOP)); then
  install -d -m 0755 /usr/share/applications
  install -m 0644 "$PROJECT_DIR/packaging/quietpc.desktop" /usr/share/applications/quietpc.desktop
fi

# it87 часто конфликтует с ACPI-описанием ресурсов на дешёвых платах.
# Параметр нужен только в момент загрузки модуля; автозагрузку не включаем,
# чтобы вне тихого режима вентиляторами продолжал управлять BIOS.
if grep -RqsE '^[[:space:]]*options[[:space:]]+it87([[:space:]]|$)' /etc/modprobe.d /etc/modprobe.conf 2>/dev/null; then
  echo "    параметры it87 уже заданы в /etc/modprobe.d — не меняю"
else
  printf 'options it87 ignore_resource_conflict=1\n' >"$MODPROBE_FILE"
  echo "    создан $MODPROBE_FILE"
fi

echo "==> systemd"
systemctl daemon-reload
if ((ENABLE)); then
  systemctl enable quietpc.service
  # restart, not `enable --now`: on an already running service `start` is a
  # no-op, so an updated binary would keep running the old daemon.
  systemctl restart quietpc.service
  sleep 1
  systemctl --no-pager --lines=5 status quietpc.service || true
else
  echo "    сервис установлен, но не запущен (--no-enable)"
fi

cat <<EOF

Готово.
  Проверка:      quietpc doctor
  Меню:          quietpc tui
  Включить:      quietpc on --wait
  Выключить:     quietpc off --wait
  Логи:          journalctl -u quietpc -f

Первый запуск режима загрузит it87 (если нужно) и сохранит профиль RGB
"quietpc-before" в /var/lib/quietpc/openrgb. Закройте OpenRGB GUI перед этим.
EOF
