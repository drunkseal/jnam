use crate::config::Config;
use crate::fifo::{send_fifo, FIFO_PATH};
use crate::models::is_cab_effective_enabled;
use crate::pedalboard::{apply_jack_routing_live, get_pedalboard};
use axum::extract::ws::{Message, WebSocket};
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command as TokioCommand;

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

pub async fn handle_tuner_socket(
    mut socket: WebSocket,
    cfg: Config,
    tuner: Arc<TunerManager>,
    output_level: f64,
) {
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
    let target_port = crate::audio::input_ports(&in_chan)
        .into_iter()
        .next()
        .unwrap_or_else(|| "system:capture_1".to_string());

    let Some(tuner_bin) = TunerManager::find_tuner_bin(&cfg.nam_dir) else {
        let _ = socket
            .send(Message::Text(
                "{\"active\":false,\"error\":\"jnam-tuner binary not found\"}".into(),
            ))
            .await;
        tuner.stop(&cfg, output_level);
        return;
    };

    let mut child = match TokioCommand::new(tuner_bin)
        .arg(&target_port)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            let msg = format!(
                "{{\"active\":false,\"error\":\"Failed to spawn tuner: {}\"}}",
                e.to_string().replace('"', "'")
            );
            let _ = socket.send(Message::Text(msg.into())).await;
            tuner.stop(&cfg, output_level);
            return;
        }
    };

    let Some(stdout) = child.stdout.take() else {
        let _ = child.start_kill();
        let _ = child.wait().await;
        tuner.stop(&cfg, output_level);
        return;
    };
    let mut lines = BufReader::new(stdout).lines();

    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(line)) => {
                    if socket.send(Message::Text(line.into())).await.is_err() {
                        break;
                    }
                }
                _ => break,
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | None => break,
                Some(Ok(Message::Ping(payload))) => {
                    if socket.send(Message::Pong(payload)).await.is_err() {
                        break;
                    }
                }
                Some(Err(_)) => break,
                _ => {}
            },
        }
    }

    let _ = child.start_kill();
    let _ = child.wait().await;
    tuner.stop(&cfg, output_level);
}
