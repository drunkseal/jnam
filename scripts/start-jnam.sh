#!/bin/bash
set -e

export JACK_NO_START_SERVER=1

NAM_DIR="${JNAM_DIR:-$HOME/nam}"
NAM_URI="http://github.com/mikeoliphant/neural-amp-modeler-lv2"
NAM_PID_FILE="$NAM_DIR/nam.pid"
NAM_STATUS_FILE="$NAM_DIR/nam_active_model"
RIG_FIFO="/tmp/jnam_rig_control.fifo"

mkdir -p "$NAM_DIR/models" "$NAM_DIR/irs"

# 1. Wait for JACK server
echo "[jnam] Waiting for JACK server..."
MAX_WAIT=60
WAITED=0
until jack_lsp >/dev/null 2>&1; do
    sleep 0.5
    WAITED=$((WAITED + 1))
    if [ "$WAITED" -ge "$MAX_WAIT" ]; then
        echo "[jnam] Error: JACK server not ready after ${MAX_WAIT} checks"
        exit 1
    fi
done
echo "[jnam] JACK server is ready."

# 1b. Wait for JNAM web API (needed for pedalboard/routing endpoints)
echo "[jnam] Waiting for JNAM web API..."
WEB_WAIT=0
until curl -sf -m 2 http://127.0.0.1:80/api/status >/dev/null 2>&1; do
    sleep 0.25
    WEB_WAIT=$((WEB_WAIT + 1))
    if [ "$WEB_WAIT" -ge 40 ]; then
        echo "[jnam] Warning: JNAM web API not ready; routing may not be applied"
        break
    fi
done

# 2. Ensure default symlinks
if [ ! -e "$NAM_DIR/current_model.nam" ]; then
    DEFAULT_MODEL=$(find "$NAM_DIR/models" -name "*.nam" | head -n 1)
    if [ -n "$DEFAULT_MODEL" ]; then
        ln -sf "$DEFAULT_MODEL" "$NAM_DIR/current_model.nam"
    fi
fi

if [ ! -e "$NAM_DIR/current_ir.wav" ]; then
    DEFAULT_IR=$(find "$NAM_DIR/irs" -name "*48*.wav" | head -n 1)
    if [ -z "$DEFAULT_IR" ]; then
        DEFAULT_IR=$(find "$NAM_DIR/irs" -name "*.wav" | head -n 1)
    fi
    if [ -n "$DEFAULT_IR" ]; then
        ln -sf "$DEFAULT_IR" "$NAM_DIR/current_ir.wav"
    fi
fi

PIDS_TO_WATCH=()
METER_STARTED=0

# 3. Generate cab config. Keep jconvolver running so model changes can bypass
# or enable the cab in routing without restarting the engine.
CAB_STARTED=0
if [ -e "$NAM_DIR/current_ir.wav" ]; then
    cat << CONF > "$NAM_DIR/cab.conf"
/convolver/new 1 1 128 2048 1.0
/input/name 1 in
/output/name 1 out
/impulse/read 1 1 1 0 0 0 1 "$NAM_DIR/current_ir.wav"
CONF
fi

# Prepare FIFO for NAM live parameter control and rig control
NAM_FIFO="/tmp/nam_control.fifo"
rm -f "$NAM_FIFO"
mkfifo "$NAM_FIFO"
sleep infinity > "$NAM_FIFO" &
NAM_FKEEP=$!

rm -f "$RIG_FIFO"
mkfifo "$RIG_FIFO"
exec 9<>"$RIG_FIFO"

cleanup() {
    echo "[jnam] Stopping rig and pedalboard components..."
    kill ${JALV_PID:-} ${CAB_PID:-} ${MODHOST_PID:-} ${METER_PID:-} ${NAM_FKEEP:-} 2>/dev/null || true
    rm -f "$NAM_FIFO" "$RIG_FIFO" "$NAM_PID_FILE" "$NAM_STATUS_FILE"
}

TERMINATED=0
on_term() {
    TERMINATED=1
    cleanup
    exit 0
}
trap on_term SIGINT SIGTERM
trap cleanup EXIT

# CPU Core Pinning for Real-Time Isolation
# Core 3: 100% Dedicated to Neural Amp Modeler (WaveNet DSP)
# Core 2: Dedicated to Cab IR (jconvolver), Pedalboard FX (mod-host), and JACK Driver
NUM_CPUS=$(nproc --all 2>/dev/null || nproc || echo 1)
NAM_AFFINITY=""
CAB_AFFINITY=""
if [ "$NUM_CPUS" -ge 4 ]; then
    NAM_AFFINITY="taskset -c 3"
    CAB_AFFINITY="taskset -c 2"
fi

# Prefer the custom two-model NAM host; fall back to jalv when it is not built.
NAM_HOST_BIN=""
for cand in "$(command -v jnam-nam 2>/dev/null || true)" "/usr/local/bin/jnam-nam" "/opt/jnam/bin/jnam-nam" "$NAM_DIR/bin/jnam-nam"; do
    if [ -n "$cand" ] && [ -x "$cand" ]; then
        NAM_HOST_BIN="$cand"
        break
    fi
done
NAM_PLUGIN_PATH=""
if [ -n "$NAM_HOST_BIN" ]; then
    for cand in "${JNAM_NAM_PLUGIN:-}" "$HOME/.lv2/neural_amp_modeler.lv2/neural_amp_modeler.so" "/usr/lib/lv2/neural_amp_modeler.lv2/neural_amp_modeler.so" "/usr/local/lib/lv2/neural_amp_modeler.lv2/neural_amp_modeler.so"; do
        if [ -n "$cand" ] && [ -r "$cand" ]; then
            NAM_PLUGIN_PATH="$cand"
            break
        fi
    done
fi

start_nam() {
    if [ -n "$NAM_HOST_BIN" ]; then
        echo "[jnam] Starting Neural Amp Modeler host (jnam-nam) on dedicated core..."
        MODEL_FILE=$(readlink -f "$NAM_DIR/current_model.nam" 2>/dev/null || true)
        [ -z "$MODEL_FILE" ] && MODEL_FILE="$NAM_DIR/current_model.nam"
        rm -f "$NAM_STATUS_FILE"
        $NAM_AFFINITY "$NAM_HOST_BIN" "${NAM_PLUGIN_PATH:--}" "$MODEL_FILE" "$NAM_STATUS_FILE" < "$NAM_FIFO" &
        JALV_PID=$!
    else
        echo "[jnam] Starting Neural Amp Modeler (jalv) on dedicated core..."
        $NAM_AFFINITY jalv -n nam "$NAM_URI" < "$NAM_FIFO" &
        JALV_PID=$!
    fi
    echo "$JALV_PID" > "$NAM_PID_FILE"
}

pid_alive() {
    local st
    st=$(ps -o stat= -p "$1" 2>/dev/null | tr -d '[:space:]')
    [ -n "$st" ] && [ "${st#Z}" = "$st" ]
}

restart_nam() {
    echo "[jnam] Restarting NAM process only..."
    if [ -n "${JALV_PID:-}" ]; then
        kill -TERM "$JALV_PID" 2>/dev/null || true
        sleep 0.2
        if pid_alive "$JALV_PID"; then
            kill -9 "$JALV_PID" 2>/dev/null || true
        fi
        wait "$JALV_PID" 2>/dev/null || true
    fi
    # Wait for the old JACK client to leave before starting the new one.
    for _ in $(seq 1 40); do
        if ! jack_lsp 2>/dev/null | grep -q '^nam:'; then
            break
        fi
        sleep 0.05
    done
    start_nam
}

# 4. Start NAM plugin host on Core 3
start_nam

# 5. Start Cab IR convolution engine on Core 2 (kept running for model changes)
if [ -e "$NAM_DIR/current_ir.wav" ]; then
    echo "[jnam] Starting Cab IR engine (jconvolver)..."
    $CAB_AFFINITY jconvolver -N cab "$NAM_DIR/cab.conf" &
    CAB_PID=$!
    CAB_STARTED=1
fi

# 6. Start mod-host pedal engine on Core 2
MODHOST_PORT="${JNAM_MODHOST_PORT:-5555}"
MODHOST_FB_PORT=$((MODHOST_PORT + 1))
if command -v mod-host >/dev/null 2>&1; then
    echo "[jnam] Starting mod-host pedal engine on core 2..."
    $CAB_AFFINITY mod-host -n -p "$MODHOST_PORT" -f "$MODHOST_FB_PORT" >/dev/null 2>&1 &
    MODHOST_PID=$!
    if command -v ss >/dev/null 2>&1; then
        for _ in $(seq 1 50); do
            if ss -ltn 2>/dev/null | grep -q ":${MODHOST_PORT} "; then
                break
            fi
            sleep 0.1
        done
    else
        sleep 1
    fi
else
    echo "[jnam] Warning: mod-host not found. Pedalboard is disabled."
fi

# 6b. Start input/output level meter (UDP -> web server WebSocket)
METER_PORT="${JNAM_METER_PORT:-5560}"
METER_BIN=""
for cand in "$(command -v jnam-meter 2>/dev/null || true)" "/usr/local/bin/jnam-meter" "/opt/jnam/bin/jnam-meter" "$NAM_DIR/bin/jnam-meter"; do
    if [ -n "$cand" ] && [ -x "$cand" ]; then
        METER_BIN="$cand"
        break
    fi
done
if [ -n "$METER_BIN" ]; then
    echo "[jnam] Starting output level meter..."
    $CAB_AFFINITY "$METER_BIN" 127.0.0.1 "$METER_PORT" >/dev/null 2>&1 &
    METER_PID=$!
    METER_STARTED=1
fi

# 7. Ask the web controller to load the pedalboard into mod-host
echo "[jnam] Initializing Modular Pedalboard FX..."
curl -s -m 5 http://127.0.0.1:80/api/pedalboard >/dev/null 2>&1 || true

# Wait up to 5 seconds for NAM (and Cab/Meter if running) ports to register in JACK
for i in $(seq 1 50); do
    PORTS=$(jack_lsp 2>/dev/null || true)
    if echo "$PORTS" | grep -q "nam:input"; then
        NAM_READY=1
        if [ -n "$NAM_HOST_BIN" ] && [ ! -s "$NAM_STATUS_FILE" ]; then
            NAM_READY=0
        fi
        if [ "$NAM_READY" -eq 1 ]; then
            if [ "$CAB_STARTED" -eq 0 ] || echo "$PORTS" | grep -q "cab:in"; then
                if [ "$METER_STARTED" -eq 0 ] || { echo "$PORTS" | grep -q "jnam-meter:in_l" && echo "$PORTS" | grep -q "jnam-meter:out_l"; }; then
                    break
                fi
            fi
        fi
    fi
    sleep 0.1
done

# 8. Ask the web controller to apply the current pedalboard routing
ROUTING_OK=0
for _ in $(seq 1 20); do
    if curl -sf -m 5 -X POST -H "Content-Type: application/json" -d '{}' http://127.0.0.1:80/api/routing >/dev/null 2>&1; then
        ROUTING_OK=1
        break
    fi
    sleep 0.25
done
if [ "$ROUTING_OK" -ne 1 ]; then
    echo "[jnam] Warning: failed to apply routing via web API"
fi

echo "[jnam] JNAM Rig & Pedalboard running successfully on JACK2!"

# Supervise the rig. Legacy jalv mode uses restart-nam on the control FIFO;
# jnam-nam switches models in-process through the NAM control FIFO.
set +e
while true; do
    if read -r -t 0.5 RIG_CMD <&9; then
        case "$RIG_CMD" in
            restart-nam)
                restart_nam
                ;;
        esac
    fi

    if ! pid_alive "${JALV_PID:-}"; then
        echo "[jnam] Warning: NAM process terminated unexpectedly."
        exit 1
    fi
    if [ -n "${CAB_PID:-}" ] && ! pid_alive "$CAB_PID"; then
        echo "[jnam] Warning: jconvolver terminated unexpectedly."
        exit 1
    fi
    if [ -n "${MODHOST_PID:-}" ] && ! pid_alive "$MODHOST_PID"; then
        echo "[jnam] Warning: mod-host terminated unexpectedly."
        exit 1
    fi
done
