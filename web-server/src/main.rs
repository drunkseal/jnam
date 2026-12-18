mod audio;
mod config;
mod fifo;
mod fsutil;
mod meter;
mod metronome;
mod models;
mod modhost;
mod pedalboard;
mod plugins;
mod presets;
mod state;
mod tuner;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Json, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, Response};
use axum::routing::{get, post};
use axum::Router;
use config::Config;
use state::{restart_jack, restart_service_if_active, start_or_restart_service, stop_audio_stack, AppState};
use std::net::SocketAddr;
use std::sync::Arc;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::ServeDir;

#[tokio::main]
async fn main() {
    // Never let libjack start a temporary JACK server when the real server is not ready.
    unsafe {
        std::env::set_var("JACK_NO_START_SERVER", "1");
    }

    let port: u16 = std::env::args()
        .nth(1)
        .and_then(|p| p.parse().ok())
        .unwrap_or(80);

    let config = Config::new();
    println!("JNAM Rust Web Controller initializing with NAM_DIR={:?}", config.nam_dir);
    println!("Static directory: {:?}", config.static_dir);

    let state = Arc::new(AppState::new(config.clone()));
    meter::spawn_listener(state.meter_tx.clone());

    // Startup initialization (wait for JACK, restart pedals, apply routing and saved levels)
    let state_init = state.clone();
    std::thread::spawn(move || {
        recover_audio_stack(state_init, 0);
    });

    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    let api_router = Router::new()
        .route("/api/status", get(api_status))
        .route("/api/meter", get(api_meter_ws))
        .route("/api/models", get(api_models))
        .route("/api/irs", get(api_irs))
        .route("/api/devices", get(api_devices))
        .route("/api/fx", get(api_get_fx).post(api_set_fx))
        .route("/api/metronome", get(api_get_metronome).post(api_set_metronome))
        .route("/api/plugins", get(api_plugins))
        .route("/api/pedalboard", get(api_get_pedalboard))
        .route("/api/tuner/ws", get(api_tuner_ws))
        .route("/api/model", post(api_set_model))
        .route("/api/ir", post(api_set_ir))
        .route("/api/cab", post(api_set_cab))
        .route("/api/routing", post(api_set_routing))
        .route("/api/buffer", post(api_set_buffer))
        .route("/api/gain", post(api_set_gain))
        .route("/api/quality", post(api_set_quality))
        .route("/api/tuner/stop", post(api_tuner_stop))
        .route("/api/pedalboard/add", post(api_pedalboard_add))
        .route("/api/pedalboard/remove", post(api_pedalboard_remove))
        .route("/api/pedalboard/reorder", post(api_pedalboard_reorder))
        .route("/api/pedalboard/slot", post(api_pedalboard_slot))
        .route("/api/pedalboard/clear", post(api_pedalboard_clear))
        .route("/api/presets", get(api_presets))
        .route("/api/presets/save", post(api_preset_save))
        .route("/api/presets/activate", post(api_preset_activate))
        .route("/api/presets/rename", post(api_preset_rename))
        .route("/api/presets/delete", post(api_preset_delete))
        .route("/api/service", post(api_set_service))
        .route("/api/models/upload", post(api_model_upload))
        .route("/api/models/rename", post(api_model_rename))
        .route("/api/models/delete", post(api_model_delete))
        .route("/api/irs/upload", post(api_ir_upload))
        .route("/api/irs/rename", post(api_ir_rename))
        .route("/api/irs/delete", post(api_ir_delete))
        .route("/api/poweroff", post(api_poweroff))
        .layer(DefaultBodyLimit::max(256 * 1024 * 1024));

    let mut app = Router::new().merge(api_router);

    if config.static_dir.exists() {
        let serve_dir = ServeDir::new(&config.static_dir)
            .append_index_html_on_directories(true);
        app = app.fallback_service(serve_dir);
    } else {
        app = app.fallback(|| async {
            (
                StatusCode::NOT_FOUND,
                Html("<h1>404 Not Found - JNAM Web Controller</h1>"),
            )
        });
    }

    let app = app.layer(cors).with_state(state.clone());

    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    println!("JNAM Rust Web Controller running at http://{}/", addr);

    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();

    let state_shutdown = state.clone();
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(state_shutdown))
        .await
        .unwrap();
}

async fn shutdown_signal(state: Arc<AppState>) {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }

    println!("[server] Shutting down, stopping tuner, metronome, and pedals...");
    let out_level = state.dsp.lock().unwrap().output_level;
    state.tuner.stop(&state.config, out_level);
    state.metronome.stop();
}

// =========================================================================
// API Handlers
// =========================================================================

async fn api_status(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let status = state.get_full_status();
    Json(status)
}

async fn api_models(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let models = models::get_models(&state.config.models_dir);
    let cur_m = models::get_current_model(&state.config.current_model);
    let cur_m_str = cur_m.as_ref().map(|p| p.to_string_lossy().to_string());

    let mut list = Vec::new();
    for m in models {
        let meta = models::get_model_metadata(&m);
        let m_str = m.to_string_lossy().to_string();
        let fn_str = m.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
        let folder_str = m.parent().and_then(|p| p.file_name()).map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
        let gear_type = meta.get("gear_type").and_then(|v| v.as_str()).unwrap_or("unknown").to_string();
        let is_full_rig = gear_type == "amp_cab";
        let is_active = cur_m_str.as_ref() == Some(&m_str);

        list.push(serde_json::json!({
            "path": m_str,
            "filename": fn_str,
            "folder": folder_str,
            "gear_type": gear_type,
            "is_full_rig": is_full_rig,
            "is_active": is_active
        }));
    }

    Json(serde_json::json!({ "models": list }))
}

async fn api_irs(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let irs = models::get_irs(&state.config.irs_dir);
    let cur_ir = models::get_current_ir(&state.config.current_ir);
    let cur_ir_str = cur_ir.as_ref().map(|p| p.to_string_lossy().to_string());

    let mut list = Vec::new();
    for ir in irs {
        let ir_str = ir.to_string_lossy().to_string();
        let fn_str = ir.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
        let folder_str = ir.parent().and_then(|p| p.file_name()).map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
        let is_active = cur_ir_str.as_ref() == Some(&ir_str);

        list.push(serde_json::json!({
            "path": ir_str,
            "filename": fn_str,
            "folder": folder_str,
            "is_active": is_active
        }));
    }

    Json(serde_json::json!({ "irs": list }))
}

async fn api_devices(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let cur_dev = audio::get_audio_device(&state.config.audio_dev_file);
    let cards = audio::get_alsa_cards(&cur_dev);
    Json(serde_json::json!({
        "configured": cur_dev,
        "cards": cards
    }))
}

async fn api_get_fx(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(state.get_fx_state())
}

async fn api_set_fx(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let _guard = state.control.lock().unwrap();
    let slot = payload.get("slot").and_then(|s| s.as_str()).unwrap_or("");
    if slot != "drive" && slot != "delay" && slot != "reverb" {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "detail": "Invalid slot. Options: drive, delay, reverb" })),
        ));
    }

    let changed_enabled = payload.get("enabled").is_some();
    let mut params = serde_json::Map::new();

    if let Some(e) = payload.get("enabled") {
        params.insert("enabled".to_string(), e.clone());
    }
    for p in ["drive", "tone", "level", "time", "lfo", "dry_wet", "roomsize", "damp", "model"] {
        if let Some(v) = payload.get(p) {
            params.insert(p.to_string(), v.clone());
        }
    }

    let new_fx = state.update_fx_params(slot, &params);

    if changed_enabled {
        let in_chan = audio::get_input_channel(&state.config.in_chan_file);
        let out_chan = audio::get_output_channel(&state.config.out_chan_file);
        let cab_on = models::is_cab_effective_enabled(
            &state.config.cab_mode_file,
            &state.config.current_model,
        );
        let pb = pedalboard::get_pedalboard(&state.config.pedalboard_file);
        pedalboard::apply_jack_routing_live(
            &state.config.connections_xml,
            &in_chan,
            &out_chan,
            cab_on,
            &pb.slots,
            &state.config.plugins_cache_file,
        );
    }

    Ok(Json(serde_json::json!({
        "success": true,
        "fx": new_fx
    })))
}

async fn api_get_metronome(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let m = state.metronome_state.lock().unwrap().clone();
    Json(serde_json::to_value(m).unwrap())
}

async fn api_set_metronome(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let mut m = state.metronome_state.lock().unwrap();
    if let Some(en) = payload.get("enabled").and_then(|v| v.as_bool()) {
        m.enabled = en;
    }
    if let Some(bpm) = payload.get("bpm").and_then(|v| v.as_f64()) {
        m.bpm = bpm;
    }
    if let Some(beats) = payload.get("beats").and_then(|v| v.as_u64()) {
        m.beats = beats as u32;
    }
    if let Some(sub) = payload.get("subdiv").and_then(|v| v.as_u64()) {
        m.subdiv = sub as u32;
    }
    if let Some(vol) = payload.get("volume").and_then(|v| v.as_f64()) {
        m.volume = vol;
    }
    if let Some(snd) = payload.get("sound").and_then(|v| v.as_u64()) {
        m.sound = snd as u32;
    }
    if let Some(hw) = payload.get("hw_enabled").and_then(|v| v.as_bool()) {
        m.hw_enabled = hw;
    }

    let final_m = m.clone();
    drop(m);
    state.metronome.update(&state.config.nam_dir, &final_m);
    state.save_metronome_state(&final_m);
    Json(serde_json::json!({
        "success": true,
        "metronome": final_m
    }))
}

async fn api_plugins(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let cat = plugins::get_plugins_catalog(&state.config.plugins_cache_file);
    Json(serde_json::to_value(cat).unwrap())
}

async fn api_meter_ws(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
) -> Response {
    ws.on_upgrade(move |socket| meter_socket(socket, state))
}

async fn meter_socket(mut socket: WebSocket, state: Arc<AppState>) {
    let mut rx = state.meter_tx.subscribe();
    if socket
        .send(Message::Text(meter::silent_frame().into()))
        .await
        .is_err()
    {
        return;
    }
    loop {
        tokio::select! {
            result = rx.recv() => match result {
                Ok(text) => {
                    if socket.send(Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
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
}

async fn api_get_pedalboard(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let _guard = state.control.lock().unwrap();
    if state::is_process_running("jackd") {
        state
            .pedalboard
            .sync_all_pedals(&state.config.pedalboard_file);
    }
    let pb = pedalboard::get_pedalboard(&state.config.pedalboard_file);
    Json(serde_json::to_value(pb).unwrap())
}

async fn api_tuner_ws(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
) -> Response {
    let out_level = state.dsp.lock().unwrap().output_level;
    let cfg = state.config.clone();
    let tuner = state.tuner.clone();
    ws.on_upgrade(move |socket| tuner::handle_tuner_socket(socket, cfg, tuner, out_level))
}

async fn api_tuner_stop(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let out_level = state.dsp.lock().unwrap().output_level;
    state.tuner.stop(&state.config, out_level);
    Json(serde_json::json!({
        "success": true,
        "active": false
    }))
}

async fn api_set_model(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let _guard = state.control.lock().unwrap();
    let mut target = payload
        .get("path")
        .and_then(|p| p.as_str())
        .map(std::path::PathBuf::from);

    if target.is_none() {
        if let Some(name) = payload.get("name").and_then(|n| n.as_str()) {
            let name_lower = name.to_lowercase();
            for m in models::get_models(&state.config.models_dir) {
                if m.to_string_lossy().to_lowercase().contains(&name_lower) {
                    target = Some(m);
                    break;
                }
            }
        }
    }

    if let Some(p) = target {
        if p.exists() {
            models::set_model_symlink(&state.config.current_model, &p);
            if state::is_process_running("jnam-nam") {
                if request_nam_model(&state.config, &p, 30000) {
                    state::apply_dsp_state(&state);
                } else {
                    eprintln!("[jnam] Timed out waiting for NAM model switch");
                }
            } else if state::is_process_running("jalv") {
                let pid_file = state.config.nam_dir.join("nam.pid");
                let old_pid = std::fs::read_to_string(&pid_file)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                let sent = !old_pid.is_empty()
                    && fifo::send_fifo(fifo::RIG_CONTROL_FIFO, "restart-nam");
                if sent {
                    if wait_for_new_nam(&state.config, &old_pid, 30000) {
                        let in_chan = audio::get_input_channel(&state.config.in_chan_file);
                        let out_chan = audio::get_output_channel(&state.config.out_chan_file);
                        let cab_on = models::is_cab_effective_enabled(
                            &state.config.cab_mode_file,
                            &state.config.current_model,
                        );
                        let pb = pedalboard::get_pedalboard(&state.config.pedalboard_file);
                        pedalboard::apply_jack_routing_when_ready(
                            &state.config.connections_xml,
                            &in_chan,
                            &out_chan,
                            cab_on,
                            &pb.slots,
                            &state.config.plugins_cache_file,
                            5000,
                        );
                        state::apply_dsp_state(&state);
                    } else {
                        eprintln!("[jnam] Timed out waiting for the restarted NAM process");
                    }
                } else if state::is_rig_service_active() {
                    // Older rig script without the control FIFO or pid file.
                    restart_service_if_active();
                    spawn_audio_recover(state.clone(), 1200);
                }
            }
            return Ok(Json(serde_json::json!({
                "success": true,
                "model": p.to_string_lossy()
            })));
        }
    }

    Err((
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "detail": "Model not found" })),
    ))
}

async fn api_set_ir(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let _guard = state.control.lock().unwrap();
    let mut target = payload
        .get("path")
        .and_then(|p| p.as_str())
        .map(std::path::PathBuf::from);

    if target.is_none() {
        if let Some(name) = payload.get("name").and_then(|n| n.as_str()) {
            let name_lower = name.to_lowercase();
            for ir in models::get_irs(&state.config.irs_dir) {
                if ir.to_string_lossy().to_lowercase().contains(&name_lower) {
                    target = Some(ir);
                    break;
                }
            }
        }
    }

    if let Some(p) = target {
        if p.exists() {
            models::set_ir_symlink_and_conf(
                &state.config.current_ir,
                &state.config.cab_conf,
                &p,
            );
            if state::is_rig_service_active() {
                restart_service_if_active();
                spawn_audio_recover(state.clone(), 1200);
            }
            return Ok(Json(serde_json::json!({
                "success": true,
                "ir": p.to_string_lossy()
            })));
        }
    }

    Err((
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "detail": "IR not found" })),
    ))
}

async fn api_set_cab(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let _guard = state.control.lock().unwrap();
    let mut mode = payload
        .get("mode")
        .and_then(|m| m.as_str())
        .unwrap_or("auto")
        .to_lowercase();

    if mode == "bypass" {
        mode = "off".to_string();
    }

    if mode == "auto" || mode == "on" || mode == "off" {
        models::set_cab_mode(&state.config.cab_mode_file, &mode);
        if state::is_rig_service_active() {
            restart_service_if_active();
            spawn_audio_recover(state.clone(), 1200);
        }
        let eff = models::is_cab_effective_enabled(
            &state.config.cab_mode_file,
            &state.config.current_model,
        );
        return Ok(Json(serde_json::json!({
            "success": true,
            "mode": mode,
            "effective_active": eff
        })));
    }

    Err((
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "detail": "Invalid mode" })),
    ))
}

async fn api_set_routing(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let _guard = state.control.lock().unwrap();
    let mut changed_device = false;

    if let Some(dev) = payload.get("device").and_then(|d| d.as_str()) {
        audio::set_audio_device(&state.config.audio_dev_file, dev);
        changed_device = true;
    }

    if let Some(in_c) = payload.get("input_channel").and_then(|c| c.as_str()) {
        audio::set_input_channel(&state.config.in_chan_file, in_c);
    }

    if let Some(out_c) = payload.get("output_channel").and_then(|c| c.as_str()) {
        audio::set_output_channel(&state.config.out_chan_file, out_c);
    }

    // Keep the channel selection valid for the capabilities of the selected device.
    let cur_dev = audio::get_audio_device(&state.config.audio_dev_file);
    let cards = audio::get_alsa_cards(&cur_dev);
    let (cap_channels, play_channels) = audio::selected_channel_caps(&cards);
    let cur_in = audio::get_input_channel(&state.config.in_chan_file);
    let norm_in = audio::normalize_input_channel(&cur_in, cap_channels);
    if norm_in != cur_in {
        audio::set_input_channel(&state.config.in_chan_file, &norm_in);
    }
    let cur_out = audio::get_output_channel(&state.config.out_chan_file);
    let norm_out = audio::normalize_output_channel(&cur_out, play_channels);
    if norm_out != cur_out {
        audio::set_output_channel(&state.config.out_chan_file, &norm_out);
    }

    if changed_device {
        if state::is_jack_service_active() {
            let rig_active = state::is_rig_service_active();
            restart_jack();
            if rig_active {
                spawn_audio_recover(state.clone(), 1500);
            }
        }
    } else {
        let in_chan = audio::get_input_channel(&state.config.in_chan_file);
        let out_chan = audio::get_output_channel(&state.config.out_chan_file);
        let cab_on = models::is_cab_effective_enabled(
            &state.config.cab_mode_file,
            &state.config.current_model,
        );
        let pb = pedalboard::get_pedalboard(&state.config.pedalboard_file);
        pedalboard::apply_jack_routing_live(
            &state.config.connections_xml,
            &in_chan,
            &out_chan,
            cab_on,
            &pb.slots,
            &state.config.plugins_cache_file,
        );
    }

    Json(serde_json::json!({
        "success": true,
        "input_channel": audio::get_input_channel(&state.config.in_chan_file),
        "output_channel": audio::get_output_channel(&state.config.out_chan_file),
        "device": audio::get_audio_device(&state.config.audio_dev_file)
    }))
}

async fn api_set_buffer(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let _guard = state.control.lock().unwrap();
    let buf_opt = payload
        .get("buffer_size")
        .and_then(|b| b.as_u64())
        .map(|v| v as u32);

    if let Some(size) = buf_opt {
        if [64, 128, 256, 512, 1024].contains(&size) {
            let applied = audio::set_buffer_size(&state.config.buffer_file, size);
            let hw_p = audio::get_hardware_audio_params(&state.config.buffer_file);
            return Ok(Json(serde_json::json!({
                "success": true,
                "applied_live": applied,
                "buffer_size": hw_p.buffer_size,
                "sample_rate": hw_p.sample_rate,
                "latency_ms": hw_p.latency_ms
            })));
        }
    }

    Err((
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({
            "detail": "Invalid buffer size. Options: 64, 128, 256, 512, 1024"
        })),
    ))
}

async fn api_set_gain(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let ch = payload
        .get("channel")
        .and_then(|c| c.as_str())
        .unwrap_or("in")
        .to_lowercase();
    let val = payload
        .get("value")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);

    let sym = if ch.contains("in") {
        let mut d = state.dsp.lock().unwrap();
        d.input_level = val;
        "input_level"
    } else {
        let mut d = state.dsp.lock().unwrap();
        d.output_level = val;
        "output_level"
    };
    state.save_dsp_state();

    let ok = fifo::send_fifo(fifo::FIFO_PATH, &format!("{} = {}", sym, val));
    Json(serde_json::json!({
        "success": ok,
        "parameter": sym,
        "value": val
    }))
}

async fn api_set_quality(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let raw = payload
        .get("value")
        .and_then(|v| v.as_f64())
        .unwrap_or(1.0);
    let val = raw.clamp(0.0, 1.0);

    {
        let mut d = state.dsp.lock().unwrap();
        d.quality_scale = val;
    }
    state.save_dsp_state();

    let ok = fifo::send_fifo(fifo::FIFO_PATH, &format!("quality_scale = {}", val));
    Json(serde_json::json!({
        "success": ok,
        "parameter": "quality_scale",
        "value": val
    }))
}

async fn api_pedalboard_add(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let _guard = state.control.lock().unwrap();
    let uri = payload
        .get("uri")
        .and_then(|u| u.as_str())
        .unwrap_or("");
    let pos = payload
        .get("position")
        .and_then(|p| p.as_str())
        .unwrap_or("post");

    if uri.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "detail": "Missing plugin uri" })),
        ));
    }

    let slot = state.pedalboard.add_pedal(
        uri,
        pos,
        &state.config.pedalboard_file,
        &state.config.plugins_cache_file,
    );

    let in_chan = audio::get_input_channel(&state.config.in_chan_file);
    let out_chan = audio::get_output_channel(&state.config.out_chan_file);
    let cab_on = models::is_cab_effective_enabled(
        &state.config.cab_mode_file,
        &state.config.current_model,
    );
    let pb = pedalboard::get_pedalboard(&state.config.pedalboard_file);
    pedalboard::apply_jack_routing_live(
        &state.config.connections_xml,
        &in_chan,
        &out_chan,
        cab_on,
        &pb.slots,
        &state.config.plugins_cache_file,
    );

    Ok(Json(serde_json::json!({
        "success": true,
        "slot": slot,
        "pedalboard": pb
    })))
}

async fn api_pedalboard_remove(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let _guard = state.control.lock().unwrap();
    let slot_id = payload
        .get("id")
        .and_then(|i| i.as_str())
        .unwrap_or("");
    let ok = state.pedalboard.remove_pedal(slot_id, &state.config.pedalboard_file);

    let in_chan = audio::get_input_channel(&state.config.in_chan_file);
    let out_chan = audio::get_output_channel(&state.config.out_chan_file);
    let cab_on = models::is_cab_effective_enabled(
        &state.config.cab_mode_file,
        &state.config.current_model,
    );
    let pb = pedalboard::get_pedalboard(&state.config.pedalboard_file);
    pedalboard::apply_jack_routing_live(
        &state.config.connections_xml,
        &in_chan,
        &out_chan,
        cab_on,
        &pb.slots,
        &state.config.plugins_cache_file,
    );

    Json(serde_json::json!({
        "success": ok,
        "pedalboard": pb
    }))
}

async fn api_pedalboard_reorder(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let _guard = state.control.lock().unwrap();
    let ids: Vec<String> = payload
        .get("ids")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();

    let new_pb = state.pedalboard.reorder_pedals(&ids, &state.config.pedalboard_file);

    let in_chan = audio::get_input_channel(&state.config.in_chan_file);
    let out_chan = audio::get_output_channel(&state.config.out_chan_file);
    let cab_on = models::is_cab_effective_enabled(
        &state.config.cab_mode_file,
        &state.config.current_model,
    );
    pedalboard::apply_jack_routing_live(
        &state.config.connections_xml,
        &in_chan,
        &out_chan,
        cab_on,
        &new_pb.slots,
        &state.config.plugins_cache_file,
    );

    Json(serde_json::json!({
        "success": true,
        "pedalboard": new_pb
    }))
}

async fn api_pedalboard_slot(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Json<serde_json::Value> {
    let _guard = state.control.lock().unwrap();
    let slot_id = payload
        .get("id")
        .and_then(|i| i.as_str())
        .unwrap_or("");
    let enabled = payload.get("enabled").and_then(|v| v.as_bool());
    let position = payload
        .get("position")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let params: Option<std::collections::HashMap<String, f64>> = payload
        .get("params")
        .and_then(|v| v.as_object())
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| v.as_f64().map(|val| (k.clone(), val)))
                .collect()
        });

    let target = state.pedalboard.update_pedal_slot(
        slot_id,
        enabled,
        position.clone(),
        params,
        &state.config.pedalboard_file,
    );

    if position.is_some() {
        let in_chan = audio::get_input_channel(&state.config.in_chan_file);
        let out_chan = audio::get_output_channel(&state.config.out_chan_file);
        let cab_on = models::is_cab_effective_enabled(
            &state.config.cab_mode_file,
            &state.config.current_model,
        );
        let pb = pedalboard::get_pedalboard(&state.config.pedalboard_file);
        pedalboard::apply_jack_routing_live(
            &state.config.connections_xml,
            &in_chan,
            &out_chan,
            cab_on,
            &pb.slots,
            &state.config.plugins_cache_file,
        );
    }

    let pb = pedalboard::get_pedalboard(&state.config.pedalboard_file);
    Json(serde_json::json!({
        "success": target.is_some(),
        "slot": target,
        "pedalboard": pb
    }))
}

async fn api_pedalboard_clear(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let _guard = state.control.lock().unwrap();
    state.pedalboard.stop_all_pedals();
    let empty_pb = pedalboard::Pedalboard { slots: Vec::new() };
    pedalboard::save_pedalboard(&state.config.pedalboard_file, &empty_pb);

    let in_chan = audio::get_input_channel(&state.config.in_chan_file);
    let out_chan = audio::get_output_channel(&state.config.out_chan_file);
    let cab_on = models::is_cab_effective_enabled(
        &state.config.cab_mode_file,
        &state.config.current_model,
    );
    pedalboard::apply_jack_routing_live(
        &state.config.connections_xml,
        &in_chan,
        &out_chan,
        cab_on,
        &empty_pb.slots,
        &state.config.plugins_cache_file,
    );

    Json(serde_json::json!({
        "success": true,
        "pedalboard": empty_pb
    }))
}

async fn api_presets(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let store = presets::load_store(&state.config.presets_file);
    Json(serde_json::json!({
        "presets": store.presets,
        "active_id": store.active_id
    }))
}

async fn api_preset_save(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let _guard = state.control.lock().unwrap();
    let raw_name = payload.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let name = presets::validate_name(raw_name)
        .ok_or_else(|| bad_request("Preset name is required (max 60 characters)"))?;
    let id_opt = payload
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());

    let mut store = presets::load_store(&state.config.presets_file);
    if id_opt.is_some() && !store.presets.iter().any(|p| Some(p.id.as_str()) == id_opt) {
        return Err(bad_request("Preset not found"));
    }
    if store
        .presets
        .iter()
        .any(|p| Some(p.id.as_str()) != id_opt && p.name.eq_ignore_ascii_case(&name))
    {
        return Err(bad_request("A preset with this name already exists"));
    }

    let model_path = models::get_current_model(&state.config.current_model)
        .ok_or_else(|| bad_request("Select an amp model before saving a preset"))?;
    let model_rel = presets::path_to_rel(&state.config.nam_dir, &model_path);
    let ir_rel = models::get_current_ir(&state.config.current_ir)
        .map(|p| presets::path_to_rel(&state.config.nam_dir, &p));
    let mut cab_mode = models::get_cab_mode(&state.config.cab_mode_file);
    if cab_mode == "bypass" {
        cab_mode = "off".to_string();
    }
    if cab_mode != "auto" && cab_mode != "on" && cab_mode != "off" {
        cab_mode = "auto".to_string();
    }
    let mut pb = pedalboard::get_pedalboard(&state.config.pedalboard_file);
    pedalboard::prepare_pedalboard(&mut pb);
    let dsp_state = state.dsp.lock().unwrap().clone();
    let preset_dsp = presets::PresetDsp {
        input_level: dsp_state.input_level,
        output_level: dsp_state.output_level,
        quality_scale: dsp_state.quality_scale,
    };

    let saved = if let Some(id) = id_opt {
        let preset = store
            .presets
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| bad_request("Preset not found"))?;
        preset.name = name;
        preset.model = Some(model_rel);
        preset.ir = ir_rel;
        preset.cab_mode = cab_mode;
        preset.pedalboard = pb;
        preset.dsp = preset_dsp;
        store.active_id = Some(preset.id.clone());
        preset.clone()
    } else {
        let id = presets::make_id(&store.presets, &name);
        let preset = presets::Preset {
            id: id.clone(),
            name,
            model: Some(model_rel),
            ir: ir_rel,
            cab_mode,
            pedalboard: pb,
            dsp: preset_dsp,
        };
        store.presets.push(preset.clone());
        store.active_id = Some(id);
        preset
    };
    presets::save_store(&state.config.presets_file, &store);

    Ok(Json(serde_json::json!({
        "success": true,
        "preset": saved,
        "presets": store.presets,
        "active_id": store.active_id
    })))
}

async fn api_preset_activate(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let _guard = state.control.lock().unwrap();
    let id = payload.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let mut store = presets::load_store(&state.config.presets_file);
    let preset = store
        .presets
        .iter()
        .find(|p| p.id == id)
        .cloned()
        .ok_or_else(|| bad_request("Preset not found"))?;

    let model_rel = preset
        .model
        .as_deref()
        .ok_or_else(|| bad_request("Preset has no amp model"))?;
    let model_path = presets::resolve_rel(&state.config.nam_dir, model_rel);
    if !model_path.is_file() {
        return Err(bad_request("Preset amp model file is missing"));
    }
    let target_model = std::fs::canonicalize(&model_path).unwrap_or(model_path);

    let target_ir = match preset.ir.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(rel) => {
            let p = presets::resolve_rel(&state.config.nam_dir, rel);
            if !p.is_file() {
                return Err(bad_request("Preset cabinet IR file is missing"));
            }
            Some(std::fs::canonicalize(&p).unwrap_or(p))
        }
        None => None,
    };

    let old_pb = pedalboard::get_pedalboard(&state.config.pedalboard_file);
    let old_pb_json = serde_json::to_string(&old_pb).unwrap_or_default();
    let old_cab_mode = models::get_cab_mode(&state.config.cab_mode_file);

    let cur_model = models::get_current_model(&state.config.current_model);
    let model_changed = cur_model.as_ref() != Some(&target_model);
    let cur_ir = models::get_current_ir(&state.config.current_ir);
    let ir_changed = match (&target_ir, &cur_ir) {
        (Some(t), Some(c)) => t != c,
        (Some(_), None) => true,
        (None, _) => state.config.current_ir.exists() || state.config.current_ir.is_symlink(),
    };

    let mut cab_mode = preset.cab_mode.to_lowercase();
    if cab_mode == "bypass" {
        cab_mode = "off".to_string();
    }
    if cab_mode != "auto" && cab_mode != "on" && cab_mode != "off" {
        cab_mode = "auto".to_string();
    }
    models::set_cab_mode(&state.config.cab_mode_file, &cab_mode);

    {
        let mut d = state.dsp.lock().unwrap();
        d.input_level = preset.dsp.input_level.clamp(-24.0, 24.0);
        d.output_level = preset.dsp.output_level.clamp(-24.0, 24.0);
        d.quality_scale = preset.dsp.quality_scale.clamp(0.0, 1.0);
    }
    state.save_dsp_state();

    if model_changed && !models::set_model_symlink(&state.config.current_model, &target_model) {
        return Err(bad_request("Cannot select the preset amp model"));
    }
    if ir_changed {
        match &target_ir {
            Some(ir_path) => {
                if !models::set_ir_symlink_and_conf(
                    &state.config.current_ir,
                    &state.config.cab_conf,
                    ir_path,
                ) {
                    return Err(bad_request("Cannot select the preset cabinet IR"));
                }
            }
            None => {
                let _ = std::fs::remove_file(&state.config.current_ir);
            }
        }
    }

    let mut pb = preset.pedalboard.clone();
    pedalboard::prepare_pedalboard(&mut pb);
    let new_pb_json = serde_json::to_string(&pb).unwrap_or_default();
    let pedalboard_changed = old_pb_json != new_pb_json;
    let cab_mode_changed = old_cab_mode != cab_mode;
    pedalboard::save_pedalboard(&state.config.pedalboard_file, &pb);

    store.active_id = Some(preset.id.clone());
    presets::save_store(&state.config.presets_file, &store);

    // A different IR needs jconvolver to reload cab.conf. Restart the rig service,
    // which also reloads the saved model, pedals, and routing.
    if ir_changed {
        let mut restarting = false;
        if state::is_rig_service_active() {
            restart_service_if_active();
            spawn_audio_recover(state.clone(), 1200);
            restarting = true;
        }
        return Ok(Json(serde_json::json!({
            "success": true,
            "id": preset.id,
            "name": preset.name,
            "model": target_model.to_string_lossy(),
            "restarting": restarting
        })));
    }

    let nam_host_running = state::is_process_running("jnam-nam");
    let nam_running = nam_host_running || state::is_process_running("jalv");
    let mut restarting = false;

    if model_changed && nam_running {
        if nam_host_running {
            if !request_nam_model(&state.config, &target_model, 30000) {
                eprintln!("[jnam] Timed out waiting for NAM model switch");
            }
        } else {
            let pid_file = state.config.nam_dir.join("nam.pid");
            let old_pid = std::fs::read_to_string(&pid_file)
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            let sent = !old_pid.is_empty() && fifo::send_fifo(fifo::RIG_CONTROL_FIFO, "restart-nam");
            if sent {
                if !wait_for_new_nam(&state.config, &old_pid, 30000) {
                    eprintln!("[jnam] Timed out waiting for the restarted NAM process");
                }
            } else if state::is_rig_service_active() {
                restart_service_if_active();
                spawn_audio_recover(state.clone(), 1200);
                restarting = true;
            }
        }
    }

    if !restarting && nam_running {
        let reload_pedals = !nam_host_running || pedalboard_changed;
        if reload_pedals {
            state.pedalboard.stop_all_pedals();
            state
                .pedalboard
                .sync_all_pedals(&state.config.pedalboard_file);
        }
        if !nam_host_running || reload_pedals || cab_mode_changed {
            let in_chan = audio::get_input_channel(&state.config.in_chan_file);
            let out_chan = audio::get_output_channel(&state.config.out_chan_file);
            let cab_on = models::is_cab_effective_enabled(
                &state.config.cab_mode_file,
                &state.config.current_model,
            );
            let pb_now = pedalboard::get_pedalboard(&state.config.pedalboard_file);
            pedalboard::apply_jack_routing_when_ready(
                &state.config.connections_xml,
                &in_chan,
                &out_chan,
                cab_on,
                &pb_now.slots,
                &state.config.plugins_cache_file,
                5000,
            );
        }
        state::apply_dsp_state(&state);
    }

    Ok(Json(serde_json::json!({
        "success": true,
        "id": preset.id,
        "name": preset.name,
        "model": target_model.to_string_lossy(),
        "restarting": restarting
    })))
}

async fn api_preset_rename(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let _guard = state.control.lock().unwrap();
    let id = payload.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let raw_name = payload.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let name = presets::validate_name(raw_name)
        .ok_or_else(|| bad_request("Preset name is required (max 60 characters)"))?;
    let mut store = presets::load_store(&state.config.presets_file);
    if store
        .presets
        .iter()
        .any(|p| p.id != id && p.name.eq_ignore_ascii_case(&name))
    {
        return Err(bad_request("A preset with this name already exists"));
    }
    let preset = store
        .presets
        .iter_mut()
        .find(|p| p.id == id)
        .ok_or_else(|| bad_request("Preset not found"))?;
    preset.name = name;
    presets::save_store(&state.config.presets_file, &store);
    Ok(Json(serde_json::json!({
        "success": true,
        "presets": store.presets,
        "active_id": store.active_id
    })))
}

async fn api_preset_delete(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let _guard = state.control.lock().unwrap();
    let id = payload.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let mut store = presets::load_store(&state.config.presets_file);
    let before = store.presets.len();
    store.presets.retain(|p| p.id != id);
    if store.presets.len() == before {
        return Err(bad_request("Preset not found"));
    }
    if store.active_id.as_deref() == Some(id) {
        store.active_id = None;
    }
    presets::save_store(&state.config.presets_file, &store);
    Ok(Json(serde_json::json!({
        "success": true,
        "presets": store.presets,
        "active_id": store.active_id
    })))
}

async fn api_set_service(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let action = payload
        .get("action")
        .and_then(|a| a.as_str())
        .unwrap_or("restart")
        .to_lowercase();

    if action == "restart" || action == "start" {
        let ok = start_or_restart_service();
        if ok {
            spawn_audio_recover(state.clone(), 1200);
        }
        return Ok(Json(serde_json::json!({
            "success": ok,
            "action": action
        })));
    }

    if action == "stop" {
        let out_level = state.dsp.lock().unwrap().output_level;
        state.tuner.stop(&state.config, out_level);
        state.metronome.stop();
        state.pedalboard.stop_all_pedals();
        let ok = stop_audio_stack();
        return Ok(Json(serde_json::json!({
            "success": ok,
            "action": action
        })));
    }

    Err((
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "detail": "Unsupported action" })),
    ))
}

async fn api_poweroff(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let out_level = state.dsp.lock().unwrap().output_level;
    state.tuner.stop(&state.config, out_level);
    state.metronome.stop();
    state.pedalboard.stop_all_pedals();

    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(600));
        if !state::poweroff_system() {
            eprintln!("[jnam] Poweroff command failed");
        }
    });

    Json(serde_json::json!({
        "success": true,
        "action": "poweroff"
    }))
}

// =========================================================================
// Model & IR library management
// =========================================================================

fn bad_request(detail: &str) -> (StatusCode, Json<serde_json::Value>) {
    (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "detail": detail })))
}

/// Check that a file or folder name is one plain path segment.
fn is_safe_segment(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.starts_with('.')
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
}

type ApiError = (StatusCode, Json<serde_json::Value>);

/// Resolve a path that must be a direct or nested file inside `base`.
fn resolve_inside(base: &std::path::Path, path_str: &str) -> Option<std::path::PathBuf> {
    let base_canon = std::fs::canonicalize(base).ok()?;
    let target = std::path::PathBuf::from(path_str);
    let target_canon = std::fs::canonicalize(&target).ok()?;
    if target_canon.is_file() && target_canon.starts_with(&base_canon) {
        Some(target_canon)
    } else {
        None
    }
}

/// Build the upload target path and check the extension.
fn upload_target(
    base: &std::path::Path,
    folder: &str,
    name: &str,
    ext: &str,
) -> Result<std::path::PathBuf, ApiError> {
    let folder = folder.trim();
    if !folder.is_empty() && !is_safe_segment(folder) {
        return Err(bad_request("Invalid folder name"));
    }
    let name = name.trim();
    if !is_safe_segment(name) {
        return Err(bad_request("Invalid file name"));
    }
    if !name.to_lowercase().ends_with(ext) {
        return Err(bad_request("Wrong file type"));
    }
    let dir = if folder.is_empty() {
        base.to_path_buf()
    } else {
        base.join(folder)
    };
    std::fs::create_dir_all(&dir)
        .map_err(|_| bad_request("Cannot create folder"))?;
    let target = dir.join(name);
    if target.exists() {
        return Err(bad_request("A file with this name already exists"));
    }
    Ok(target)
}

/// Rename a file in place. The new name must keep the same extension.
fn rename_target(
    path_str: &str,
    new_name: &str,
    ext: &str,
) -> Result<(std::path::PathBuf, std::path::PathBuf), ApiError> {
    let old = std::path::PathBuf::from(path_str);
    let parent = old
        .parent()
        .ok_or_else(|| bad_request("Invalid path"))?;
    let mut new_name = new_name.trim().to_string();
    if new_name.is_empty() {
        return Err(bad_request("Name is empty"));
    }
    if !new_name.to_lowercase().ends_with(ext) {
        new_name.push_str(ext);
    }
    if !is_safe_segment(&new_name) {
        return Err(bad_request("Invalid file name"));
    }
    let new_path = parent.join(&new_name);
    if new_path.exists() {
        return Err(bad_request("A file with this name already exists"));
    }
    Ok((old, new_path))
}

/// Return true if `link` is a symlink that points to `target`.
fn is_symlink_to(link: &std::path::Path, target: &std::path::Path) -> bool {
    let Ok(raw) = std::fs::read_link(link) else {
        return false;
    };
    let abs = if raw.is_absolute() {
        raw
    } else {
        link.parent().unwrap_or_else(|| std::path::Path::new("/")).join(raw)
    };
    if abs == target {
        return true;
    }
    std::fs::canonicalize(&abs).ok().as_deref() == Some(target)
}

fn remove_empty_parent(base: &std::path::Path, file: &std::path::Path) {
    if let Some(parent) = file.parent() {
        if parent != base && parent != std::fs::canonicalize(base).unwrap_or_default().as_path() {
            let _ = std::fs::remove_dir(parent);
        }
    }
}

async fn api_model_upload(
    State(state): State<Arc<AppState>>,
    Query(params): Query<std::collections::HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    let _guard = state.control.lock().unwrap();
    let name = params.get("name").map(|s| s.as_str()).unwrap_or("");
    let folder = params.get("folder").map(|s| s.as_str()).unwrap_or("");
    if body.is_empty() {
        return Err(bad_request("File is empty"));
    }
    let target = upload_target(&state.config.models_dir, folder, name, ".nam")?;
    if !fsutil::write_bytes_atomic(&target, &body) {
        return Err(bad_request("Cannot write file"));
    }
    Ok(Json(serde_json::json!({
        "success": true,
        "path": target.to_string_lossy()
    })))
}

async fn api_model_rename(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let _guard = state.control.lock().unwrap();
    let path_str = payload.get("path").and_then(|v| v.as_str()).unwrap_or("");
    let new_name = payload.get("new_name").and_then(|v| v.as_str()).unwrap_or("");
    let old = resolve_inside(&state.config.models_dir, path_str)
        .ok_or_else(|| bad_request("Model not found"))?;
    let was_active = is_symlink_to(&state.config.current_model, &old);
    let (_, new_path) = rename_target(&old.to_string_lossy(), new_name, ".nam")?;
    std::fs::rename(&old, &new_path).map_err(|_| bad_request("Rename failed"))?;
    if was_active {
        models::set_model_symlink(&state.config.current_model, &new_path);
    }
    Ok(Json(serde_json::json!({
        "success": true,
        "path": new_path.to_string_lossy()
    })))
}

async fn api_model_delete(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let _guard = state.control.lock().unwrap();
    let path_str = payload.get("path").and_then(|v| v.as_str()).unwrap_or("");
    let target = resolve_inside(&state.config.models_dir, path_str)
        .ok_or_else(|| bad_request("Model not found"))?;
    if models::get_current_model(&state.config.current_model).as_ref() == Some(&target)
        || is_symlink_to(&state.config.current_model, &target)
    {
        return Err(bad_request(
            "Cannot remove the active model. Select another model first.",
        ));
    }
    std::fs::remove_file(&target).map_err(|_| bad_request("Remove failed"))?;
    remove_empty_parent(&state.config.models_dir, &target);
    Ok(Json(serde_json::json!({ "success": true })))
}

async fn api_ir_upload(
    State(state): State<Arc<AppState>>,
    Query(params): Query<std::collections::HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    let _guard = state.control.lock().unwrap();
    let name = params.get("name").map(|s| s.as_str()).unwrap_or("");
    let folder = params.get("folder").map(|s| s.as_str()).unwrap_or("");
    if body.is_empty() {
        return Err(bad_request("File is empty"));
    }
    let target = upload_target(&state.config.irs_dir, folder, name, ".wav")?;
    if !fsutil::write_bytes_atomic(&target, &body) {
        return Err(bad_request("Cannot write file"));
    }
    Ok(Json(serde_json::json!({
        "success": true,
        "path": target.to_string_lossy()
    })))
}

async fn api_ir_rename(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let _guard = state.control.lock().unwrap();
    let path_str = payload.get("path").and_then(|v| v.as_str()).unwrap_or("");
    let new_name = payload.get("new_name").and_then(|v| v.as_str()).unwrap_or("");
    let old = resolve_inside(&state.config.irs_dir, path_str)
        .ok_or_else(|| bad_request("IR not found"))?;
    let was_active = is_symlink_to(&state.config.current_ir, &old);
    let (_, new_path) = rename_target(&old.to_string_lossy(), new_name, ".wav")?;
    std::fs::rename(&old, &new_path).map_err(|_| bad_request("Rename failed"))?;
    if was_active {
        models::set_ir_symlink_and_conf(
            &state.config.current_ir,
            &state.config.cab_conf,
            &new_path,
        );
    }
    Ok(Json(serde_json::json!({
        "success": true,
        "path": new_path.to_string_lossy()
    })))
}

async fn api_ir_delete(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let _guard = state.control.lock().unwrap();
    let path_str = payload.get("path").and_then(|v| v.as_str()).unwrap_or("");
    let target = resolve_inside(&state.config.irs_dir, path_str)
        .ok_or_else(|| bad_request("IR not found"))?;
    let is_active = models::get_current_ir(&state.config.current_ir).as_ref() == Some(&target)
        || is_symlink_to(&state.config.current_ir, &target);
    if is_active {
        let cab_on = models::is_cab_effective_enabled(
            &state.config.cab_mode_file,
            &state.config.current_model,
        );
        if cab_on {
            return Err(bad_request(
                "Cabinet is active. Bypass the cabinet or select another IR first.",
            ));
        }
        // Cab is bypassed, so the active IR is not used. Clear the selection.
        let _ = std::fs::remove_file(&state.config.current_ir);
    }
    std::fs::remove_file(&target).map_err(|_| bad_request("Remove failed"))?;
    remove_empty_parent(&state.config.irs_dir, &target);
    Ok(Json(serde_json::json!({ "success": true })))
}

fn nam_ports_ready() -> bool {
    let jack_ok = std::process::Command::new("jack_wait")
        .arg("-c")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !jack_ok {
        return false;
    }
    if let Ok(out) = std::process::Command::new("jack_lsp").output() {
        let text = String::from_utf8_lossy(&out.stdout);
        let has_in = text.lines().any(|l| l.trim() == "nam:input");
        let has_out = text.lines().any(|l| l.trim() == "nam:output");
        return has_in && has_out;
    }
    false
}

/// Wait until the rig script started a new NAM process and its JACK ports are ready.
fn wait_for_new_nam(cfg: &config::Config, old_pid: &str, timeout_ms: u64) -> bool {
    let pid_file = cfg.nam_dir.join("nam.pid");
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        let new_pid = std::fs::read_to_string(&pid_file)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if !new_pid.is_empty() && new_pid != old_pid && nam_ports_ready() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Wait until the custom NAM host reports the requested model as active.
fn wait_for_nam_model(cfg: &config::Config, target: &std::path::Path, timeout_ms: u64) -> bool {
    let canon = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    let target_s = canon.to_string_lossy().to_string();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        if let Ok(status) = std::fs::read_to_string(&cfg.nam_status_file) {
            if status.trim() == target_s {
                return true;
            }
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Ask the running NAM host to switch models without restarting its process.
fn request_nam_model(cfg: &config::Config, target: &std::path::Path, timeout_ms: u64) -> bool {
    let canon = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    let target_s = canon.to_string_lossy().to_string();
    if !fifo::send_fifo(fifo::FIFO_PATH, &format!("model {}", target_s)) {
        eprintln!("[jnam] Could not send model switch command to NAM host");
        return false;
    }
    if wait_for_nam_model(cfg, &canon, timeout_ms) {
        return true;
    }
    eprintln!("[jnam] Timed out waiting for NAM host to load model");
    false
}

/// Wait until JACK and the NAM plugin ports are available after a service restart.
fn wait_for_nam(timeout_ms: u64) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        let jack_ok = std::process::Command::new("jack_wait")
            .arg("-c")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if jack_ok {
            if let Ok(out) = std::process::Command::new("jack_lsp").output() {
                let text = String::from_utf8_lossy(&out.stdout);
                if text.lines().any(|l| l.trim() == "nam:input") {
                    return true;
                }
            }
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// Bring the audio graph back to the state saved on disk.
fn recover_audio_stack(state: Arc<AppState>, delay_ms: u64) {
    if delay_ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(delay_ms));
    }
    // The web UI can run alone. Do not wait or start pedals when the audio stack is stopped.
    if !state::is_jack_service_active() && !state::is_process_running("jackd") {
        return;
    }
    if !wait_for_nam(30000) {
        return;
    }

    state
        .pedalboard
        .sync_all_pedals(&state.config.pedalboard_file);
    let in_chan = audio::get_input_channel(&state.config.in_chan_file);
    let out_chan = audio::get_output_channel(&state.config.out_chan_file);
    let cab_on = models::is_cab_effective_enabled(
        &state.config.cab_mode_file,
        &state.config.current_model,
    );
    let pb = pedalboard::get_pedalboard(&state.config.pedalboard_file);
    pedalboard::apply_jack_routing_when_ready(
        &state.config.connections_xml,
        &in_chan,
        &out_chan,
        cab_on,
        &pb.slots,
        &state.config.plugins_cache_file,
        8000,
    );
    state::apply_dsp_state(&state);

    let metro = state.metronome_state.lock().unwrap().clone();
    if metro.enabled && metro.hw_enabled {
        state.metronome.update(&state.config.nam_dir, &metro);
    }
}

fn spawn_audio_recover(state: Arc<AppState>, delay_ms: u64) {
    std::thread::spawn(move || {
        recover_audio_stack(state, delay_ms);
    });
}
