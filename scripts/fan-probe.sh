#!/usr/bin/env bash
# Диагностика каналов вентиляторов Super I/O (Nuvoton). НЕ устанавливается
# install.sh: скрипт нужен только чтобы один раз выяснить, какой канал и какой
# режим (PWM/DC) реально управляет корпусными вентиляторами.
#
# Что делает:
#   1. сохраняет ВСЁ исходное состояние каналов в /var/backups/quietpc/;
#   2. останавливает демон QuietPC (он вернёт заводские значения при остановке);
#   3. по очереди гоняет каждый канал: 100% -> 0% -> 100% в режимах PWM и DC;
#   4. печатает обороты всех тахометров на каждой ступени;
#   5. спрашивает, слышно ли изменение корпусных вентиляторов;
#   6. при любом выходе (в т.ч. Ctrl+C) возвращает исходные значения и
#      запускает демон обратно.
#
# Запуск:  sudo bash scripts/fan-probe.sh
# Без вопросов (только таблица):  sudo bash scripts/fan-probe.sh --no-ask

set -u

BK_ROOT=/var/backups/quietpc
TS=$(date +%Y%m%d-%H%M%S)
BK="$BK_ROOT/fan-probe-$TS"
ASK=1
[ "${1:-}" = "--no-ask" ] && ASK=0

log() { printf '%s\n' "$*"; }
die() { printf 'ОШИБКА: %s\n' "$*" >&2; exit 1; }

[ "$(id -u)" -eq 0 ] || die "нужен root: sudo bash $0"

# --- находим hwmon Nuvoton -------------------------------------------------
HW=""
for d in /sys/class/hwmon/hwmon*; do
    [ -r "$d/name" ] || continue
    case "$(cat "$d/name")" in
        nct67*) HW="$d"; break ;;
    esac
done
[ -n "$HW" ] || die "hwmon Nuvoton не найден (модуль nct6775 загружен?)"
log "Super I/O: $HW ($(cat "$HW/name"))"

# --- бэкап ------------------------------------------------------------------
mkdir -p "$BK" || die "не удалось создать $BK"
for i in 1 2 3 4 5 6; do
    for suf in "" _enable _mode _auto_point1_pwm _auto_point1_temp \
               _auto_point2_pwm _auto_point2_temp _auto_point3_pwm \
               _auto_point3_temp _auto_point4_pwm _auto_point4_temp \
               _auto_point5_pwm _auto_point5_temp _temp_sel _start _stop_time; do
        f="$HW/pwm$i$suf"
        [ -r "$f" ] && cat "$f" > "$BK/pwm$i$suf" 2>/dev/null
    done
done
for i in 1 2 3 4 5 6; do
    [ -r "$HW/fan${i}_input" ] && cat "$HW/fan${i}_input" > "$BK/fan${i}_input" 2>/dev/null
done
cp "$HW/name" "$BK/name" 2>/dev/null
log "Исходное состояние сохранено в $BK"

# --- восстановление ---------------------------------------------------------
DEMON_WAS_ACTIVE=0
systemctl is-active --quiet quietpc && DEMON_WAS_ACTIVE=1

restore() {
    for i in 1 2 3 4 5 6; do
        [ -f "$BK/pwm$i" ] && cat "$BK/pwm$i" > "$HW/pwm$i" 2>/dev/null
        [ -f "$BK/pwm${i}_mode" ] && cat "$BK/pwm${i}_mode" > "$HW/pwm${i}_mode" 2>/dev/null
        [ -f "$BK/pwm${i}_enable" ] && cat "$BK/pwm${i}_enable" > "$HW/pwm${i}_enable" 2>/dev/null
    done
    log "Исходные значения каналов восстановлены из $BK"
}
cleanup() {
    restore
    if [ "$DEMON_WAS_ACTIVE" -eq 1 ]; then
        systemctl start quietpc 2>/dev/null || true
        log "Демон QuietPC запущен обратно."
    fi
}
trap cleanup EXIT INT TERM

# --- останавливаем демон, чтобы он не перезаписывал ШИМ -------------------
if [ "$DEMON_WAS_ACTIVE" -eq 1 ]; then
    log "Останавливаю quietpc.service (он вернёт заводские настройки)..."
    systemctl stop quietpc 2>/dev/null || true
    sleep 2
fi

read_all_tach() {
    local out=""
    for i in 1 2 3 4 5 6; do
        local v="?"
        [ -r "$HW/fan${i}_input" ] && v=$(cat "$HW/fan${i}_input" 2>/dev/null)
        out="$out fan$i=${v}"
    done
    printf '%s' "${out# }"
}

set_channel() { # ch mode duty
    printf '1'   > "$HW/pwm$1_enable" 2>/dev/null
    printf '%s' "$2" > "$HW/pwm$1_mode"   2>/dev/null
    printf '%s' "$3" > "$HW/pwm$1"        2>/dev/null
}

stage() { # ch mode duty label
    set_channel "$1" "$2" "$3"
    sleep 4
    printf '  %-22s | %s\n' "$4" "$(read_all_tach)"
}

run_channel() { # ch
    local ch="$1"
    local label
    case "$ch" in
        1) label="pwm1 (вероятно SYS_FAN)" ;;
        2) label="pwm2 (CPU_FAN, контроль)" ;;
        *) label="pwm$ch" ;;
    esac
    log ""
    log "================ КАНАЛ $ch — $label ================"

    if [ "$ch" -eq 2 ]; then
        # CPU не останавливаем: проверяем только DC-режим, 100% -> 25% -> 100%
        log " Режим PWM:"
        stage 2 1 255 "PWM 100%"
        stage 2 1 64  "PWM  25%"
        stage 2 1 255 "PWM 100%"
        log " Режим DC:"
        stage 2 0 255 "DC 100%"
        stage 2 0 64  "DC  25%"
        stage 2 0 255 "DC 100%"
        if [ "$ASK" -eq 1 ]; then
            read -r -p "  Обороты CPU-вентилятора менялись в режиме DC? [y/N] " a
            log "  ответ: ${a:-n}"
        fi
        return
    fi

    log " Режим PWM (pwm${ch}_mode=1):"
    stage "$ch" 1 255 "PWM 100%"
    stage "$ch" 1 0   "PWM   0%"
    stage "$ch" 1 255 "PWM 100%"
    local pwm_ans="-"
    if [ "$ASK" -eq 1 ]; then
        read -r -p "  Корпусные вентиляторы меняли скорость? [y/N] " a
        pwm_ans="${a:-n}"
        log "  ответ: $pwm_ans"
    fi

    log " Режим DC (pwm${ch}_mode=0):"
    stage "$ch" 0 255 "DC 100%"
    stage "$ch" 0 0   "DC   0%"
    stage "$ch" 0 255 "DC 100%"
    local dc_ans="-"
    if [ "$ASK" -eq 1 ]; then
        read -r -p "  Корпусные вентиляторы меняли скорость? [y/N] " a
        dc_ans="${a:-n}"
        log "  ответ: $dc_ans"
    fi

    printf 'ИТОГ канал %s: PWM=%s DC=%s\n' "$ch" "$pwm_ans" "$dc_ans" >> "$BK/answers.txt"
}

log ""
log "Сейчас будет по 3 ступени на канал: 100% -> 0% -> 100%, по 4 секунды."
log "Слушайте корпусные вентиляторы. CPU-канал (pwm2) проверяется отдельно и"
log "не останавливается. В любой момент можно нажать Ctrl+C — всё вернётся."
log ""

for ch in 1 2 3 4 5 6; do
    run_channel "$ch"
done

log ""
log "================ ГОТОВО ================"
log "Ответы сохранены в $BK/answers.txt"
log "Пришлите, пожалуйста, весь вывод этого скрипта."
