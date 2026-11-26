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
}

pub struct AppState {
    pub config: Config,
    pub pedalboard: Arc<PedalboardManager>,
    pub metronome: Arc<MetronomeManager>,
    pub tuner: Arc<TunerManager>,
    pub dsp: Mutex<DspState>,
    pub metronome_state: Mutex<MetronomeState>,
    pub cpu_cache: Mutex<CpuCache>,
}

impl AppState {
    pub fn new(config: Config) -> Self {
        Self {
            pedalboard: Arc::new(PedalboardManager::new()),
            metronome: Arc::new(MetronomeManager::new()),
            tuner: Arc::new(TunerManager::new()),
            dsp: Mutex::new(DspState::default()),
            metronome_state: Mutex::new(MetronomeState::default()),
            cpu_cache: Mutex::new(CpuCache {
                last_checked: Instant::now() - std::time::Duration::from_secs(10),
                jalv_cpu: 0.0,
                jackd_cpu: 0.0,
            }),
            config,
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
        if let Some(parent) = self.config.fx_file.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(s) = serde_json::to_string_pretty(fx) {
            let _ = fs::write(&self.config.fx_file, s);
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

    pub fn get_cpu_telemetry(&self) -> (f64, f64) {
        let mut guard = self.cpu_cache.lock().unwrap();
        if guard.last_checked.elapsed().as_secs() > 5 {
            guard.last_checked = Instant::now();
            let mut jalv_cpu = 0.0;
            let mut jackd_cpu = 0.0;
            if let Ok(output) = Command::new("ps").args(["-eo", "comm,%cpu"]).output() {
                let text = String::from_utf8_lossy(&output.stdout);
                for line in text.lines() {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if parts.len() >= 2 {
                        let comm = parts[0];
                        if let Ok(cpu) = parts[1].parse::<f64>() {
                            if comm.contains("jalv") {
                                jalv_cpu = cpu;
                            } else if comm.contains("jackd") {
                                jackd_cpu = cpu;
                            }
                        }
                    }
                }
            }
            guard.jalv_cpu = jalv_cpu;
            guard.jackd_cpu = jackd_cpu;
        }
        (guard.jalv_cpu, guard.jackd_cpu)
    }

    pub fn get_full_status(&self) -> serde_json::Value {
        let jack_running = is_process_running("jackd");
        let rig_running = is_process_running("jalv");

        let cur_m = get_current_model(&self.config.current_model);
        let cur_ir = get_current_ir(&self.config.current_ir);
        let cab_mode = get_cab_mode(&self.config.cab_mode_file);
        let cab_active = is_cab_effective_enabled(&self.config.cab_mode_file, &self.config.current_model);
        let in_chan = crate::audio::get_input_channel(&self.config.in_chan_file);
        let out_chan = crate::audio::get_output_channel(&self.config.out_chan_file);
        let cur_dev = crate::audio::get_audio_device(&self.config.audio_dev_file);
        let cards = crate::audio::get_alsa_cards(&cur_dev);
        let hw_p = crate::audio::get_hardware_audio_params(&self.config.buffer_file);
        let (jalv_cpu, jackd_cpu) = self.get_cpu_telemetry();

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

        let mut in_ports = Vec::new();
        if in_chan == "both" || in_chan == "1" {
            in_ports.push("system:capture_1");
        }
        if in_chan == "both" || in_chan == "2" {
            in_ports.push("system:capture_2");
        }

        let connections = serde_json::json!({
            "nam:input": in_ports,
            "system:playback_1": ["nam:output"],
            "system:playback_2": ["nam:output"]
        });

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
                "routing": connections,
                "buffer_size": hw_p.buffer_size,
                "sample_rate": hw_p.sample_rate,
                "latency_ms": hw_p.latency_ms
            }
        })
    }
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

pub fn restart_service() -> bool {
    for svc in ["jnam.service", "nam-rig.service"] {
        if let Ok(s) = Command::new("systemctl")
            .args(["is-active", "--quiet", svc])
            .status()
        {
            if s.success() {
                let _ = Command::new("sudo")
                    .args(["systemctl", "restart", svc])
                    .status();
                return true;
            }
        }
    }
    let status = Command::new("sudo")
        .args(["systemctl", "restart", "nam-rig.service"])
        .status();
    match status {
        Ok(s) => s.success(),
        Err(_) => false,
    }
}

pub fn restart_jack() -> bool {
    for svc in ["jnam-jack.service", "jack.service"] {
        if let Ok(s) = Command::new("systemctl")
            .args(["is-active", "--quiet", svc])
            .status()
        {
            if s.success() {
                let _ = Command::new("sudo")
                    .args(["systemctl", "restart", svc])
                    .status();
                restart_service();
                return true;
            }
        }
    }
    let status = Command::new("sudo")
        .args(["systemctl", "restart", "jack.service"])
        .status();
    if status.map(|s| s.success()).unwrap_or(false) {
        restart_service();
        true
    } else {
        false
    }
}
