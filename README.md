# JNAM (JACK Neural Amp Modeler)

JNAM turns any Linux SBC (Orange Pi, Raspberry Pi, Radxa) or PC into a dedicated real-time guitar amplifier and cabinet processor using JACK2, LV2, and zero-latency convolution.

## Features

- **Sub-3ms Real-Time Latency**: Tuned for 128 samples at 48kHz on PREEMPT_RT or lowlatency kernels.
- **Web Controller UI**: Modern browser interface to switch models, toggle cab bypass, select audio devices, route channels, tweak gain, and change quality from a phone or tablet.
- **Built-in Real-Time Guitar Tuner**:
  - Embedded high-precision chromatic tuner using the YIN pitch-detection algorithm.
  - Real-time pitch streaming from JACK to the tuner over WebSocket with needle & cent meter.
- **Live Input and Output Level Meters**: Stereo RMS and peak bars for the rig input and output, streamed to the web UI over WebSocket from a small JACK meter client.
- **Device-Based I/O Routing**: Input and output choices come from the channel counts of the selected audio device.
- **Live Presets**: Save the amp model, cabinet IR and mode, pedalboard plugins and settings, and gain/quality levels. Switch presets with one tap on the LIVE tab.
  - **Silent Tuning**: Automatically mutes master audio output and pauses NAM processing while tuning.
- **Audio Device & Channel Selection**:
  - Dynamically detect and switch ALSA soundcards (e.g. Focusrite Scarlett, Behringer, USB audio).
  - Select Input routing: **Both (Summed)**, **Input 1 (Mic)**, or **Input 2 (Guitar)**.
  - Select Output routing: **Stereo (1+2)**, **Left Only (1)**, or **Right Only (2)**.
- **Smart Cab Auto-Bypass**: Inspects model metadata (`amp_cab` vs `amp`) and bypasses cabinet IRs when physical cabs/mics are already modeled, preventing muffled double-cabbing.
- **Universal Multi-Distro Installer**: Supports `apt` (Debian/Ubuntu/Armbian), `dnf` (Fedora), and `pacman` (Arch/Manjaro).
- **Lightweight Headless Architecture**: No bulky GUI host overhead; runs headless with the small two-model `jnam-nam` NAM LV2 host (`jalv` fallback), `mod-host`, and `jconvolver`.

## Requirements

### Building

- Linux with a C compiler and make (`gcc`, `make`)
- JACK2 development headers/libraries:
  - Debian/Ubuntu/Armbian: `sudo apt install libjack-jackd2-dev`
  - Fedora: `sudo dnf install jack-audio-connection-kit-devel`
  - Arch: `sudo pacman -S jack2`
- LV2 development headers for `jnam-nam`:
  - Debian/Ubuntu/Armbian: `sudo apt install lv2-dev`
  - Fedora: `sudo dnf install lv2-devel`
  - Arch: `sudo pacman -S lv2`
- Rust toolchain with Cargo, supporting Rust edition 2024 (Rust 1.85 or newer)
- Network access to crates.io for the first Rust build
- For ARM64 cross-compilation: `rustup target add aarch64-unknown-linux-gnu` plus an aarch64 linker/sysroot (see [`web-server/README.md`](web-server/README.md))

### Running

- Linux with ALSA and JACK2, including the JACK tools `jack_lsp`, `jack_connect`, `jack_disconnect`, `jack_wait`, and `jack_bufsize`
- LV2 tools and hosts: `jalv` (fallback NAM host), `mod-host`, `jconvolver`, `lv2ls`, `lv2info`
- [Neural Amp Modeler LV2 plugin](https://github.com/mikeoliphant/neural-amp-modeler-lv2) installed in `/usr/lib/lv2/neural_amp_modeler.lv2` or `~/.lv2/neural_amp_modeler.lv2` (see the repository for build and installation instructions)
- `python3` for the `jnam` CLI
- `curl`, `sudo`, `systemd`, `pkill` (`procps`), and `taskset` (`util-linux`)
- Optional: `chrt` (`util-linux`) for real-time metronome scheduling, `alsa-utils`, `aj-snapshot`, `sox`
- A USB audio interface supported by ALSA/JACK (e.g. Focusrite Scarlett); a PREEMPT_RT or low-latency kernel is recommended for best results

## Building

Build the C JACK utilities (`jnam-tuner`, `jnam-tone`, `jnam-metronome`):

```bash
make
```

Build the Rust web controller:

```bash
make web-server
```

For ARM64 cross-compilation:

```bash
make web-server-arm64
```

`install.sh` will use `bin/jnam-web`, an existing `web-server/target/release/web-server`, or build one with Cargo if available.

## Quick Start

```bash
git clone git@github.com:drunkseal/jnam.git
cd jnam
make
make web-server
sudo ./install.sh
```

Once installed, open `http://<ip-of-device>:80` in your web browser.

Manual service control:

```bash
sudo systemctl start jnam-jack.service jnam.service jnam-web.service
jnam status
```

## CLI Usage

```bash
jnam status                 # View active model, cab status, hardware, and routing
jnam list                   # List available models and IRs
jnam device [hw:X|auto]     # View or select active ALSA audio device
jnam channel in [both|1|2]  # Route Input: Both (1+2), Input 1 (Mic), or Input 2 (Guitar)
jnam channel out [stereo|1|2]# Route Output: Stereo (1+2), Left (1), or Right (2)
jnam model <name|index>     # Switch active amp model
jnam ir <name|index>        # Switch cabinet IR
jnam cab auto               # Auto-detect cab bypass based on model
jnam cab on                 # Force cabinet IR on
jnam cab off                # Force bypass cabinet IR
jnam gain in 3.0            # Adjust input gain in dB
jnam gain out -2.0          # Adjust output gain in dB
jnam quality 1.0            # Set A2 model quality scale (0.0 to 1.0)
jnam restart                # Restart the audio pipeline
```

## License

GNU General Public License v3.0 (GPL-3.0-only). See [LICENSE](LICENSE) for details.
