use crate::pedalboard::Pedalboard;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn default_cab_mode() -> String {
    "auto".to_string()
}

fn empty_pedalboard() -> Pedalboard {
    Pedalboard { slots: Vec::new() }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PresetDsp {
    #[serde(default)]
    pub input_level: f64,
    #[serde(default)]
    pub output_level: f64,
    #[serde(default = "default_quality")]
    pub quality_scale: f64,
}

fn default_quality() -> f64 {
    1.0
}

impl Default for PresetDsp {
    fn default() -> Self {
        Self {
            input_level: 0.0,
            output_level: 0.0,
            quality_scale: 1.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Preset {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub ir: Option<String>,
    #[serde(default = "default_cab_mode")]
    pub cab_mode: String,
    #[serde(default = "empty_pedalboard")]
    pub pedalboard: Pedalboard,
    #[serde(default)]
    pub dsp: PresetDsp,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct PresetStore {
    #[serde(default)]
    pub presets: Vec<Preset>,
    #[serde(default)]
    pub active_id: Option<String>,
}

pub fn load_store(path: &Path) -> PresetStore {
    if let Ok(content) = fs::read_to_string(path) {
        if let Ok(store) = serde_json::from_str::<PresetStore>(&content) {
            return store;
        }
    }
    PresetStore::default()
}

pub fn save_store(path: &Path, store: &PresetStore) -> bool {
    match serde_json::to_string_pretty(store) {
        Ok(json) => crate::fsutil::write_atomic(path, &(json + "\n")),
        Err(_) => false,
    }
}

pub fn validate_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() > 60 {
        return None;
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return None;
    }
    Some(trimmed.to_string())
}

pub fn make_id(existing: &[Preset], name: &str) -> String {
    let mut base: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while base.contains("--") {
        base = base.replace("--", "-");
    }
    let base = base.trim_matches('-').to_string();
    let base = if base.is_empty() {
        "preset".to_string()
    } else {
        base.chars().take(32).collect()
    };
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() % 1_000_000)
        .unwrap_or(0);
    let mut id = format!("{}-{}", base, stamp);
    let mut n = 1;
    while existing.iter().any(|p| p.id == id) {
        id = format!("{}-{}-{}", base, stamp, n);
        n += 1;
    }
    id
}

/// Store a path relative to the NAM directory when possible.
pub fn path_to_rel(nam_dir: &Path, path: &Path) -> String {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let base = fs::canonicalize(nam_dir).unwrap_or_else(|_| nam_dir.to_path_buf());
    if let Ok(rel) = target.strip_prefix(&base) {
        return rel.to_string_lossy().replace('\\', "/");
    }
    target.to_string_lossy().to_string()
}

pub fn resolve_rel(nam_dir: &Path, rel: &str) -> PathBuf {
    let p = PathBuf::from(rel);
    if p.is_absolute() {
        p
    } else {
        nam_dir.join(p)
    }
}
