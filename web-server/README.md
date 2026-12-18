# JNAM Web Controller (Rust)

High-performance, asynchronous web controller for the JNAM real-time guitar audio rig, built with Axum and Tokio.

## Features
- Fully asynchronous REST API and WebSocket streams for the tuner and output level meter.
- Non-blocking named FIFO parameter streaming to real-time audio threads.
- WebSocket live input and output level meters backed by the lightweight `jnam-meter` JACK client.
- Preset storage and one-tap activation for model, cabinet IR, pedalboard, and gain/quality state.
- Fast in-process model switching with two preloaded NAM models in `jnam-nam` (no NAM process restart).
- Modular LV2 pedalboard manager using `mod-host` for live bypass and parameter control, pinned to CPU cores.
- Zero-copy / low-overhead ALSA card detection and telemetry.
- Ultra-low memory footprint (~2 MB vs ~65 MB with Python).

## Cross-Compilation for aarch64 (Orange Pi)

1. Ensure the Rust `aarch64-unknown-linux-gnu` target is installed:
   ```bash
   rustup target add aarch64-unknown-linux-gnu
   ```

2. Mount the Orange Pi root filesystem via `sshfs` to `/tmp/orangepi-sysroot`:
   ```bash
   mkdir -p /tmp/orangepi-sysroot
   sshfs ilia@10.10.10.10:/ /tmp/orangepi-sysroot -o ro,reconnect
   ```

3. Build the release binary:
   ```bash
   make web-server-arm64
   # or:
   cargo build --release --target aarch64-unknown-linux-gnu --manifest-path web-server/Cargo.toml
   ```

4. Deploy binary to the target:
   ```bash
   scp web-server/target/aarch64-unknown-linux-gnu/release/web-server ilia@10.10.10.10:/home/ilia/nam/bin/jnam-web
   ssh ilia@10.10.10.10 "sudo systemctl restart jnam-web"
   ```
