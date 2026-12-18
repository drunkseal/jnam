#!/usr/bin/env bash
# ==============================================================================
# JNAM - Universal Installer for Debian/Ubuntu (apt), Fedora (dnf), Arch (pacman)
# ==============================================================================
set -e

CYAN="\033[96m"
GREEN="\033[92m"
YELLOW="\033[93m"
RED="\033[91m"
BOLD="\033[1m"
RESET="\033[0m"

echo -e "${BOLD}${CYAN}======================================================${RESET}"
echo -e "${BOLD}${CYAN}    JNAM - JACK Neural Amp Modeler Installer          ${RESET}"
echo -e "${BOLD}${CYAN}======================================================${RESET}"

if [ "$(id -u)" -ne 0 ]; then
    echo -e "${RED}Error: This script must be run as root (use sudo).${RESET}"
    exit 1
fi

TARGET_USER="${SUDO_USER:-$USER}"
TARGET_HOME=$(eval echo "~$TARGET_USER")
INSTALL_DIR="/opt/jnam"
DATA_DIR="/var/lib/jnam"

echo -e "Installing for user: ${GREEN}${TARGET_USER}${RESET} (Home: ${TARGET_HOME})"

# ------------------------------------------------------------------------------
# 1. Package Manager Detection & Installation
# ------------------------------------------------------------------------------
echo -e "\n${BOLD}${CYAN}[1/6] Detecting Package Manager & Installing Dependencies...${RESET}"

if command -v apt-get >/dev/null 2>&1; then
    PKG_MGR="apt"
    echo -e "Detected ${GREEN}Debian/Ubuntu/Armbian (apt)${RESET}"
    apt-get update
    apt-get install -y jackd2 libjack-jackd2-dev gcc make jalv jconvolver aj-snapshot sox python3 curl alsa-utils liblilv-dev lv2-dev libreadline-dev
elif command -v dnf >/dev/null 2>&1; then
    PKG_MGR="dnf"
    echo -e "Detected ${GREEN}Fedora/RHEL/CentOS (dnf)${RESET}"
    dnf install -y jack-audio-connection-kit jack-audio-connection-kit-devel gcc make jalv sox python3 curl alsa-utils lilv-devel lv2-devel readline-devel
    # Check for jconvolver / aj-snapshot on Fedora
    if ! command -v jconvolver >/dev/null 2>&1; then
        echo -e "${YELLOW}Notice: jconvolver may need to be installed from RPM Fusion or compiled.${RESET}"
    fi
elif command -v pacman >/dev/null 2>&1; then
    PKG_MGR="pacman"
    echo -e "Detected ${GREEN}Arch Linux/Manjaro (pacman)${RESET}"
    pacman -Sy --noconfirm jack2 gcc make jalv sox python curl alsa-utils lilv lv2 readline
    if ! command -v jconvolver >/dev/null 2>&1; then
        echo -e "${YELLOW}Notice: jconvolver and aj-snapshot can be installed via AUR (e.g. yay -S jconvolver aj-snapshot).${RESET}"
    fi
else
    echo -e "${RED}Unknown package manager. Please ensure jack2, jalv, jconvolver, and sox are installed.${RESET}"
fi

# mod-host is the headless LV2 pedal host. Build it if the distro has no package.
if ! command -v mod-host >/dev/null 2>&1; then
    echo -e "${YELLOW}mod-host not found. Building it from source...${RESET}"
    MODHOST_BUILD_DIR=$(mktemp -d)
    if curl -fsSL https://github.com/mod-audio/mod-host/archive/refs/heads/master.tar.gz | tar xz -C "$MODHOST_BUILD_DIR"; then
        make -C "$MODHOST_BUILD_DIR/mod-host-master"
        make -C "$MODHOST_BUILD_DIR/mod-host-master" install
    else
        echo -e "${RED}Error: could not download mod-host. Install it manually and re-run.${RESET}" >&2
        exit 1
    fi
    rm -rf "$MODHOST_BUILD_DIR"
fi

# ------------------------------------------------------------------------------
# 2. Configure Real-Time Audio Permissions
# ------------------------------------------------------------------------------
echo -e "\n${BOLD}${CYAN}[2/6] Configuring Real-Time Audio Priorities...${RESET}"

# Create audio group if needed
groupadd -f audio
groupadd -f realtime 2>/dev/null || true

usermod -a -G audio "$TARGET_USER" 2>/dev/null || true
if getent group realtime >/dev/null; then
    usermod -a -G realtime "$TARGET_USER" 2>/dev/null || true
fi

cat << 'EOF' > /etc/security/limits.d/99-realtime-audio.conf
@audio   - rtprio     95
@audio   - memlock    unlimited
@audio   - nice      -19
@realtime - rtprio    95
@realtime - memlock   unlimited
@realtime - nice     -19
EOF

echo -e "${GREEN}Audio group & RT limits configured (RTPRIO=95, memlock=unlimited).${RESET}"

# Configure persistent CPU performance governor
if [ -f /etc/default/cpufrequtils ]; then
    sed -i 's/^GOVERNOR=.*/GOVERNOR=performance/' /etc/default/cpufrequtils
    systemctl restart cpufrequtils 2>/dev/null || true
fi

for g in /sys/devices/system/cpu/cpu*/cpufreq/scaling_governor; do
    [ -f "$g" ] && echo performance > "$g" 2>/dev/null || true
done
echo -e "${GREEN}CPU scaling governor configured to performance.${RESET}"

# ------------------------------------------------------------------------------
# 3. Deploy JNAM Files to /opt/jnam
# ------------------------------------------------------------------------------
echo -e "\n${BOLD}${CYAN}[3/6] Deploying JNAM Application Files to ${INSTALL_DIR}...${RESET}"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

mkdir -p "${INSTALL_DIR}"
cp -r "${SCRIPT_DIR}/bin" "${INSTALL_DIR}/"
cp -r "${SCRIPT_DIR}/scripts" "${INSTALL_DIR}/"
cp -r "${SCRIPT_DIR}/web" "${INSTALL_DIR}/"
cp -r "${SCRIPT_DIR}/systemd" "${INSTALL_DIR}/"
[ -d "${SCRIPT_DIR}/src" ] && cp -r "${SCRIPT_DIR}/src" "${INSTALL_DIR}/"
[ -f "${SCRIPT_DIR}/Makefile" ] && cp "${SCRIPT_DIR}/Makefile" "${INSTALL_DIR}/"

# Build tuner and tone generator if source is present
if [ -f "${INSTALL_DIR}/src/tuner.c" ]; then
    echo -e "Compiling real-time tuner..."
    gcc -O2 "${INSTALL_DIR}/src/tuner.c" -o "${INSTALL_DIR}/bin/jnam-tuner" -ljack -lm || {
        echo -e "${YELLOW}Warning: Failed to compile tuner binary. Continuing...${RESET}"
    }
fi

if [ -f "${INSTALL_DIR}/src/tone.c" ]; then
    echo -e "Compiling headphone test tone utility..."
    gcc -O2 "${INSTALL_DIR}/src/tone.c" -o "${INSTALL_DIR}/bin/jnam-tone" -ljack -lm || {
        echo -e "${YELLOW}Warning: Failed to compile test tone binary. Continuing...${RESET}"
    }
fi

if [ -f "${INSTALL_DIR}/src/metronome.c" ]; then
    echo -e "Compiling hardware JACK metronome engine..."
    gcc -O2 "${INSTALL_DIR}/src/metronome.c" -o "${INSTALL_DIR}/bin/jnam-metronome" -ljack -lm -lpthread || {
        echo -e "${YELLOW}Warning: Failed to compile metronome binary. Continuing...${RESET}"
    }
fi

if [ -f "${INSTALL_DIR}/src/meter.c" ]; then
    echo -e "Compiling JACK output level meter..."
    gcc -O2 "${INSTALL_DIR}/src/meter.c" -o "${INSTALL_DIR}/bin/jnam-meter" -ljack -lm -lpthread || {
        echo -e "${YELLOW}Warning: Failed to compile meter binary. Continuing...${RESET}"
    }
fi

if [ -f "${INSTALL_DIR}/src/nam_host.c" ]; then
    echo -e "Compiling fast NAM LV2 host..."
    gcc -O2 "${INSTALL_DIR}/src/nam_host.c" -o "${INSTALL_DIR}/bin/jnam-nam" -ljack -ldl -lpthread -lm || {
        echo -e "${YELLOW}Warning: Failed to compile NAM host. jalv fallback will be used.${RESET}"
    }
fi

# Deploy the Rust web controller binary
WEB_SERVER_BIN=""
if [ -x "${SCRIPT_DIR}/bin/jnam-web" ]; then
    WEB_SERVER_BIN="${SCRIPT_DIR}/bin/jnam-web"
elif [ -x "${SCRIPT_DIR}/web-server/target/release/web-server" ]; then
    WEB_SERVER_BIN="${SCRIPT_DIR}/web-server/target/release/web-server"
elif command -v cargo >/dev/null 2>&1 && [ -f "${SCRIPT_DIR}/web-server/Cargo.toml" ]; then
    echo -e "Building Rust web controller..."
    cargo build --release --manifest-path "${SCRIPT_DIR}/web-server/Cargo.toml"
    WEB_SERVER_BIN="${SCRIPT_DIR}/web-server/target/release/web-server"
fi

if [ -n "${WEB_SERVER_BIN}" ] && [ -x "${WEB_SERVER_BIN}" ]; then
    install -m 755 "${WEB_SERVER_BIN}" "${INSTALL_DIR}/bin/jnam-web"
else
    echo -e "${RED}Error: jnam-web binary not found. Build it with 'make web-server' and re-run the installer.${RESET}" >&2
    exit 1
fi

chmod +x "${INSTALL_DIR}/bin/jnam"
[ -f "${INSTALL_DIR}/bin/jnam-tuner" ] && chmod +x "${INSTALL_DIR}/bin/jnam-tuner"
[ -f "${INSTALL_DIR}/bin/jnam-tone" ] && chmod +x "${INSTALL_DIR}/bin/jnam-tone"
[ -f "${INSTALL_DIR}/bin/jnam-metronome" ] && chmod +x "${INSTALL_DIR}/bin/jnam-metronome"
[ -f "${INSTALL_DIR}/bin/jnam-meter" ] && chmod +x "${INSTALL_DIR}/bin/jnam-meter"
[ -f "${INSTALL_DIR}/bin/jnam-nam" ] && chmod +x "${INSTALL_DIR}/bin/jnam-nam"
chmod +x "${INSTALL_DIR}/scripts/"*.sh

# Symlink global CLI binary
ln -sf "${INSTALL_DIR}/bin/jnam" /usr/local/bin/jnam
ln -sf "${INSTALL_DIR}/bin/jnam-web" /usr/local/bin/jnam-web
if [ -f "${INSTALL_DIR}/bin/jnam-tuner" ]; then
    ln -sf "${INSTALL_DIR}/bin/jnam-tuner" /usr/local/bin/jnam-tuner
fi
if [ -f "${INSTALL_DIR}/bin/jnam-tone" ]; then
    ln -sf "${INSTALL_DIR}/bin/jnam-tone" /usr/local/bin/jnam-tone
fi
if [ -f "${INSTALL_DIR}/bin/jnam-metronome" ]; then
    ln -sf "${INSTALL_DIR}/bin/jnam-metronome" /usr/local/bin/jnam-metronome
fi
if [ -f "${INSTALL_DIR}/bin/jnam-meter" ]; then
    ln -sf "${INSTALL_DIR}/bin/jnam-meter" /usr/local/bin/jnam-meter
fi
if [ -f "${INSTALL_DIR}/bin/jnam-nam" ]; then
    ln -sf "${INSTALL_DIR}/bin/jnam-nam" /usr/local/bin/jnam-nam
fi

# ------------------------------------------------------------------------------
# 4. Set up Data Directories (/var/lib/jnam and user symlinks)
# ------------------------------------------------------------------------------
echo -e "\n${BOLD}${CYAN}[4/6] Setting up Model & Cab IR storage...${RESET}"

mkdir -p "${DATA_DIR}/models" "${DATA_DIR}/irs"

# If user already has ~/nam, link it
if [ -d "${TARGET_HOME}/nam" ]; then
    echo -e "Found existing ${TARGET_HOME}/nam - syncing with ${DATA_DIR}..."
    cp -rn "${TARGET_HOME}/nam/models/"* "${DATA_DIR}/models/" 2>/dev/null || true
    cp -rn "${TARGET_HOME}/nam/irs/"* "${DATA_DIR}/irs/" 2>/dev/null || true
fi

# Ensure user ~/nam points to or mirrors data dir
mkdir -p "${TARGET_HOME}/nam"
chown -R "${TARGET_USER}:audio" "${DATA_DIR}" "${TARGET_HOME}/nam"

# ------------------------------------------------------------------------------
# 5. Check Neural Amp Modeler LV2 Plugin
# ------------------------------------------------------------------------------
echo -e "\n${BOLD}${CYAN}[5/6] Checking Neural Amp Modeler LV2 Plugin...${RESET}"

LV2_SYSTEM_DIR="/usr/lib/lv2/neural_amp_modeler.lv2"
LV2_USER_DIR="${TARGET_HOME}/.lv2/neural_amp_modeler.lv2"

if [ ! -d "$LV2_SYSTEM_DIR" ] && [ ! -d "$LV2_USER_DIR" ]; then
    echo -e "${YELLOW}NAM LV2 plugin not found in standard paths.${RESET}"
    echo -e "You can install precompiled neural-amp-modeler-lv2 into ${TARGET_HOME}/.lv2/"
    echo -e "or clone https://github.com/mikeoliphant/neural-amp-modeler-lv2 and build it."
else
    echo -e "${GREEN}Neural Amp Modeler LV2 plugin detected.${RESET}"
fi

# ------------------------------------------------------------------------------
# 6. Install & Start Systemd Services
# ------------------------------------------------------------------------------
echo -e "\n${BOLD}${CYAN}[6/6] Installing Systemd Services...${RESET}"

cp "${INSTALL_DIR}/systemd/"*.service /etc/systemd/system/
systemctl daemon-reload

systemctl enable jnam-jack.service
systemctl enable jnam.service
systemctl enable jnam-web.service

systemctl restart jnam-jack.service
sleep 1
systemctl restart jnam.service
systemctl restart jnam-web.service

echo -e "\n${BOLD}${GREEN}======================================================${RESET}"
echo -e "${BOLD}${GREEN}        JNAM Installation Completed Successfully!     ${RESET}"
echo -e "${BOLD}${GREEN}======================================================${RESET}"
echo -e "  CLI Tool:      ${CYAN}jnam status${RESET} (or ${CYAN}jnam --help${RESET})"
echo -e "  Web Interface: ${CYAN}http://localhost:80/${RESET} or ${CYAN}http://$(hostname -I | awk '{print $1}'):80/${RESET}"
echo -e "  Data Folder:   ${CYAN}${DATA_DIR}${RESET} (Models & IRs)"
echo -e ""
