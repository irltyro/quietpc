#!/usr/bin/env bash
# Удаление QuietPC. По умолчанию конфиг и состояние сохраняются.
set -euo pipefail

BIN_PATH="/usr/local/bin/quietpc"
UNIT_PATH="/etc/systemd/system/quietpc.service"
CONFIG_DIR="/etc/quietpc"
STATE_DIR="/var/lib/quietpc"
DOC_DIR="/usr/share/doc/quietpc"
DESKTOP_FILE="/usr/share/applications/quietpc.desktop"
ICON_FILE="/usr/share/icons/hicolor/scalable/apps/quietpc.svg"
MODPROBE_FILE="/etc/modprobe.d/quietpc-it87.conf"
PURGE=0

if [[ -t 1 && -z "${NO_COLOR:-}" && "${TERM:-}" != "dumb" ]]; then
  C_ACCENT=$'\033[36m'
  C_OK=$'\033[32m'
  C_MUTED=$'\033[90m'
  C_RESET=$'\033[0m'
else
  C_ACCENT="" C_OK="" C_MUTED="" C_RESET=""
fi

step() { printf '%s==>%s %s\n' "$C_ACCENT" "$C_RESET" "$*"; }
ok() { printf '%s✓%s %s\n' "$C_OK" "$C_RESET" "$*"; }

usage() {
  cat <<'EOF'
Использование: sudo ./scripts/uninstall.sh [опции]

Опции:
  --purge   удалить также /etc/quietpc и /var/lib/quietpc
  -h, --help
EOF
}

while (($#)); do
  case "$1" in
    --purge) PURGE=1; shift ;;
    -h | --help) usage; exit 0 ;;
    *) echo "Неизвестная опция: $1" >&2; usage >&2; exit 2 ;;
  esac
done

if [[ $EUID -ne 0 ]]; then
  echo "Запустите через sudo: sudo ./scripts/uninstall.sh" >&2
  exit 1
fi

step "Останавливаю сервис (демон вернёт вентиляторы и RGB в исходное состояние)"
systemctl disable --now quietpc.service 2>/dev/null || true
ok "сервис остановлен"

rm -f "$UNIT_PATH" "$BIN_PATH" "$DESKTOP_FILE" "$ICON_FILE" "$MODPROBE_FILE"
rm -rf "$DOC_DIR"
systemctl daemon-reload
if command -v gtk-update-icon-cache >/dev/null; then
  gtk-update-icon-cache -q -t /usr/share/icons/hicolor || true
fi
ok "файлы, ярлык и иконка удалены"

if ((PURGE)); then
  rm -rf "$CONFIG_DIR" "$STATE_DIR"
  ok "конфиг и состояние удалены (--purge)"
else
  printf '   %sконфиг сохранён: %s%s\n' "$C_MUTED" "$CONFIG_DIR" "$C_RESET"
  printf '   %sсостояние сохранено: %s%s\n' "$C_MUTED" "$STATE_DIR" "$C_RESET"
  printf '   %sдля полного удаления: sudo ./scripts/uninstall.sh --purge%s\n' "$C_MUTED" "$C_RESET"
fi

ok "Готово."
