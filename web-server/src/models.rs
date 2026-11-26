use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[allow(dead_code)]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelItem {
    pub path: String,
    pub filename: String,
    pub folder: String,
    pub gear_type: String,
    pub is_full_rig: bool,
    pub is_active: bool,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IrItem {
    pub path: String,
    pub filename: String,
    pub folder: String,
    pub is_active: bool,
}

pub fn get_models(models_dir: &Path) -> Vec<PathBuf> {
    if !models_dir.exists() {
        return Vec::new();
    }
    let mut list = Vec::new();
    for entry in WalkDir::new(models_dir).into_iter().filter_map(|e| e.ok()) {
        let p = entry.path();
        if p.is_file() {
            if let Some(ext) = p.extension() {
                if ext == "nam" {
                    list.push(p.to_path_buf());
                }
            }
        }
    }
    list.sort();
    list
}

pub fn get_irs(irs_dir: &Path) -> Vec<PathBuf> {
    if !irs_dir.exists() {
        return Vec::new();
    }
    let mut list = Vec::new();
    for entry in WalkDir::new(irs_dir).into_iter().filter_map(|e| e.ok()) {
        let p = entry.path();
        if p.is_file() {
            if let Some(ext) = p.extension() {
                if ext == "wav" {
                    list.push(p.to_path_buf());
                }
            }
        }
    }
    list.sort();
    list
}

pub fn get_current_model(current_model: &Path) -> Option<PathBuf> {
    if current_model.is_symlink() || current_model.exists() {
        if let Ok(canon) = fs::canonicalize(current_model) {
            return Some(canon);
        }
    }
    None
}

pub fn get_current_ir(current_ir: &Path) -> Option<PathBuf> {
    if current_ir.is_symlink() || current_ir.exists() {
        if let Ok(canon) = fs::canonicalize(current_ir) {
            return Some(canon);
        }
    }
    None
}

pub fn get_model_metadata(model_path: &Path) -> serde_json::Value {
    if !model_path.exists() {
        return serde_json::json!({});
    }
    if let Ok(content) = fs::read_to_string(model_path) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
            if let Some(meta) = val.get("metadata") {
                return meta.clone();
            }
        }
    }
    serde_json::json!({})
}

pub fn get_cab_mode(cab_mode_file: &Path) -> String {
    if cab_mode_file.exists() {
        if let Ok(content) = fs::read_to_string(cab_mode_file) {
            let trimmed = content.trim().to_lowercase();
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
    }
    "auto".to_string()
}

pub fn set_cab_mode(cab_mode_file: &Path, mode: &str) {
    if let Some(parent) = cab_mode_file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(cab_mode_file, format!("{}\n", mode.trim().to_lowercase()));
}

pub fn is_cab_effective_enabled(cab_mode_file: &Path, current_model: &Path) -> bool {
    let mode = get_cab_mode(cab_mode_file);
    if mode == "on" {
        true
    } else if mode == "off" || mode == "bypass" {
        false
    } else {
        // "auto"
        if let Some(cur_m) = get_current_model(current_model) {
            let meta = get_model_metadata(&cur_m);
            meta.get("gear_type")
                .and_then(|g| g.as_str())
                .unwrap_or("")
                != "amp_cab"
        } else {
            true
        }
    }
}

pub fn set_model_symlink(current_model: &Path, target: &Path) -> bool {
    if !target.exists() {
        return false;
    }
    if current_model.is_symlink() || current_model.exists() {
        let _ = fs::remove_file(current_model);
    }
    if let Some(parent) = current_model.parent() {
        let _ = fs::create_dir_all(parent);
    }
    std::os::unix::fs::symlink(target, current_model).is_ok()
}

pub fn set_ir_symlink_and_conf(current_ir: &Path, cab_conf: &Path, target: &Path) -> bool {
    if !target.exists() {
        return false;
    }
    if current_ir.is_symlink() || current_ir.exists() {
        let _ = fs::remove_file(current_ir);
    }
    if let Some(parent) = current_ir.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if std::os::unix::fs::symlink(target, current_ir).is_err() {
        return false;
    }
    let cur_str = current_ir.to_string_lossy();
    let conf_content = format!(
        "/convolver/new 1 1 128 2048 1.0\n/input/name 1 in\n/output/name 1 out\n/impulse/read 1 1 1 0 0 0 1 \"{}\"\n",
        cur_str
    );
    let _ = fs::write(cab_conf, conf_content);
    true
}
