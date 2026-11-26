#!/usr/bin/env python3
"""
JNAM Web Controller - Modern, High-Performance Asynchronous Controller powered by FastAPI & Uvicorn.
Includes Audio Device, Input/Output Routing, Modular LV2 Pedalboard, and Real-Time Pitch Detection Tuner.
"""
import os
import re
import sys
import glob
import json
import time
import subprocess
import pedalboard
import plugins

from fastapi import FastAPI, Request, HTTPException
from fastapi.responses import JSONResponse, StreamingResponse, FileResponse
from fastapi.staticfiles import StaticFiles
from fastapi.middleware.cors import CORSMiddleware
import uvicorn

NAM_DIR = os.environ.get("JNAM_DIR", os.path.expanduser("~/nam"))
MODELS_DIR = os.path.join(NAM_DIR, "models")
IRS_DIR = os.path.join(NAM_DIR, "irs")
CURRENT_MODEL = os.path.join(NAM_DIR, "current_model.nam")
CURRENT_IR = os.path.join(NAM_DIR, "current_ir.wav")
CAB_CONF = os.path.join(NAM_DIR, "cab.conf")
CAB_MODE_FILE = os.path.join(NAM_DIR, "cab_mode")
AUDIO_DEV_FILE = os.path.join(NAM_DIR, "audio_device")
BUFFER_FILE = os.path.join(NAM_DIR, "buffer_size")
IN_CHAN_FILE = os.path.join(NAM_DIR, "input_channel")
OUT_CHAN_FILE = os.path.join(NAM_DIR, "output_channel")
CONNECTIONS_XML = os.path.join(NAM_DIR, "connections.xml")
FX_FILE = os.path.join(NAM_DIR, "fx.json")
FIFO_PATH = "/tmp/nam_control.fifo"
DRIVE_FIFO = "/tmp/nam_drive.fifo"
DELAY_FIFO = "/tmp/nam_delay.fifo"
REVERB_FIFO = "/tmp/nam_reverb.fifo"
METRONOME_FIFO = "/tmp/nam_metronome.fifo"
STATIC_DIR = os.path.join(os.path.dirname(os.path.realpath(__file__)), "static")

DEFAULT_FX = {
    "drive": {
        "enabled": False,
        "model": "ts9",
        "drive": 0.5,
        "tone": 400.0,
        "level": -10.0
    },
    "delay": {
        "enabled": False,
        "time": 350.0,
        "level": -8.0,
        "lfo": 0.2
    },
    "reverb": {
        "enabled": False,
        "dry_wet": 30.0,
        "roomsize": 0.5,
        "damp": 0.3
    }
}

DEFAULT_METRONOME = {
    "enabled": False,
    "bpm": 120.0,
    "beats": 4,
    "subdiv": 1,
    "volume": 0.8,
    "sound": 0,
    "hw_enabled": True
}

state_cache = {
    "input_level": 0.0,
    "output_level": 0.0,
    "quality_scale": 1.0,
    "tuner_active": False,
    "metronome": DEFAULT_METRONOME.copy()
}

tuner_process = None
metronome_process = None


def get_models():
    return sorted(glob.glob(os.path.join(MODELS_DIR, "**/*.nam"), recursive=True))


def get_irs():
    return sorted(glob.glob(os.path.join(IRS_DIR, "**/*.wav"), recursive=True))


def get_current_model():
    if os.path.islink(CURRENT_MODEL):
        return os.path.realpath(CURRENT_MODEL)
    return None


_metadata_cache = {}


def get_current_ir():
    if os.path.islink(CURRENT_IR):
        return os.path.realpath(CURRENT_IR)
    return None


def get_model_metadata(model_path):
    if not model_path or not os.path.exists(model_path):
        return {}
    real = os.path.realpath(model_path)
    if real in _metadata_cache:
        return _metadata_cache[real]
    try:
        with open(real, "r", encoding="utf-8", errors="ignore") as f:
            data = json.load(f)
            meta = data.get("metadata", {})
            _metadata_cache[real] = meta
            return meta
    except Exception:
        return {}


def get_cab_mode():
    if os.path.exists(CAB_MODE_FILE):
        try:
            with open(CAB_MODE_FILE, "r") as f:
                return f.read().strip().lower()
        except Exception:
            return "auto"
    return "auto"


def set_cab_mode(mode):
    with open(CAB_MODE_FILE, "w") as f:
        f.write(mode.strip().lower() + "\n")


def is_cab_effective_enabled():
    mode = get_cab_mode()
    if mode == "on":
        return True
    elif mode in ["off", "bypass"]:
        return False
    else:  # auto
        cur_m = get_current_model()
        meta = get_model_metadata(cur_m)
        return meta.get("gear_type") != "amp_cab"


def get_audio_device():
    if os.path.exists(AUDIO_DEV_FILE):
        try:
            with open(AUDIO_DEV_FILE, "r") as f:
                val = f.read().strip()
                if val:
                    return val
        except Exception:
            pass
    return "auto"


def set_audio_device(dev):
    with open(AUDIO_DEV_FILE, "w") as f:
        f.write(dev.strip() + "\n")


def get_input_channel():
    if os.path.exists(IN_CHAN_FILE):
        try:
            with open(IN_CHAN_FILE, "r") as f:
                val = f.read().strip().lower()
                if val in ["both", "1", "2"]:
                    return val
        except Exception:
            pass
    return "both"


def set_input_channel(chan):
    with open(IN_CHAN_FILE, "w") as f:
        f.write(chan.strip().lower() + "\n")


def get_output_channel():
    if os.path.exists(OUT_CHAN_FILE):
        try:
            with open(OUT_CHAN_FILE, "r") as f:
                val = f.read().strip().lower()
                if val in ["stereo", "1", "2"]:
                    return val
        except Exception:
            pass
    return "stereo"


def set_output_channel(chan):
    with open(OUT_CHAN_FILE, "w") as f:
        f.write(chan.strip().lower() + "\n")


def get_alsa_cards():
    cards = []
    if not os.path.exists("/proc/asound/cards"):
        return cards
    try:
        with open("/proc/asound/cards", "r") as f:
            content = f.read()
        matches = re.findall(r'^\s*(\d+)\s+\[([^\]]+)\]:\s+([^\n]+)\n\s+([^\n]+)', content, re.MULTILINE)
        cur_dev = get_audio_device()
        for m in matches:
            idx = int(m[0])
            card_id = m[1].strip()
            name = m[2].strip()
            desc = m[3].strip()
            dev_hw = f"hw:{idx}"
            cards.append({
                "index": idx,
                "id": card_id,
                "name": name,
                "desc": desc,
                "hw": dev_hw,
                "is_active": (cur_dev == dev_hw or (cur_dev == "auto" and "USB" in card_id))
            })
    except Exception:
        pass
    return cards


def get_hardware_audio_params():
    rate = 48000
    period_size = None
    periods = 3
    try:
        for pcm_path in glob.glob("/proc/asound/card*/pcm0p/sub0/hw_params"):
            with open(pcm_path, "r") as f:
                content = f.read()
            m_rate = re.search(r'^rate:\s*(\d+)', content, re.MULTILINE)
            m_period = re.search(r'^period_size:\s*(\d+)', content, re.MULTILINE)
            m_buf = re.search(r'^buffer_size:\s*(\d+)', content, re.MULTILINE)
            if m_rate:
                rate = int(m_rate.group(1))
            if m_period:
                period_size = int(m_period.group(1))
            if m_buf and m_period and int(m_period.group(1)) > 0:
                periods = int(m_buf.group(1)) // int(m_period.group(1))
            if period_size is not None:
                break
    except Exception:
        pass

    if period_size is None:
        try:
            out = subprocess.check_output(["jack_bufsize"], stderr=subprocess.DEVNULL).decode().strip()
            if out and out.isdigit():
                period_size = int(out)
        except Exception:
            pass

    if period_size is None and os.path.exists(BUFFER_FILE):
        try:
            with open(BUFFER_FILE, "r") as f:
                val = f.read().strip()
                if val.isdigit():
                    period_size = int(val)
        except Exception:
            pass

    if period_size is None:
        period_size = 256

    latency_ms = round((period_size / float(rate)) * 1000.0, 2)
    return {
        "sample_rate": rate,
        "buffer_size": period_size,
        "periods": periods,
        "latency_ms": latency_ms
    }


def set_buffer_size(size):
    try:
        size = int(size)
    except ValueError:
        return False
    os.makedirs(NAM_DIR, exist_ok=True)
    with open(BUFFER_FILE, "w") as f:
        f.write(str(size) + "\n")
    applied_live = False
    try:
        ret = subprocess.call(["jack_bufsize", str(size)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        applied_live = (ret == 0)
    except Exception:
        pass
    return applied_live


def get_fx_state():
    if os.path.exists(FX_FILE):
        try:
            with open(FX_FILE, "r") as f:
                data = json.load(f)
                res = {k: v.copy() for k, v in DEFAULT_FX.items()}
                for k, v in data.items():
                    if k in res and isinstance(v, dict):
                        res[k].update(v)
                return res
        except Exception:
            pass
    return {k: v.copy() for k, v in DEFAULT_FX.items()}


def save_fx_state(state):
    try:
        os.makedirs(NAM_DIR, exist_ok=True)
        with open(FX_FILE, "w") as f:
            json.dump(state, f, indent=2)
    except Exception:
        pass


def send_fx_fifo(fifo_path, cmd):
    if os.path.exists(fifo_path):
        try:
            with open(fifo_path, "w") as fp:
                fp.write(cmd + "\n")
            return True
        except Exception:
            return False
    return False


def update_fx_params(slot, params):
    fx = get_fx_state()
    if slot not in fx:
        return fx
    fx[slot].update(params)
    save_fx_state(fx)

    if slot == "drive":
        if "drive" in params:
            send_fx_fifo(DRIVE_FIFO, f"fslider2_ = {float(params['drive']):.6f}")
        if "tone" in params:
            send_fx_fifo(DRIVE_FIFO, f"fslider1_ = {float(params['tone']):.6f}")
        if "level" in params:
            send_fx_fifo(DRIVE_FIFO, f"fslider0_ = {float(params['level']):.6f}")
        if "enabled" in params:
            send_fx_fifo(DRIVE_FIFO, f"BYPASS = {1.0 if params['enabled'] else 0.0:.1f}")

    elif slot == "delay":
        if "time" in params:
            t = float(params["time"])
            send_fx_fifo(DELAY_FIFO, f"timt_l = {t:.6f}")
            send_fx_fifo(DELAY_FIFO, f"timt_r = {t:.6f}")
        if "level" in params:
            l = float(params["level"])
            send_fx_fifo(DELAY_FIFO, f"level_l = {l:.6f}")
            send_fx_fifo(DELAY_FIFO, f"level_r = {l:.6f}")
        if "lfo" in params:
            send_fx_fifo(DELAY_FIFO, f"lfo = {float(params['lfo']):.6f}")
        if "enabled" in params:
            send_fx_fifo(DELAY_FIFO, f"BYPASS = {1.0 if params['enabled'] else 0.0:.1f}")

    elif slot == "reverb":
        if "dry_wet" in params:
            send_fx_fifo(REVERB_FIFO, f"dry_wet = {float(params['dry_wet']):.6f}")
        if "roomsize" in params:
            send_fx_fifo(REVERB_FIFO, f"roomsize = {float(params['roomsize']):.6f}")
        if "damp" in params:
            send_fx_fifo(REVERB_FIFO, f"damp = {float(params['damp']):.6f}")

    return fx


def generate_connections_xml(in_chan=None, out_chan=None, cab_enabled=None, fx_state=None):
    if in_chan is None:
        in_chan = get_input_channel()
    if out_chan is None:
        out_chan = get_output_channel()
    if cab_enabled is None:
        cab_enabled = is_cab_effective_enabled()
    if fx_state is None:
        fx_state = get_fx_state()

    drive_on = fx_state.get("drive", {}).get("enabled", False)
    delay_on = fx_state.get("delay", {}).get("enabled", False)
    reverb_on = fx_state.get("reverb", {}).get("enabled", False)

    in_ports = []
    if in_chan in ["both", "1"]: in_ports.append("capture_1")
    if in_chan in ["both", "2"]: in_ports.append("capture_2")

    clients = {}
    def add_conn(src_client, src_port, dest_client_port):
        if src_client not in clients:
            clients[src_client] = {}
        if src_port not in clients[src_client]:
            clients[src_client][src_port] = []
        if dest_client_port not in clients[src_client][src_port]:
            clients[src_client][src_port].append(dest_client_port)

    if drive_on:
        for p in in_ports:
            add_conn("system", p, "drive:in")
        add_conn("drive", "out", "nam:input")
    else:
        for p in in_ports:
            add_conn("system", p, "nam:input")

    if cab_enabled:
        add_conn("nam", "output", "cab:in")
        curr_out_l = ("cab", "out")
        curr_out_r = ("cab", "out")
    else:
        curr_out_l = ("nam", "output")
        curr_out_r = ("nam", "output")

    if delay_on:
        add_conn(curr_out_l[0], curr_out_l[1], "delay:in")
        add_conn(curr_out_r[0], curr_out_r[1], "delay:in1")
        curr_out_l = ("delay", "out")
        curr_out_r = ("delay", "out1")

    if reverb_on:
        add_conn(curr_out_l[0], curr_out_l[1], "reverb:in")
        add_conn(curr_out_r[0], curr_out_r[1], "reverb:in1")
        curr_out_l = ("reverb", "out")
        curr_out_r = ("reverb", "out1")

    if out_chan in ["stereo", "1"]:
        add_conn(curr_out_l[0], curr_out_l[1], "system:playback_1")
    if out_chan in ["stereo", "2"]:
        add_conn(curr_out_r[0], curr_out_r[1], "system:playback_2")

    lines = ['<?xml version="1.0" encoding="utf-8"?>', '<aj-snapshot>', '<jack>']
    for c_name, ports in clients.items():
        lines.append(f'  <client name="{c_name}">')
        for p_name, dests in ports.items():
            lines.append(f'    <port name="{p_name}">')
            for d in dests:
                lines.append(f'      <connection port="{d}" />')
            lines.append('    </port>')
        lines.append('  </client>')
    lines.append('</jack>')
    lines.append('</aj-snapshot>')

    content = "\n".join(lines) + "\n"
    with open(CONNECTIONS_XML, "w") as f:
        f.write(content)
    return content


def apply_jack_routing_live():
    in_chan = get_input_channel()
    out_chan = get_output_channel()
    cab_enabled = is_cab_effective_enabled()
    try:
        pedalboard.apply_jack_routing_live(in_chan, out_chan, cab_enabled)
    except Exception as e:
        print(f"[routing] Error applying modular pedalboard routing: {e}")
        generate_connections_xml()
        try:
            subprocess.call(["aj-snapshot", "-r", "-j", "-x", CONNECTIONS_XML], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        except Exception:
            pass


def send_fifo(cmd):
    if os.path.exists(FIFO_PATH):
        try:
            with open(FIFO_PATH, "w") as fp:
                fp.write(cmd + "\n")
            return True
        except Exception:
            return False
    return False


def start_tuner():
    global tuner_process
    if tuner_process and tuner_process.poll() is None:
        return tuner_process

    state_cache["tuner_active"] = True

    for src in ["nam:output", "cab:out"]:
        for pb in ["system:playback_1", "system:playback_2"]:
            subprocess.call(["jack_disconnect", src, pb], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    send_fifo("output_level = -90.0")

    in_chan = get_input_channel()
    target_port = "system:capture_1" if in_chan == "1" else "system:capture_2"

    bin_paths = [
        "/usr/local/bin/jnam-tuner",
        "/opt/jnam/bin/jnam-tuner",
        os.path.join(os.path.dirname(os.path.realpath(__file__)), "..", "bin", "jnam-tuner")
    ]
    tuner_bin = next((p for p in bin_paths if os.path.exists(p) and os.access(p, os.X_OK)), None)
    if not tuner_bin:
        print("[tuner] Error: jnam-tuner binary not found.")
        return None

    try:
        tuner_process = subprocess.Popen(
            [tuner_bin, target_port],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            bufsize=1,
            universal_newlines=True
        )
        return tuner_process
    except Exception as e:
        print(f"[tuner] Failed starting tuner: {e}")
        return None


def stop_tuner():
    global tuner_process
    state_cache["tuner_active"] = False

    if tuner_process:
        try:
            tuner_process.terminate()
            tuner_process.wait(timeout=0.5)
        except Exception:
            try:
                tuner_process.kill()
            except Exception:
                pass
        tuner_process = None

    apply_jack_routing_live()
    send_fifo(f"output_level = {state_cache['output_level']}")


def ensure_metronome_running():
    global metronome_process
    if metronome_process and metronome_process.poll() is None:
        return True

    bin_paths = [
        "/usr/local/bin/jnam-metronome",
        "/opt/jnam/bin/jnam-metronome",
        os.path.join(os.path.dirname(os.path.realpath(__file__)), "..", "bin", "jnam-metronome")
    ]
    metro_bin = next((p for p in bin_paths if os.path.exists(p) and os.access(p, os.X_OK)), None)
    if not metro_bin:
        print("[metronome] Warning: jnam-metronome binary not found.")
        return False

    try:
        metronome_process = subprocess.Popen(
            [metro_bin],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL
        )
        time.sleep(0.08)
        return True
    except Exception as e:
        print(f"[metronome] Failed starting metronome binary: {e}")
        return False


def send_metronome_cmd(cmd):
    if not os.path.exists(METRONOME_FIFO):
        try:
            os.mkfifo(METRONOME_FIFO, 0o666)
        except OSError:
            pass
    try:
        fd = os.open(METRONOME_FIFO, os.O_WRONLY | os.O_NONBLOCK)
        os.write(fd, f"{cmd}\n".encode("utf-8"))
        os.close(fd)
        return True
    except Exception:
        return False


def update_metronome_params(params):
    metro = state_cache.setdefault("metronome", DEFAULT_METRONOME.copy())
    metro.update(params)

    if metro.get("hw_enabled", True) and metro.get("enabled", False):
        ensure_metronome_running()
        send_metronome_cmd(f"BPM {float(metro['bpm']):.1f}")
        send_metronome_cmd(f"BEATS {int(metro['beats'])}")
        send_metronome_cmd(f"SUBDIV {int(metro['subdiv'])}")
        send_metronome_cmd(f"VOL {float(metro['volume']):.2f}")
        send_metronome_cmd(f"SOUND {int(metro['sound'])}")
        send_metronome_cmd("START")
    else:
        send_metronome_cmd("STOP")

    return metro


def stop_metronome():
    global metronome_process
    send_metronome_cmd("STOP")
    send_metronome_cmd("QUIT")
    if metronome_process:
        try:
            metronome_process.terminate()
            metronome_process.wait(timeout=0.4)
        except Exception:
            try:
                metronome_process.kill()
            except Exception:
                pass
        metronome_process = None


def restart_service():
    for svc in ["jnam.service", "nam-rig.service"]:
        try:
            if subprocess.call(["systemctl", "is-active", "--quiet", svc]) == 0:
                subprocess.call(["sudo", "systemctl", "restart", svc])
                return True
        except Exception:
            pass
    try:
        subprocess.call(["sudo", "systemctl", "restart", "nam-rig.service"])
        return True
    except Exception:
        return False


def restart_jack():
    for svc in ["jnam-jack.service", "jack.service"]:
        try:
            if subprocess.call(["systemctl", "is-active", "--quiet", svc]) == 0:
                subprocess.call(["sudo", "systemctl", "restart", svc])
                restart_service()
                return True
        except Exception:
            pass
    try:
        subprocess.call(["sudo", "systemctl", "restart", "jack.service"])
        restart_service()
        return True
    except Exception:
        return False


_last_cpu_time = 0.0
_cached_cpu = (0.0, 0.0)


def is_process_running(proc_name):
    try:
        for pid in os.listdir("/proc"):
            if pid.isdigit():
                try:
                    with open(f"/proc/{pid}/comm", "r") as f:
                        if proc_name in f.read():
                            return True
                except Exception:
                    pass
    except Exception:
        pass
    return False


def get_full_status():
    global _last_cpu_time, _cached_cpu
    now = time.time()

    jack_active = is_process_running("jackd")
    rig_active = is_process_running("jalv")

    cur_m = get_current_model()
    meta = get_model_metadata(cur_m) if cur_m else {}
    cur_ir = get_current_ir()
    cab_mode = get_cab_mode()
    cab_active = is_cab_effective_enabled()
    in_chan = get_input_channel()
    out_chan = get_output_channel()

    in_ports = []
    if in_chan in ["both", "1"]: in_ports.append("system:capture_1")
    if in_chan in ["both", "2"]: in_ports.append("system:capture_2")
    connections = {
        "nam:input": in_ports,
        "system:playback_1": ["nam:output"],
        "system:playback_2": ["nam:output"]
    }

    if now - _last_cpu_time > 5.0:
        _last_cpu_time = now
        jalv_cpu, jackd_cpu = 0.0, 0.0
        try:
            ps_out = subprocess.check_output(["ps", "-eo", "comm,%cpu"], stderr=subprocess.DEVNULL).decode()
            for line in ps_out.splitlines():
                parts = line.strip().split()
                if len(parts) >= 2:
                    comm, cpu_str = parts[0], parts[1]
                    if "jalv" in comm:
                        jalv_cpu = float(cpu_str)
                    elif "jackd" in comm:
                        jackd_cpu = float(cpu_str)
            _cached_cpu = (jalv_cpu, jackd_cpu)
        except Exception:
            pass
    else:
        jalv_cpu, jackd_cpu = _cached_cpu

    hw_p = get_hardware_audio_params()

    return {
        "jack_running": jack_active,
        "rig_running": rig_active,
        "current_model": {
            "path": cur_m,
            "filename": os.path.basename(cur_m) if cur_m else None,
            "folder": os.path.basename(os.path.dirname(cur_m)) if cur_m else None,
            "gear_type": meta.get("gear_type", "unknown"),
            "is_full_rig": meta.get("gear_type") == "amp_cab",
            "name": meta.get("name", os.path.basename(cur_m) if cur_m else "None")
        },
        "current_ir": {
            "path": cur_ir,
            "filename": os.path.basename(cur_ir) if cur_ir else None,
            "folder": os.path.basename(os.path.dirname(cur_ir)) if cur_ir else None
        },
        "cab": {
            "mode": cab_mode,
            "effective_active": cab_active,
            "bypassed": not cab_active
        },
        "audio_hardware": {
            "configured_device": get_audio_device(),
            "input_channel": get_input_channel(),
            "output_channel": get_output_channel(),
            "available_cards": get_alsa_cards(),
            "buffer_size": hw_p["buffer_size"],
            "sample_rate": hw_p["sample_rate"],
            "periods": hw_p["periods"],
            "latency_ms": hw_p["latency_ms"]
        },
        "dsp": state_cache,
        "fx": get_fx_state(),
        "pedalboard": pedalboard.get_pedalboard(),
        "tuner": {
            "active": state_cache["tuner_active"]
        },
        "metronome": state_cache.setdefault("metronome", DEFAULT_METRONOME.copy()),
        "telemetry": {
            "jalv_cpu": jalv_cpu,
            "jackd_cpu": jackd_cpu,
            "routing": connections,
            "buffer_size": hw_p["buffer_size"],
            "sample_rate": hw_p["sample_rate"],
            "latency_ms": hw_p["latency_ms"]
        }
    }


# =========================================================================
# FastAPI Application & Routes
# =========================================================================

app = FastAPI(title="JNAM Controller", docs_url=None, redoc_url=None)

app.add_middleware(
    CORSMiddleware,
    allow_origins=["*"],
    allow_credentials=True,
    allow_methods=["*"],
    allow_headers=["*"],
)


@app.on_event("startup")
def startup_event():
    try:
        pedalboard.ensure_all_pedals_running()
        apply_jack_routing_live()
    except Exception as e:
        print(f"[pedalboard] Init error: {e}")


@app.on_event("shutdown")
def shutdown_event():
    stop_tuner()
    stop_metronome()
    pedalboard.stop_all_pedals()


@app.get("/api/status")
def api_status():
    return get_full_status()


@app.get("/api/models")
def api_models():
    models = []
    cur_m = get_current_model()
    for m in get_models():
        meta = get_model_metadata(m)
        models.append({
            "path": m,
            "filename": os.path.basename(m),
            "folder": os.path.basename(os.path.dirname(m)),
            "gear_type": meta.get("gear_type", "unknown"),
            "is_full_rig": meta.get("gear_type") == "amp_cab",
            "is_active": m == cur_m
        })
    return {"models": models}


@app.get("/api/irs")
def api_irs():
    irs = []
    cur_ir = get_current_ir()
    for ir in get_irs():
        irs.append({
            "path": ir,
            "filename": os.path.basename(ir),
            "folder": os.path.basename(os.path.dirname(ir)),
            "is_active": ir == cur_ir
        })
    return {"irs": irs}


@app.get("/api/devices")
def api_devices():
    return {
        "configured": get_audio_device(),
        "cards": get_alsa_cards()
    }


@app.get("/api/fx")
def api_fx():
    return get_fx_state()


@app.get("/api/metronome")
def api_metronome():
    return state_cache.setdefault("metronome", DEFAULT_METRONOME.copy())


@app.get("/api/plugins")
def api_plugins():
    cache_file = os.path.join(NAM_DIR, "plugins_cache.json")
    return plugins.get_plugins_catalog(cache_file)


@app.get("/api/pedalboard")
def api_pedalboard():
    pedalboard.ensure_all_pedals_running()
    return pedalboard.get_pedalboard()


@app.get("/api/tuner/stream")
def api_tuner_stream():
    proc = start_tuner()
    if not proc or not proc.stdout:
        raise HTTPException(status_code=500, detail="Could not start tuner engine")

    def event_stream():
        try:
            for line in proc.stdout:
                if not line:
                    break
                yield f"data: {line.strip()}\n\n"
        except Exception:
            pass
        finally:
            stop_tuner()

    return StreamingResponse(
        event_stream(),
        media_type="text/event-stream",
        headers={
            "Cache-Control": "no-cache",
            "Connection": "keep-alive",
            "Access-Control-Allow-Origin": "*"
        }
    )


@app.post("/api/model")
async def api_set_model(req: Request):
    req_data = await req.json()
    target = req_data.get("path")
    if not target:
        name = req_data.get("name", "").lower()
        for m in get_models():
            if name in m.lower():
                target = m
                break
    if target and os.path.exists(target):
        if os.path.lexists(CURRENT_MODEL):
            os.remove(CURRENT_MODEL)
        os.symlink(target, CURRENT_MODEL)
        restart_service()
        return {"success": True, "model": target}
    raise HTTPException(status_code=400, detail="Model not found")


@app.post("/api/ir")
async def api_set_ir(req: Request):
    req_data = await req.json()
    target = req_data.get("path")
    if not target:
        name = req_data.get("name", "").lower()
        for ir in get_irs():
            if name in ir.lower():
                target = ir
                break
    if target and os.path.exists(target):
        if os.path.lexists(CURRENT_IR):
            os.remove(CURRENT_IR)
        os.symlink(target, CURRENT_IR)
        with open(CAB_CONF, "w") as fp:
            fp.write(f"""/convolver/new 1 1 128 2048 1.0\n/input/name 1 in\n/output/name 1 out\n/impulse/read 1 1 1 0 0 0 1 "{CURRENT_IR}"\n""")
        restart_service()
        return {"success": True, "ir": target}
    raise HTTPException(status_code=400, detail="IR not found")


@app.post("/api/cab")
async def api_set_cab(req: Request):
    req_data = await req.json()
    mode = req_data.get("mode", "auto").lower()
    if mode in ["auto", "on", "off", "bypass"]:
        if mode == "bypass":
            mode = "off"
        set_cab_mode(mode)
        restart_service()
        return {"success": True, "mode": mode, "effective_active": is_cab_effective_enabled()}
    raise HTTPException(status_code=400, detail="Invalid mode")


@app.post("/api/routing")
async def api_set_routing(req: Request):
    req_data = await req.json()
    changed_device = False
    if "device" in req_data:
        dev = str(req_data["device"]).strip()
        set_audio_device(dev)
        changed_device = True

    if "input_channel" in req_data:
        in_chan = str(req_data["input_channel"]).lower()
        if in_chan in ["both", "1", "2"]:
            set_input_channel(in_chan)

    if "output_channel" in req_data:
        out_chan = str(req_data["output_channel"]).lower()
        if out_chan in ["stereo", "1", "2"]:
            set_output_channel(out_chan)

    if changed_device:
        restart_jack()
    else:
        apply_jack_routing_live()

    return {
        "success": True,
        "input_channel": get_input_channel(),
        "output_channel": get_output_channel(),
        "device": get_audio_device()
    }


@app.post("/api/buffer")
async def api_set_buffer(req: Request):
    req_data = await req.json()
    buf_size = req_data.get("buffer_size")
    try:
        buf_size = int(buf_size)
    except Exception:
        buf_size = None
    if buf_size in [64, 128, 256, 512, 1024]:
        applied = set_buffer_size(buf_size)
        hw_p = get_hardware_audio_params()
        return {
            "success": True,
            "applied_live": applied,
            "buffer_size": hw_p["buffer_size"],
            "sample_rate": hw_p["sample_rate"],
            "latency_ms": hw_p["latency_ms"]
        }
    raise HTTPException(status_code=400, detail="Invalid buffer size. Options: 64, 128, 256, 512, 1024")


@app.post("/api/fx")
async def api_set_fx(req: Request):
    req_data = await req.json()
    slot = req_data.get("slot")
    if slot in ["drive", "delay", "reverb"]:
        changed_enabled = False
        params = {}
        if "enabled" in req_data:
            params["enabled"] = bool(req_data["enabled"])
            changed_enabled = True
        for p in ["drive", "tone", "level", "time", "lfo", "dry_wet", "roomsize", "damp", "model"]:
            if p in req_data:
                params[p] = req_data[p]
        new_fx = update_fx_params(slot, params)
        if changed_enabled:
            apply_jack_routing_live()
        return {"success": True, "fx": new_fx}
    raise HTTPException(status_code=400, detail="Invalid slot. Options: drive, delay, reverb")


@app.post("/api/gain")
async def api_set_gain(req: Request):
    req_data = await req.json()
    channel = req_data.get("channel", "in").lower()
    try:
        val = float(req_data.get("value", 0.0))
    except Exception:
        val = 0.0

    sym = "input_level" if "in" in channel else "output_level"
    state_cache[sym] = val
    ok = send_fifo(f"{sym} = {val}")
    return {"success": ok, "parameter": sym, "value": val}


@app.post("/api/quality")
async def api_set_quality(req: Request):
    req_data = await req.json()
    try:
        val = float(req_data.get("value", 1.0))
    except Exception:
        val = 1.0
    val = max(0.0, min(1.0, val))
    state_cache["quality_scale"] = val
    ok = send_fifo(f"quality_scale = {val}")
    return {"success": ok, "parameter": "quality_scale", "value": val}


@app.post("/api/tuner/stop")
def api_tuner_stop():
    stop_tuner()
    return {"success": True, "active": False}


@app.post("/api/metronome")
async def api_set_metronome(req: Request):
    req_data = await req.json()
    new_metro = update_metronome_params(req_data)
    return {"success": True, "metronome": new_metro}


@app.post("/api/pedalboard/add")
async def api_pedalboard_add(req: Request):
    req_data = await req.json()
    uri = req_data.get("uri")
    pos = req_data.get("position", "post")
    new_slot = pedalboard.add_pedal(uri, pos)
    apply_jack_routing_live()
    return {"success": True, "slot": new_slot, "pedalboard": pedalboard.get_pedalboard()}


@app.post("/api/pedalboard/remove")
async def api_pedalboard_remove(req: Request):
    req_data = await req.json()
    slot_id = req_data.get("id")
    ok = pedalboard.remove_pedal(slot_id)
    apply_jack_routing_live()
    return {"success": ok, "pedalboard": pedalboard.get_pedalboard()}


@app.post("/api/pedalboard/reorder")
async def api_pedalboard_reorder(req: Request):
    req_data = await req.json()
    slot_ids = req_data.get("ids", [])
    new_pb = pedalboard.reorder_pedals(slot_ids)
    apply_jack_routing_live()
    return {"success": True, "pedalboard": new_pb}


@app.post("/api/pedalboard/slot")
async def api_pedalboard_slot(req: Request):
    req_data = await req.json()
    slot_id = req_data.get("id")
    target = pedalboard.update_pedal_slot(slot_id, req_data)
    if "enabled" in req_data or "position" in req_data:
        apply_jack_routing_live()
    return {"success": target is not None, "slot": target, "pedalboard": pedalboard.get_pedalboard()}


@app.post("/api/pedalboard/clear")
def api_pedalboard_clear():
    pedalboard.stop_all_pedals()
    pb = {"slots": []}
    pedalboard.save_pedalboard(pb)
    apply_jack_routing_live()
    return {"success": True, "pedalboard": pb}


@app.post("/api/service")
async def api_set_service(req: Request):
    req_data = await req.json()
    action = req_data.get("action", "restart").lower()
    if action == "restart":
        ok = restart_service()
        return {"success": ok, "action": action}
    raise HTTPException(status_code=400, detail="Unsupported action")


# Serve static web frontend
if os.path.exists(STATIC_DIR):
    @app.get("/")
    def get_index():
        return FileResponse(os.path.join(STATIC_DIR, "index.html"))

    app.mount("/", StaticFiles(directory=STATIC_DIR, html=True), name="static")


def run_server(host="0.0.0.0", port=8080):
    print(f"JNAM Web Controller (FastAPI/Uvicorn) running at http://{host}:{port}/")
    uvicorn.run(app, host=host, port=port, log_level="warning")


if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8080
    run_server(port=port)
