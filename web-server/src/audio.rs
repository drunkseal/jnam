use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::process::Command;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AlsaCard {
    pub index: u32,
    pub id: String,
    pub name: String,
    pub desc: String,
    pub hw: String,
    pub is_active: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AudioParams {
    pub sample_rate: u32,
    pub buffer_size: u32,
    pub periods: u32,
    pub latency_ms: f64,
}

pub fn get_audio_device(path: &Path) -> String {
    if path.exists() {
        if let Ok(content) = fs::read_to_string(path) {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    "auto".to_string()
}

pub fn set_audio_device(path: &Path, dev: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, format!("{}\n", dev.trim()));
}

pub fn get_input_channel(path: &Path) -> String {
    if path.exists() {
        if let Ok(content) = fs::read_to_string(path) {
            let val = content.trim().to_lowercase();
            if val == "both" || val == "1" || val == "2" {
                return val;
            }
        }
    }
    "both".to_string()
}

pub fn set_input_channel(path: &Path, chan: &str) {
    let val = chan.trim().to_lowercase();
    if val == "both" || val == "1" || val == "2" {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(path, format!("{}\n", val));
    }
}

pub fn get_output_channel(path: &Path) -> String {
    if path.exists() {
        if let Ok(content) = fs::read_to_string(path) {
            let val = content.trim().to_lowercase();
            if val == "stereo" || val == "1" || val == "2" {
                return val;
            }
        }
    }
    "stereo".to_string()
}

pub fn set_output_channel(path: &Path, chan: &str) {
    let val = chan.trim().to_lowercase();
    if val == "stereo" || val == "1" || val == "2" {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(path, format!("{}\n", val));
    }
}

pub fn get_alsa_cards(cur_dev: &str) -> Vec<AlsaCard> {
    let cards_file = Path::new("/proc/asound/cards");
    if !cards_file.exists() {
        return Vec::new();
    }
    let content = match fs::read_to_string(cards_file) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };

    let mut cards = Vec::new();
    let re = Regex::new(r"(?m)^\s*(\d+)\s+\[([^\]]+)\]:\s+([^\n]+)\n\s+([^\n]+)").unwrap();

    for cap in re.captures_iter(&content) {
        let idx: u32 = cap[1].parse().unwrap_or(0);
        let card_id = cap[2].trim().to_string();
        let name = cap[3].trim().to_string();
        let desc = cap[4].trim().to_string();
        let dev_hw = format!("hw:{}", idx);
        let is_active = cur_dev == dev_hw || (cur_dev == "auto" && card_id.contains("USB"));

        cards.push(AlsaCard {
            index: idx,
            id: card_id,
            name,
            desc,
            hw: dev_hw,
            is_active,
        });
    }

    cards
}

pub fn get_hardware_audio_params(buffer_file: &Path) -> AudioParams {
    let mut rate = 48000;
    let mut period_size: Option<u32> = None;
    let mut periods = 3;

    let re_rate = Regex::new(r"(?m)^rate:\s*(\d+)").unwrap();
    let re_period = Regex::new(r"(?m)^period_size:\s*(\d+)").unwrap();
    let re_buf = Regex::new(r"(?m)^buffer_size:\s*(\d+)").unwrap();

    // Check /proc/asound/card*/pcm0p/sub0/hw_params
    for entry in walkdir::WalkDir::new("/proc/asound")
        .max_depth(4)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        let path = entry.path();
        if path.ends_with("pcm0p/sub0/hw_params") {
            if let Ok(content) = fs::read_to_string(path) {
                if let Some(cap) = re_rate.captures(&content) {
                    if let Ok(r) = cap[1].parse() {
                        rate = r;
                    }
                }
                let mut cur_p = 0;
                if let Some(cap) = re_period.captures(&content) {
                    if let Ok(p) = cap[1].parse::<u32>() {
                        cur_p = p;
                        period_size = Some(p);
                    }
                }
                if let Some(cap) = re_buf.captures(&content) {
                    if let Ok(b) = cap[1].parse::<u32>() {
                        if cur_p > 0 {
                            periods = b / cur_p;
                        }
                    }
                }
                if period_size.is_some() {
                    break;
                }
            }
        }
    }

    if period_size.is_none() {
        if let Ok(output) = Command::new("jack_bufsize").output() {
            if output.status.success() {
                let out_str = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if let Ok(val) = out_str.parse::<u32>() {
                    period_size = Some(val);
                }
            }
        }
    }

    if period_size.is_none() && buffer_file.exists() {
        if let Ok(content) = fs::read_to_string(buffer_file) {
            if let Ok(val) = content.trim().parse::<u32>() {
                period_size = Some(val);
            }
        }
    }

    let final_period = period_size.unwrap_or(256);
    let latency_ms = ((final_period as f64 / rate as f64) * 1000.0 * 100.0).round() / 100.0;

    AudioParams {
        sample_rate: rate,
        buffer_size: final_period,
        periods,
        latency_ms,
    }
}

pub fn set_buffer_size(buffer_file: &Path, size: u32) -> bool {
    if let Some(parent) = buffer_file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(buffer_file, format!("{}\n", size));
    let status = Command::new("jack_bufsize")
        .arg(size.to_string())
        .status();
    match status {
        Ok(s) => s.success(),
        Err(_) => false,
    }
}
