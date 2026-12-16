use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

fn temp_path(path: &Path) -> std::path::PathBuf {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let suffix = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".{}.{}.{}.tmp", name, std::process::id(), suffix))
}

/// Write a file by writing to a temp file in the same folder and renaming it.
/// Readers never see a half-written file.
pub fn write_atomic(path: &Path, content: &str) -> bool {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = temp_path(path);
    let ok = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.flush()?;
        fs::rename(&tmp, path)?;
        Ok(())
    })()
    .is_ok();
    if !ok {
        let _ = fs::remove_file(&tmp);
    }
    ok
}

/// Write bytes to a temp file in the same folder and rename it into place.
pub fn write_bytes_atomic(path: &Path, data: &[u8]) -> bool {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = temp_path(path);
    let ok = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.flush()?;
        fs::rename(&tmp, path)?;
        Ok(())
    })()
    .is_ok();
    if !ok {
        let _ = fs::remove_file(&tmp);
    }
    ok
}

/// Replace a symlink in one step so the link never disappears.
pub fn replace_symlink(target: &Path, link: &Path) -> bool {
    if let Some(parent) = link.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = temp_path(link);
    let _ = fs::remove_file(&tmp);
    if std::os::unix::fs::symlink(target, &tmp).is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    if fs::rename(&tmp, link).is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    true
}
