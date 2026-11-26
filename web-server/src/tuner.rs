use crate::config::Config;
use crate::fifo::{send_fifo, FIFO_PATH};
use crate::models::is_cab_effective_enabled;
use crate::pedalboard::{apply_jack_routing_live, get_pedalboard};
use axum::response::sse::Event;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command as TokioCommand;
use tokio_stream::wrappers::LinesStream;
use tokio_stream::StreamExt;

pub struct TunerManager {
    pub active: Arc<AtomicBool>,
}

impl TunerManager {
    pub fn new() -> Self {
        Self {
            active: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    pub fn stop(&self, cfg: &Config, output_level: f64) {
        self.active.store(false, Ordering::SeqCst);
        let _ = StdCommand::new("pkill")
            .args(["-9", "-f", "jnam-tuner"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();

        let in_chan = crate::audio::get_input_channel(&cfg.in_chan_file);
        let out_chan = crate::audio::get_output_channel(&cfg.out_chan_file);
        let cab_on = is_cab_effective_enabled(&cfg.cab_mode_file, &cfg.current_model);
        let pb = get_pedalboard(&cfg.pedalboard_file);
        apply_jack_routing_live(
            &cfg.connections_xml,
            &in_chan,
            &out_chan,
            cab_on,
            &pb.slots,
            &cfg.plugins_cache_file,
        );

        send_fifo(FIFO_PATH, &format!("output_level = {}", output_level));
    }

    pub fn find_tuner_bin(nam_dir: &Path) -> Option<PathBuf> {
        let candidates = [
            Path::new("/usr/local/bin/jnam-tuner").to_path_buf(),
            Path::new("/opt/jnam/bin/jnam-tuner").to_path_buf(),
            nam_dir.join("bin").join("jnam-tuner"),
            nam_dir.join("..").join("bin").join("jnam-tuner"),
        ];
        candidates.iter().find(|p| p.exists()).cloned()
    }
}

pub async fn start_tuner_stream(
    cfg: Config,
    tuner: Arc<TunerManager>,
    output_level: f64,
) -> Result<impl tokio_stream::Stream<Item = Result<Event, std::convert::Infallible>>, String> {
    tuner.active.store(true, Ordering::SeqCst);

    // Mute playback during tuning
    for src in ["nam:output", "cab:out"] {
        for pb in ["system:playback_1", "system:playback_2"] {
            let _ = StdCommand::new("jack_disconnect")
                .args([src, pb])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
    send_fifo(FIFO_PATH, "output_level = -90.0");

    let in_chan = crate::audio::get_input_channel(&cfg.in_chan_file);
    let target_port = if in_chan == "1" {
        "system:capture_1"
    } else {
        "system:capture_2"
    };

    let tuner_bin = TunerManager::find_tuner_bin(&cfg.nam_dir)
        .ok_or_else(|| "jnam-tuner binary not found".to_string())?;

    let mut child = TokioCommand::new(tuner_bin)
        .arg(target_port)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to spawn tuner: {}", e))?;

    let stdout = child.stdout.take().ok_or("Failed to capture stdout")?;
    let reader = BufReader::new(stdout);
    let lines = LinesStream::new(reader.lines());

    let tuner_clone = tuner.clone();
    let cfg_clone = cfg.clone();

    // Stream lines and restore on termination
    struct CleanupOnDrop {
        tuner: Arc<TunerManager>,
        cfg: Config,
        output_level: f64,
        child: Option<tokio::process::Child>,
    }

    impl Drop for CleanupOnDrop {
        fn drop(&mut self) {
            if let Some(mut c) = self.child.take() {
                let _ = c.start_kill();
            }
            self.tuner.stop(&self.cfg, self.output_level);
        }
    }

    let cleanup = Arc::new(tokio::sync::Mutex::new(CleanupOnDrop {
        tuner: tuner_clone,
        cfg: cfg_clone,
        output_level,
        child: Some(child),
    }));

    let stream = lines.map(move |line_res| {
        let _keep_alive = cleanup.clone();
        match line_res {
            Ok(line) => Ok(Event::default().data(line)),
            Err(_) => Ok(Event::default().data("")),
        }
    });

    Ok(stream)
}
