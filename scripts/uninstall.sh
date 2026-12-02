#!/usr/bin/env bash
# Удаление QuietPC. По умолчанию конфиг и состояние сохраняются.
set -euo pipefail

BIN_PATH="/usr/local/bin/quietpc"
UNIT_PATH="/etc/systemd/system/quietpc.service"
CONFIG_DIR="/etc/quietpc"
STATE_DIR="/var/lib/quietpc"
DOC_DIR="/usr/share/doc/quietpc"
DESKTOP_FILE="/usr/share/applications/quietpc.desktop"
MODPROBE_FILE="/etc/modprobe.d/quietpc-it87.conf"
PURGE=0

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

echo "==> Останавливаю сервис (демон вернёт вентиляторы и RGB в исходное состояние)"
systemctl disable --now quietpc.service 2>/dev/null || true

rm -f "$UNIT_PATH" "$BIN_PATH" "$DESKTOP_FILE" "$MODPROBE_FILE"
rm -rf "$DOC_DIR"
systemctl daemon-reload

if ((PURGE)); then
  rm -rf "$CONFIG_DIR" "$STATE_DIR"
  echo "==> Конфиг и состояние удалены (--purge)"
else
  echo "==> Конфиг сохранён: $CONFIG_DIR"
  echo "    Состояние сохранено: $STATE_DIR"
  echo "    Для полного удаления: sudo ./scripts/uninstall.sh --purge"
fi

echo "Готово."
