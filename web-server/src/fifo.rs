use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub const FIFO_PATH: &str = "/tmp/nam_control.fifo";
pub const DRIVE_FIFO: &str = "/tmp/nam_drive.fifo";
pub const DELAY_FIFO: &str = "/tmp/nam_delay.fifo";
pub const REVERB_FIFO: &str = "/tmp/nam_reverb.fifo";
pub const METRONOME_FIFO: &str = "/tmp/nam_metronome.fifo";
pub const RIG_CONTROL_FIFO: &str = "/tmp/jnam_rig_control.fifo";

pub fn send_fifo(path: &str, cmd: &str) -> bool {
    let p = Path::new(path);
    if !p.exists() {
        return false;
    }
    match OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(p)
    {
        Ok(mut f) => {
            let line = format!("{}\n", cmd);
            f.write_all(line.as_bytes()).is_ok()
        }
        Err(_) => false,
    }
}
