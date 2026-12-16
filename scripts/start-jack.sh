#!/bin/bash
set -e

export JACK_NO_AUDIO_RESERVATION=1

# 1. CPU Core Pinning for Real-Time Isolation (Dedicated Audio Driver Core)
NUM_CPUS=$(nproc --all 2>/dev/null || nproc || echo 1)
JACK_AFFINITY=""
if [ "$NUM_CPUS" -ge 4 ]; then
    JACK_AFFINITY="taskset -c 1"
fi

NAM_DIR="${JNAM_DIR:-$HOME/nam}"
DEV_FILE="$NAM_DIR/audio_device"
BUF_FILE="$NAM_DIR/buffer_size"

BUF_SIZE=512
if [ -f "$BUF_FILE" ]; then
    CUSTOM_BUF=$(cat "$BUF_FILE" | tr -d '[:space:]')
    [ -n "$CUSTOM_BUF" ] && BUF_SIZE="$CUSTOM_BUF"
fi

# Wait up to 15 s for the USB audio card to appear after boot
for _ in $(seq 1 75); do
    DEV_TO_TEST=""
    if [ -f "$DEV_FILE" ]; then
        DEV_TO_TEST=$(cat "$DEV_FILE" | tr -d '[:space:]')
    fi
    if [ -n "$DEV_TO_TEST" ] && [ "$DEV_TO_TEST" != "auto" ]; then
        case "$DEV_TO_TEST" in
            hw:[0-9]*) [ -e "/proc/asound/card${DEV_TO_TEST#hw:}" ] && break ;;
            *) break ;;
        esac
    fi
    if grep -qE 'USB|Scarlett|Audio' /proc/asound/cards 2>/dev/null; then
        break
    fi
    sleep 0.2
done

# 3. Check for user-configured audio device
if [ -f "$DEV_FILE" ]; then
    CONFIGURED_DEV=$(cat "$DEV_FILE" | tr -d '[:space:]')
    if [ -n "$CONFIGURED_DEV" ] && [ "$CONFIGURED_DEV" != "auto" ]; then
        echo "[jnam-jack] Using configured ALSA device: $CONFIGURED_DEV (48kHz, ${BUF_SIZE} buffer, 3 periods)..."
        exec $JACK_AFFINITY /usr/bin/jackd -R -P 80 -d alsa -d "$CONFIGURED_DEV" -r 48000 -p "$BUF_SIZE" -n 3
    fi
fi

# 4. Auto-detect USB class-compliant audio interface (Scarlett, Behringer, MOTU, etc.)
CARD=$(grep -E 'USB|Scarlett|Audio' /proc/asound/cards | grep -v 'Codec' | head -n 1 | awk '{print $1}')

if [ -n "$CARD" ]; then
    echo "[jnam-jack] Auto-detected USB audio card: hw:$CARD (48kHz, ${BUF_SIZE} buffer, 3 periods)..."
    exec $JACK_AFFINITY /usr/bin/jackd -R -P 80 -d alsa -d "hw:$CARD" -r 48000 -p "$BUF_SIZE" -n 3
else
    echo "[jnam-jack] No USB audio interface found. Starting JACK with dummy driver (48kHz, ${BUF_SIZE} buffer)..."
    exec $JACK_AFFINITY /usr/bin/jackd -R -P 80 -d dummy -r 48000 -p "$BUF_SIZE"
fi
