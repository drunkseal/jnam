mod audio;
mod config;
mod fifo;
mod metronome;
mod models;
mod pedalboard;
mod plugins;
mod state;
mod tuner;

use axum::extract::{Json, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::sse::{KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use config::Config;
use state::{restart_jack, restart_service, AppState};
use std::net::SocketAddr;
use std::sync::Arc;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::ServeDir;

#[tokio::main]
async fn main() {
    let port: u16 = std::env::args()
        .nth(1)
        .and_then(|p| p.parse().ok())
        .unwrap_or(8080);

    let config = Config::new();
    println!("JNAM Rust Web Controller initializing with NAM_DIR={:?}", config.nam_dir);
    println!("Static directory: {:?}", config.static_dir);

    let state = Arc::new(AppState::new(config.clone()));

    // Startup initialization
    let state_init = state.clone();
    tokio::task::spawn_blocking(move || {
        state_init
            .pedalboard
            .ensure_all_pedals_running(&state_init.config.pedalboard_file);
        let in_chan = audio::get_input_channel(&state_init.config.in_chan_file);
        let out_chan = audio::get_output_channel(&state_init.config.out_chan_file);
        let cab_on = models::is_cab_effective_enabled(
            &state_init.config.cab_mode_file,
            &state_init.config.current_model,
        );
        let pb = pedalboard::get_pedalboard(&state_init.config.pedalboard_file);
        pedalboard::apply_jack_routing_live(
            &state_init.config.connections_xml,
            &in_chan,
            &out_chan,
            cab_on,
            &pb.slots,
            &state_init.config.plugins_cache_file,
        );
    });

    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    let api_router = Router::new()
        .route("/api/status", get(api_status))
        .route("/api/models", get(api_models))
        .route("/api/irs", get(api_irs))
        .route("/api/devices", get(api_devices))
        .route("/api/fx", get(api_get_fx).post(api_set_fx))
        .route("/api/metronome", get(api_get_metronome).post(api_set_metronome))
        .route("/api/plugins", get(api_plugins))
        .route("/api/pedalboard", get(api_get_pedalboard))
        .route("/api/tuner/stream", get(api_tuner_stream))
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
        .route("/api/service", post(api_set_service));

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
    state.pedalboard.stop_all_pedals();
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

    state.metronome.update(&state.config.nam_dir, &m);
    let final_m = m.clone();
    Json(serde_json::json!({
        "success": true,
        "metronome": final_m
    }))
}

async fn api_plugins(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let cat = plugins::get_plugins_catalog(&state.config.plugins_cache_file);
    Json(serde_json::to_value(cat).unwrap())
}

async fn api_get_pedalboard(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    state
        .pedalboard
        .ensure_all_pedals_running(&state.config.pedalboard_file);
    let pb = pedalboard::get_pedalboard(&state.config.pedalboard_file);
    Json(serde_json::to_value(pb).unwrap())
}

async fn api_tuner_stream(
    State(state): State<Arc<AppState>>,
) -> Result<Response, (StatusCode, Json<serde_json::Value>)> {
    let out_level = state.dsp.lock().unwrap().output_level;
    match tuner::start_tuner_stream(state.config.clone(), state.tuner.clone(), out_level).await {
        Ok(stream) => {
            let sse = Sse::new(stream).keep_alive(KeepAlive::default());
            let mut response = sse.into_response();
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("no-cache"),
            );
            response.headers_mut().insert(
                header::CONNECTION,
                HeaderValue::from_static("keep-alive"),
            );
            Ok(response)
        }
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "detail": e })),
        )),
    }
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
            restart_service();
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
            restart_service();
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
        restart_service();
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

    if changed_device {
        restart_jack();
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

    if enabled.is_some() || position.is_some() {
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

async fn api_set_service(
    State(_state): State<Arc<AppState>>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let action = payload
        .get("action")
        .and_then(|a| a.as_str())
        .unwrap_or("restart")
        .to_lowercase();

    if action == "restart" {
        let ok = restart_service();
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
