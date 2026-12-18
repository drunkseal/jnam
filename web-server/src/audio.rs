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
    pub capture_channels: u32,
    pub playback_channels: u32,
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
    crate::fsutil::write_atomic(path, &format!("{}\n", dev.trim()));
}

fn parse_channel_number(val: &str) -> Option<u32> {
    val.trim()
        .parse::<u32>()
        .ok()
        .filter(|n| *n >= 1 && *n <= 64)
}

pub fn get_input_channel(path: &Path) -> String {
    if path.exists() {
        if let Ok(content) = fs::read_to_string(path) {
            let val = content.trim().to_lowercase();
            if val == "both" || parse_channel_number(&val).is_some() {
                return val;
            }
        }
    }
    "both".to_string()
}

pub fn set_input_channel(path: &Path, chan: &str) {
    let val = chan.trim().to_lowercase();
    if val == "both" || parse_channel_number(&val).is_some() {
        crate::fsutil::write_atomic(path, &format!("{}\n", val));
    }
}

pub fn get_output_channel(path: &Path) -> String {
    if path.exists() {
        if let Ok(content) = fs::read_to_string(path) {
            let val = content.trim().to_lowercase();
            if val == "stereo" || parse_channel_number(&val).is_some() {
                return val;
            }
        }
    }
    "stereo".to_string()
}

pub fn set_output_channel(path: &Path, chan: &str) {
    let val = chan.trim().to_lowercase();
    if val == "stereo" || parse_channel_number(&val).is_some() {
        crate::fsutil::write_atomic(path, &format!("{}\n", val));
    }
}

/// Clamp a channel selection to the channels the selected device provides.
pub fn normalize_input_channel(chan: &str, capture_channels: u32) -> String {
    let max = capture_channels.max(1);
    if chan == "both" {
        return if max >= 2 { "both".to_string() } else { "1".to_string() };
    }
    match parse_channel_number(chan) {
        Some(n) => n.min(max).to_string(),
        None => if max >= 2 { "both".to_string() } else { "1".to_string() },
    }
}

pub fn normalize_output_channel(chan: &str, playback_channels: u32) -> String {
    let max = playback_channels.max(1);
    if chan == "stereo" {
        return if max >= 2 { "stereo".to_string() } else { "1".to_string() };
    }
    match parse_channel_number(chan) {
        Some(n) => n.min(max).to_string(),
        None => if max >= 2 { "stereo".to_string() } else { "1".to_string() },
    }
}

/// JACK capture ports for an input channel selection.
pub fn input_ports(in_chan: &str) -> Vec<String> {
    if in_chan == "both" {
        return vec![
            "system:capture_1".to_string(),
            "system:capture_2".to_string(),
        ];
    }
    let n = parse_channel_number(in_chan).unwrap_or(1);
    vec![format!("system:capture_{}", n)]
}

/// JACK playback ports for an output channel selection.
/// "stereo" returns the first two playback ports; a number returns one port.
pub fn output_ports(out_chan: &str) -> Vec<String> {
    if out_chan == "stereo" {
        return vec![
            "system:playback_1".to_string(),
            "system:playback_2".to_string(),
        ];
    }
    let n = parse_channel_number(out_chan).unwrap_or(1);
    vec![format!("system:playback_{}", n)]
}

fn read_stream0_channels(index: u32) -> (u32, u32) {
    let path = format!("/proc/asound/card{}/stream0", index);
    let content = match fs::read_to_string(&path) {
        Ok(c) => c,
        Err(_) => return (0, 0),
    };
    let mut section = "";
    let mut capture = 0;
    let mut playback = 0;
    for line in content.lines() {
        let t = line.trim();
        if t == "Playback:" {
            section = "playback";
        } else if t == "Capture:" {
            section = "capture";
        } else if let Some(rest) = t.strip_prefix("Channels:") {
            if let Ok(n) = rest.trim().parse::<u32>() {
                if section == "playback" {
                    playback = playback.max(n);
                } else if section == "capture" {
                    capture = capture.max(n);
                }
            }
        }
    }
    (capture, playback)
}

fn jack_channel_counts() -> (u32, u32) {
    let output = match Command::new("jack_lsp").output() {
        Ok(o) if o.status.success() => o,
        _ => return (0, 0),
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut capture = 0;
    let mut playback = 0;
    for line in text.lines() {
        let p = line.trim();
        if let Some(n) = p.strip_prefix("system:capture_") {
            if let Ok(v) = n.parse::<u32>() {
                capture = capture.max(v);
            }
        } else if let Some(n) = p.strip_prefix("system:playback_") {
            if let Ok(v) = n.parse::<u32>() {
                playback = playback.max(v);
            }
        }
    }
    (capture, playback)
}

fn is_auto_card(card_id: &str, name: &str, desc: &str) -> bool {
    let hay = format!("{} {} {}", card_id, name, desc).to_lowercase();
    if hay.contains("codec") {
        return false;
    }
    hay.contains("usb") || hay.contains("scarlett") || hay.contains("audio")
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
    let (jack_capture, jack_playback) = jack_channel_counts();

    for cap in re.captures_iter(&content) {
        let idx: u32 = cap[1].parse().unwrap_or(0);
        let card_id = cap[2].trim().to_string();
        let name = cap[3].trim().to_string();
        let desc = cap[4].trim().to_string();
        let dev_hw = format!("hw:{}", idx);
        let is_active = cur_dev == dev_hw
            || (cur_dev == "auto" && is_auto_card(&card_id, &name, &desc));

        let (mut capture_channels, mut playback_channels) = read_stream0_channels(idx);
        if is_active {
            if capture_channels == 0 && jack_capture > 0 {
                capture_channels = jack_capture;
            }
            if playback_channels == 0 && jack_playback > 0 {
                playback_channels = jack_playback;
            }
        }
        if capture_channels == 0 {
            capture_channels = 2;
        }
        if playback_channels == 0 {
            playback_channels = 2;
        }

        cards.push(AlsaCard {
            index: idx,
            id: card_id,
            name,
            desc,
            hw: dev_hw,
            is_active,
            capture_channels,
            playback_channels,
        });
    }

    cards
}

pub fn selected_channel_caps(cards: &[AlsaCard]) -> (u32, u32) {
    cards
        .iter()
        .find(|c| c.is_active)
        .map(|c| (c.capture_channels, c.playback_channels))
        .unwrap_or((2, 2))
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
    crate::fsutil::write_atomic(buffer_file, &format!("{}\n", size));
    let status = Command::new("jack_bufsize")
        .arg(size.to_string())
        .status();
    match status {
        Ok(s) => s.success(),
        Err(_) => false,
    }
}
