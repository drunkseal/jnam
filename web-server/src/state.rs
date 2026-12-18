use crate::config::Config;
use crate::fifo::{send_fifo, DELAY_FIFO, DRIVE_FIFO, REVERB_FIFO};
use crate::metronome::{MetronomeManager, MetronomeState};
use crate::models::{
    get_cab_mode, get_current_ir, get_current_model, get_model_metadata, is_cab_effective_enabled,
};
use crate::pedalboard::{get_pedalboard, PedalboardManager};
use crate::tuner::TunerManager;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DspState {
    pub input_level: f64,
    pub output_level: f64,
    pub quality_scale: f64,
}

impl Default for DspState {
    fn default() -> Self {
        Self {
            input_level: 0.0,
            output_level: 0.0,
            quality_scale: 1.0,
        }
    }
}

pub struct CpuCache {
    pub last_checked: Instant,
    pub jalv_cpu: f64,
    pub jackd_cpu: f64,
    pub modhost_cpu: f64,
}

pub struct AppState {
    pub config: Config,
    pub pedalboard: Arc<PedalboardManager>,
    pub metronome: Arc<MetronomeManager>,
    pub tuner: Arc<TunerManager>,
    pub dsp: Mutex<DspState>,
    pub metronome_state: Mutex<MetronomeState>,
    pub cpu_cache: Mutex<CpuCache>,
    /// Broadcast channel for live output meter frames.
    pub meter_tx: tokio::sync::broadcast::Sender<String>,
    /// Serializes all state changes that touch pedalboard files and JACK routing.
    pub control: Mutex<()>,
}

impl AppState {
    pub fn new(config: Config) -> Self {
        let dsp = fs::read_to_string(&config.dsp_file)
            .ok()
            .and_then(|s| serde_json::from_str::<DspState>(&s).ok())
            .unwrap_or_default();
        let metronome_state = fs::read_to_string(&config.metronome_file)
            .ok()
            .and_then(|s| serde_json::from_str::<MetronomeState>(&s).ok())
            .unwrap_or_default();

        let (meter_tx, _) = tokio::sync::broadcast::channel::<String>(16);

        Self {
            pedalboard: Arc::new(PedalboardManager::new()),
            metronome: Arc::new(MetronomeManager::new()),
            tuner: Arc::new(TunerManager::new()),
            dsp: Mutex::new(dsp),
            metronome_state: Mutex::new(metronome_state),
            cpu_cache: Mutex::new(CpuCache {
                last_checked: Instant::now() - std::time::Duration::from_secs(10),
                jalv_cpu: 0.0,
                jackd_cpu: 0.0,
                modhost_cpu: 0.0,
            }),
            meter_tx,
            control: Mutex::new(()),
            config,
        }
    }

    pub fn save_dsp_state(&self) {
        let dsp = self.dsp.lock().unwrap().clone();
        if let Ok(s) = serde_json::to_string_pretty(&dsp) {
            crate::fsutil::write_atomic(&self.config.dsp_file, &s);
        }
    }

    pub fn save_metronome_state(&self, m: &MetronomeState) {
        if let Ok(s) = serde_json::to_string_pretty(m) {
            crate::fsutil::write_atomic(&self.config.metronome_file, &s);
        }
    }

    pub fn get_fx_state(&self) -> serde_json::Value {
        let default_fx = serde_json::json!({
            "drive": {
                "enabled": false,
                "model": "ts9",
                "drive": 0.5,
                "tone": 400.0,
                "level": -10.0
            },
            "delay": {
                "enabled": false,
                "time": 350.0,
                "level": -8.0,
                "lfo": 0.2
            },
            "reverb": {
                "enabled": false,
                "dry_wet": 30.0,
                "roomsize": 0.5,
                "damp": 0.3
            }
        });

        if self.config.fx_file.exists() {
            if let Ok(content) = fs::read_to_string(&self.config.fx_file) {
                if let Ok(mut data) = serde_json::from_str::<serde_json::Value>(&content) {
                    if let (Some(base_map), Some(data_map)) = (default_fx.as_object(), data.as_object_mut()) {
                        let mut merged = serde_json::Map::new();
                        for (k, v) in base_map {
                            if let Some(user_slot) = data_map.get_mut(k) {
                                if let (Some(b_obj), Some(u_obj)) = (v.as_object(), user_slot.as_object_mut()) {
                                    let mut slot_merged = b_obj.clone();
                                    for (sk, sv) in u_obj.iter() {
                                        slot_merged.insert(sk.clone(), sv.clone());
                                    }
                                    merged.insert(k.clone(), serde_json::Value::Object(slot_merged));
                                } else {
                                    merged.insert(k.clone(), v.clone());
                                }
                            } else {
                                merged.insert(k.clone(), v.clone());
                            }
                        }
                        return serde_json::Value::Object(merged);
                    }
                }
            }
        }
        default_fx
    }

    pub fn save_fx_state(&self, fx: &serde_json::Value) {
        if let Ok(s) = serde_json::to_string_pretty(fx) {
            crate::fsutil::write_atomic(&self.config.fx_file, &s);
        }
    }

    pub fn update_fx_params(&self, slot: &str, params: &serde_json::Map<String, serde_json::Value>) -> serde_json::Value {
        let mut fx = self.get_fx_state();
        if let Some(slot_obj) = fx.get_mut(slot).and_then(|v| v.as_object_mut()) {
            for (k, v) in params {
                slot_obj.insert(k.clone(), v.clone());
            }
            self.save_fx_state(&fx);

            if slot == "drive" {
                if let Some(d) = params.get("drive").and_then(|v| v.as_f64()) {
                    send_fifo(DRIVE_FIFO, &format!("fslider2_ = {:.6}", d));
                }
                if let Some(t) = params.get("tone").and_then(|v| v.as_f64()) {
                    send_fifo(DRIVE_FIFO, &format!("fslider1_ = {:.6}", t));
                }
                if let Some(l) = params.get("level").and_then(|v| v.as_f64()) {
                    send_fifo(DRIVE_FIFO, &format!("fslider0_ = {:.6}", l));
                }
                if let Some(e) = params.get("enabled").and_then(|v| v.as_bool()) {
                    send_fifo(DRIVE_FIFO, &format!("BYPASS = {:.1}", if e { 1.0 } else { 0.0 }));
                }
            } else if slot == "delay" {
                if let Some(t) = params.get("time").and_then(|v| v.as_f64()) {
                    send_fifo(DELAY_FIFO, &format!("timt_l = {:.6}", t));
                    send_fifo(DELAY_FIFO, &format!("timt_r = {:.6}", t));
                }
                if let Some(l) = params.get("level").and_then(|v| v.as_f64()) {
                    send_fifo(DELAY_FIFO, &format!("level_l = {:.6}", l));
                    send_fifo(DELAY_FIFO, &format!("level_r = {:.6}", l));
                }
                if let Some(lfo) = params.get("lfo").and_then(|v| v.as_f64()) {
                    send_fifo(DELAY_FIFO, &format!("lfo = {:.6}", lfo));
                }
                if let Some(e) = params.get("enabled").and_then(|v| v.as_bool()) {
                    send_fifo(DELAY_FIFO, &format!("BYPASS = {:.1}", if e { 1.0 } else { 0.0 }));
                }
            } else if slot == "reverb" {
                if let Some(dw) = params.get("dry_wet").and_then(|v| v.as_f64()) {
                    send_fifo(REVERB_FIFO, &format!("dry_wet = {:.6}", dw));
                }
                if let Some(rs) = params.get("roomsize").and_then(|v| v.as_f64()) {
                    send_fifo(REVERB_FIFO, &format!("roomsize = {:.6}", rs));
                }
                if let Some(dp) = params.get("damp").and_then(|v| v.as_f64()) {
                    send_fifo(REVERB_FIFO, &format!("damp = {:.6}", dp));
                }
            }
        }
        fx
    }

    pub fn get_cpu_telemetry(&self) -> (f64, f64, f64) {
        let mut guard = self.cpu_cache.lock().unwrap();
        if guard.last_checked.elapsed().as_secs() > 5 {
            guard.last_checked = Instant::now();
            let mut jalv_cpu = 0.0;
            let mut jackd_cpu = 0.0;
            let mut modhost_cpu = 0.0;
            if let Ok(output) = Command::new("ps").args(["-eo", "comm,%cpu"]).output() {
                let text = String::from_utf8_lossy(&output.stdout);
                for line in text.lines() {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if parts.len() >= 2 {
                        let comm = parts[0];
                        if let Ok(cpu) = parts[1].parse::<f64>() {
                            if comm.contains("jalv") || comm.contains("jnam-nam") {
                                jalv_cpu += cpu;
                            } else if comm.contains("jackd") {
                                jackd_cpu += cpu;
                            } else if comm.contains("mod-host") {
                                modhost_cpu += cpu;
                            }
                        }
                    }
                }
            }
            guard.jalv_cpu = jalv_cpu;
            guard.jackd_cpu = jackd_cpu;
            guard.modhost_cpu = modhost_cpu;
        }
        (guard.jalv_cpu, guard.jackd_cpu, guard.modhost_cpu)
    }

    pub fn get_full_status(&self) -> serde_json::Value {
        let jack_running = is_process_running("jackd");
        let rig_running = is_nam_running();

        let cur_m = get_current_model(&self.config.current_model);
        let cur_ir = get_current_ir(&self.config.current_ir);
        let cab_mode = get_cab_mode(&self.config.cab_mode_file);
        let cab_active = is_cab_effective_enabled(&self.config.cab_mode_file, &self.config.current_model);
        let in_chan = crate::audio::get_input_channel(&self.config.in_chan_file);
        let out_chan = crate::audio::get_output_channel(&self.config.out_chan_file);
        let cur_dev = crate::audio::get_audio_device(&self.config.audio_dev_file);
        let cards = crate::audio::get_alsa_cards(&cur_dev);
        let hw_p = crate::audio::get_hardware_audio_params(&self.config.buffer_file);
        let (jalv_cpu, jackd_cpu, modhost_cpu) = self.get_cpu_telemetry();

        let model_meta = cur_m
            .as_ref()
            .map(|p| get_model_metadata(p))
            .unwrap_or_else(|| serde_json::json!({}));

        let model_fn = cur_m.as_ref().and_then(|p| p.file_name()).map(|f| f.to_string_lossy().to_string());
        let model_folder = cur_m.as_ref().and_then(|p| p.parent()).and_then(|p| p.file_name()).map(|f| f.to_string_lossy().to_string());
        let model_name = model_meta
            .get("name")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| model_fn.clone())
            .unwrap_or_else(|| "None".to_string());

        let ir_fn = cur_ir.as_ref().and_then(|p| p.file_name()).map(|f| f.to_string_lossy().to_string());
        let ir_folder = cur_ir.as_ref().and_then(|p| p.parent()).and_then(|p| p.file_name()).map(|f| f.to_string_lossy().to_string());

        let in_ports = crate::audio::input_ports(&in_chan);
        let (capture_channels, playback_channels) = crate::audio::selected_channel_caps(&cards);
        let mut conn_map = serde_json::Map::new();
        conn_map.insert("nam:input".to_string(), serde_json::json!(in_ports));
        for port in crate::audio::output_ports(&out_chan) {
            conn_map.insert(port, serde_json::json!(["nam:output"]));
        }
        let connections = serde_json::Value::Object(conn_map);

        let dsp = self.dsp.lock().unwrap().clone();
        let metronome = self.metronome_state.lock().unwrap().clone();
        let tuner_active = self.tuner.is_active();
        let pb = get_pedalboard(&self.config.pedalboard_file);
        let fx = self.get_fx_state();

        serde_json::json!({
            "jack_running": jack_running,
            "rig_running": rig_running,
            "current_model": {
                "path": cur_m.as_ref().map(|p| p.to_string_lossy().to_string()),
                "filename": model_fn,
                "folder": model_folder,
                "gear_type": model_meta.get("gear_type").and_then(|v| v.as_str()).unwrap_or("unknown"),
                "is_full_rig": model_meta.get("gear_type").and_then(|v| v.as_str()) == Some("amp_cab"),
                "name": model_name
            },
            "current_ir": {
                "path": cur_ir.as_ref().map(|p| p.to_string_lossy().to_string()),
                "filename": ir_fn,
                "folder": ir_folder
            },
            "cab": {
                "mode": cab_mode,
                "effective_active": cab_active,
                "bypassed": !cab_active
            },
            "audio_hardware": {
                "configured_device": cur_dev,
                "input_channel": in_chan,
                "output_channel": out_chan,
                "capture_channels": capture_channels,
                "playback_channels": playback_channels,
                "available_cards": cards,
                "buffer_size": hw_p.buffer_size,
                "sample_rate": hw_p.sample_rate,
                "periods": hw_p.periods,
                "latency_ms": hw_p.latency_ms
            },
            "dsp": {
                "input_level": dsp.input_level,
                "output_level": dsp.output_level,
                "quality_scale": dsp.quality_scale,
                "tuner_active": tuner_active,
                "metronome": metronome
            },
            "fx": fx,
            "pedalboard": pb,
            "tuner": {
                "active": tuner_active
            },
            "metronome": metronome,
            "telemetry": {
                "jalv_cpu": jalv_cpu,
                "jackd_cpu": jackd_cpu,
                "modhost_cpu": modhost_cpu,
                "routing": connections,
                "buffer_size": hw_p.buffer_size,
                "sample_rate": hw_p.sample_rate,
                "latency_ms": hw_p.latency_ms
            }
        })
    }
}

pub fn is_nam_running() -> bool {
    is_process_running("jnam-nam") || is_process_running("jalv")
}

pub fn is_process_running(proc_name: &str) -> bool {
    let proc_dir = Path::new("/proc");
    if let Ok(entries) = fs::read_dir(proc_dir) {
        for entry in entries.filter_map(|e| e.ok()) {
            let name = entry.file_name();
            if let Ok(name_str) = name.into_string() {
                if name_str.chars().all(|c| c.is_ascii_digit()) {
                    let comm_path = entry.path().join("comm");
                    if let Ok(comm) = fs::read_to_string(comm_path) {
                        if comm.contains(proc_name) {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

fn unit_exists(svc: &str) -> bool {
    Command::new("systemctl")
        .args(["cat", svc])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn rig_unit() -> &'static str {
    if unit_exists("nam-rig.service") {
        "nam-rig.service"
    } else {
        "jnam.service"
    }
}

fn jack_unit() -> &'static str {
    if unit_exists("jack.service") {
        "jack.service"
    } else {
        "jnam-jack.service"
    }
}

pub fn is_unit_active(svc: &str) -> bool {
    Command::new("systemctl")
        .args(["is-active", "--quiet", svc])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn is_jack_service_active() -> bool {
    is_unit_active(jack_unit())
}

pub fn is_rig_service_active() -> bool {
    is_unit_active(rig_unit())
}

fn systemctl_sudo(action: &str, svc: &str) -> bool {
    Command::new("sudo")
        .args(["systemctl", action, svc])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Start JACK if it is not running.
pub fn ensure_jack_started() -> bool {
    if is_jack_service_active() {
        return true;
    }
    systemctl_sudo("start", jack_unit())
}

/// Start or restart JACK and the rig. Used by the web UI restart button.
pub fn start_or_restart_service() -> bool {
    if !ensure_jack_started() {
        return false;
    }
    systemctl_sudo("restart", rig_unit())
}

/// Restart the rig only if it is running. Do nothing when the audio stack is stopped.
pub fn restart_service_if_active() -> bool {
    if is_rig_service_active() {
        systemctl_sudo("restart", rig_unit())
    } else {
        true
    }
}

/// Stop the rig first, then JACK.
pub fn stop_audio_stack() -> bool {
    let rig_ok = systemctl_sudo("stop", rig_unit());
    let jack_ok = systemctl_sudo("stop", jack_unit());
    rig_ok && jack_ok
}

pub fn poweroff_system() -> bool {
    Command::new("sudo")
        .args(["systemctl", "poweroff"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Send the saved input/output gain and quality values to the NAM process.
/// Waits a short time for the control FIFO to exist after a service restart.
pub fn apply_dsp_state(state: &AppState) {
    let dsp = state.dsp.lock().unwrap().clone();
    let fifo = Path::new(crate::fifo::FIFO_PATH);
    for _ in 0..100 {
        if fifo.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if !fifo.exists() {
        return;
    }
    send_fifo(crate::fifo::FIFO_PATH, &format!("input_level = {}", dsp.input_level));
    send_fifo(crate::fifo::FIFO_PATH, &format!("output_level = {}", dsp.output_level));
    send_fifo(crate::fifo::FIFO_PATH, &format!("quality_scale = {}", dsp.quality_scale));
}

/// Restart JACK if it is running, and restart the rig only if it was running too.
pub fn restart_jack() -> bool {
    if !is_jack_service_active() {
        return true;
    }
    let rig_active = is_rig_service_active();
    if !systemctl_sudo("restart", jack_unit()) {
        return false;
    }
    if rig_active {
        systemctl_sudo("restart", rig_unit())
    } else {
        true
    }
}
