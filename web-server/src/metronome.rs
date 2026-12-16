use crate::fifo::{send_fifo, METRONOME_FIFO};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::{Child, Command};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MetronomeState {
    pub enabled: bool,
    pub bpm: f64,
    pub beats: u32,
    pub subdiv: u32,
    pub volume: f64,
    pub sound: u32,
    pub hw_enabled: bool,
}

impl Default for MetronomeState {
    fn default() -> Self {
        Self {
            enabled: false,
            bpm: 120.0,
            beats: 4,
            subdiv: 1,
            volume: 0.8,
            sound: 0,
            hw_enabled: true,
        }
    }
}

pub struct MetronomeManager {
    process: Mutex<Option<Child>>,
}

impl MetronomeManager {
    pub fn new() -> Self {
        Self {
            process: Mutex::new(None),
        }
    }

    pub fn ensure_running(&self, nam_dir: &Path) -> bool {
        let mut guard = self.process.lock().unwrap();
        if let Some(ref mut child) = *guard {
            match child.try_wait() {
                Ok(None) => return true,
                _ => *guard = None,
            }
        }

        let candidates = [
            Path::new("/usr/local/bin/jnam-metronome").to_path_buf(),
            Path::new("/opt/jnam/bin/jnam-metronome").to_path_buf(),
            nam_dir.join("bin").join("jnam-metronome"),
            nam_dir.join("..").join("bin").join("jnam-metronome"),
        ];

        let bin = candidates.iter().find(|p| p.exists());
        if let Some(bin_path) = bin {
            let rt_allowed = unsafe {
                let mut lim = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                libc::getrlimit(libc::RLIMIT_RTPRIO, &mut lim) == 0 && lim.rlim_cur > 0
            };
            let use_wrap = rt_allowed
                && Path::new("/usr/bin/taskset").exists()
                && Path::new("/usr/bin/chrt").exists();
            let mut cmd = if use_wrap {
                let mut c = Command::new("/usr/bin/taskset");
                c.arg("-c")
                    .arg("0")
                    .arg("/usr/bin/chrt")
                    .arg("-f")
                    .arg("70")
                    .arg(bin_path);
                c
            } else {
                Command::new(bin_path)
            };
            match cmd
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                Ok(child) => {
                    *guard = Some(child);
                    thread::sleep(Duration::from_millis(80));
                    true
                }
                Err(e) => {
                    eprintln!("[metronome] Failed starting metronome: {}", e);
                    false
                }
            }
        } else {
            eprintln!("[metronome] Binary jnam-metronome not found");
            false
        }
    }

    pub fn send_command(&self, cmd: &str) -> bool {
        let p = Path::new(METRONOME_FIFO);
        if !p.exists() {
            unsafe {
                let c_path = std::ffi::CString::new(METRONOME_FIFO).unwrap();
                libc::mkfifo(c_path.as_ptr(), 0o666);
            }
        }
        send_fifo(METRONOME_FIFO, cmd)
    }

    pub fn update(&self, nam_dir: &Path, state: &MetronomeState) {
        if state.hw_enabled && state.enabled {
            self.ensure_running(nam_dir);
            self.send_command(&format!("BPM {:.1}", state.bpm));
            self.send_command(&format!("BEATS {}", state.beats));
            self.send_command(&format!("SUBDIV {}", state.subdiv));
            self.send_command(&format!("VOL {:.2}", state.volume));
            self.send_command(&format!("SOUND {}", state.sound));
            self.send_command("START");
        } else {
            self.send_command("STOP");
        }
    }

    pub fn stop(&self) {
        self.send_command("STOP");
        self.send_command("QUIT");
        let mut guard = self.process.lock().unwrap();
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
