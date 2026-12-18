#!/bin/bash
NAM_DIR="${JNAM_DIR:-$HOME/nam}"
echo "[jnam] Stopping NAM audio rig..."
pkill -TERM -f "jalv -n nam" 2>/dev/null || true
pkill -TERM -f "jnam-nam" 2>/dev/null || true
pkill -TERM -f "jnam-meter" 2>/dev/null || true
pkill -TERM -f "mod-host" 2>/dev/null || true
pkill -TERM -f "jconvolver -N cab" 2>/dev/null || true
pkill -TERM -f "aj-snapshot" 2>/dev/null || true
sleep 0.2
pkill -9 -f "jalv -n nam" 2>/dev/null || true
pkill -9 -f "jnam-nam" 2>/dev/null || true
pkill -9 -f "jnam-meter" 2>/dev/null || true
pkill -9 -f "mod-host" 2>/dev/null || true
pkill -9 -f "jconvolver -N cab" 2>/dev/null || true
pkill -9 -f "aj-snapshot" 2>/dev/null || true
rm -f /tmp/nam_control.fifo /tmp/jnam_rig_control.fifo "$NAM_DIR/nam_active_model"
echo "[jnam] Rig stopped."
