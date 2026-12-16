use crate::plugins::{get_plugins_catalog, FEATURED_PLUGINS};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::fs::{self, File};
use std::os::unix::io::RawFd;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PedalSlot {
    pub id: String,
    pub uri: String,
    pub name: String,
    pub category: String,
    pub color: String,
    pub position: String,
    pub enabled: bool,
    #[serde(default)]
    pub params: HashMap<String, f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pedalboard {
    pub slots: Vec<PedalSlot>,
}

pub fn default_pedalboard() -> Pedalboard {
    let mut ts9_params = HashMap::new();
    ts9_params.insert("fslider0_".to_string(), -16.0);
    ts9_params.insert("fslider1_".to_string(), 400.0);
    ts9_params.insert("fslider2_".to_string(), 0.5);

    let mut delay_params = HashMap::new();
    delay_params.insert("timt_l".to_string(), 350.0);
    delay_params.insert("timt_r".to_string(), 350.0);
    delay_params.insert("level_l".to_string(), -8.0);
    delay_params.insert("level_r".to_string(), -8.0);
    delay_params.insert("lfo".to_string(), 0.2);

    let mut rev_params = HashMap::new();
    rev_params.insert("dry_wet".to_string(), 30.0);
    rev_params.insert("roomsize".to_string(), 0.5);
    rev_params.insert("damp".to_string(), 0.3);

    Pedalboard {
        slots: vec![
            PedalSlot {
                id: "pedal_ts9".to_string(),
                uri: "http://guitarix.sourceforge.net/plugins/gxts9#ts9sim".to_string(),
                name: "GxTubeScreamer".to_string(),
                category: "distortion".to_string(),
                color: "#10b981".to_string(),
                position: "pre".to_string(),
                enabled: false,
                params: ts9_params,
            },
            PedalSlot {
                id: "pedal_delay".to_string(),
                uri: "http://guitarix.sourceforge.net/plugins/gx_delay_stereo#_delay_stereo".to_string(),
                name: "GxDelay-Stereo".to_string(),
                category: "delay".to_string(),
                color: "#00e5ff".to_string(),
                position: "post".to_string(),
                enabled: false,
                params: delay_params,
            },
            PedalSlot {
                id: "pedal_reverb".to_string(),
                uri: "http://guitarix.sourceforge.net/plugins/gx_reverb_stereo#_reverb_stereo".to_string(),
                name: "GxReverb-Stereo".to_string(),
                category: "reverb".to_string(),
                color: "#2dd4bf".to_string(),
                position: "post".to_string(),
                enabled: false,
                params: rev_params,
            },
        ],
    }
}

pub fn get_pedalboard(path: &Path) -> Pedalboard {
    if path.exists() {
        if let Ok(content) = fs::read_to_string(path) {
            if let Ok(pb) = serde_json::from_str::<Pedalboard>(&content) {
                return pb;
            }
        }
    }
    default_pedalboard()
}

pub fn save_pedalboard(path: &Path, pb: &Pedalboard) {
    if let Ok(json_str) = serde_json::to_string_pretty(pb) {
        crate::fsutil::write_atomic(path, &json_str);
    }
}

pub fn is_jack_ready() -> bool {
    Command::new("jack_wait")
        .args(["-c"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

struct ActivePedal {
    child: Child,
    fifo_path: String,
    pipe_fd: RawFd,
    #[allow(dead_code)]
    uri: String,
}

pub struct PedalboardManager {
    active: Mutex<HashMap<String, ActivePedal>>,
}

impl PedalboardManager {
    pub fn new() -> Self {
        Self {
            active: Mutex::new(HashMap::new()),
        }
    }

    pub fn start_pedal_process(
        &self,
        slot_id: &str,
        uri: &str,
        initial_params: Option<&HashMap<String, f64>>,
    ) -> bool {
        {
            let mut guard = self.active.lock().unwrap();
            if let Some(pedal) = guard.get_mut(slot_id) {
                if let Ok(None) = pedal.child.try_wait() {
                    return true;
                }
            }
        }
        self.stop_pedal_process(slot_id);

        if !is_jack_ready() {
            return false;
        }

        let fifo_path = format!("/tmp/nam_{}.fifo", slot_id);
        if Path::new(&fifo_path).exists() {
            let _ = fs::remove_file(&fifo_path);
        }

        unsafe {
            let c_path = CString::new(fifo_path.as_str()).unwrap();
            libc::mkfifo(c_path.as_ptr(), 0o666);
        }

        let pipe_fd = unsafe {
            let c_path = CString::new(fifo_path.as_str()).unwrap();
            libc::open(c_path.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK)
        };

        let fifo_file = match File::open(&fifo_path) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("[pedalboard] Error opening fifo {}: {}", fifo_path, e);
                return false;
            }
        };

        match Command::new("taskset")
            .args(["-c", "2", "jalv", "-n", slot_id, uri])
            .stdin(Stdio::from(fifo_file))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                let target_port_prefix = format!("{}:", slot_id);
                let mut ready = false;
                for _ in 0..160 {
                    if let Ok(Some(_)) = child.try_wait() {
                        break;
                    }
                    if let Ok(output) = Command::new("jack_lsp").output() {
                        let text = String::from_utf8_lossy(&output.stdout);
                        if text.lines().any(|l| l.starts_with(&target_port_prefix)) {
                            ready = true;
                            break;
                        }
                    }
                    thread::sleep(Duration::from_millis(50));
                }

                if !ready {
                    eprintln!(
                        "[pedalboard] Pedal {} did not register JACK ports in time",
                        slot_id
                    );
                    let _ = child.kill();
                    let _ = child.wait();
                    if pipe_fd >= 0 {
                        unsafe {
                            libc::close(pipe_fd);
                        }
                    }
                    let _ = fs::remove_file(&fifo_path);
                    return false;
                }

                if let Some(params) = initial_params {
                    if pipe_fd >= 0 {
                        for (k, v) in params {
                            let line = format!("{} = {:.6}\n", k, v);
                            unsafe {
                                libc::write(pipe_fd, line.as_ptr() as *const libc::c_void, line.len());
                            }
                        }
                    }
                }

                let mut guard = self.active.lock().unwrap();
                guard.insert(
                    slot_id.to_string(),
                    ActivePedal {
                        child,
                        fifo_path,
                        pipe_fd,
                        uri: uri.to_string(),
                    },
                );
                true
            }
            Err(e) => {
                eprintln!("[pedalboard] Error spawning jalv for {}: {}", slot_id, e);
                if pipe_fd >= 0 {
                    unsafe { libc::close(pipe_fd); }
                }
                let _ = fs::remove_file(&fifo_path);
                false
            }
        }
    }

    pub fn stop_pedal_process(&self, slot_id: &str) {
        let mut guard = self.active.lock().unwrap();
        if let Some(mut pedal) = guard.remove(slot_id) {
            if pedal.pipe_fd >= 0 {
                unsafe {
                    libc::write(pedal.pipe_fd, b"QUIT\n".as_ptr() as *const libc::c_void, 5);
                    libc::close(pedal.pipe_fd);
                }
            }
            let _ = pedal.child.kill();
            let _ = pedal.child.wait();
            let _ = fs::remove_file(&pedal.fifo_path);
        }

        let pattern = format!("jalv -n {} ", slot_id);
        let _ = Command::new("pkill")
            .args(["-9", "-f", &pattern])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    pub fn send_pedal_param(&self, slot_id: &str, symbol: &str, value: f64, _pb_file: &Path) -> bool {
        let guard = self.active.lock().unwrap();
        if let Some(pedal) = guard.get(slot_id) {
            if pedal.pipe_fd >= 0 {
                let line = format!("{} = {:.6}\n", symbol, value);
                let res = unsafe {
                    libc::write(pedal.pipe_fd, line.as_ptr() as *const libc::c_void, line.len())
                };
                return res >= 0;
            }
        }
        false
    }

    pub fn ensure_all_pedals_running(&self, pb_file: &Path) {
        if !is_jack_ready() {
            return;
        }
        let pb = get_pedalboard(pb_file);
        for slot in &pb.slots {
            if slot.enabled {
                self.start_pedal_process(&slot.id, &slot.uri, Some(&slot.params));
            }
        }
    }

    pub fn stop_all_pedals(&self) {
        let slot_ids: Vec<String> = {
            let guard = self.active.lock().unwrap();
            guard.keys().cloned().collect()
        };
        for id in slot_ids {
            self.stop_pedal_process(&id);
        }
    }

    pub fn add_pedal(&self, uri: &str, position: &str, pb_file: &Path, cache_file: &Path) -> PedalSlot {
        let mut pb = get_pedalboard(pb_file);
        let existing_ids: HashSet<String> = pb.slots.iter().map(|s| s.id.clone()).collect();
        let mut idx = 1;
        let mut slot_id = format!("pedal_{}", idx);
        while existing_ids.contains(&slot_id) {
            idx += 1;
            slot_id = format!("pedal_{}", idx);
        }

        let cat = get_plugins_catalog(cache_file);
        let p_info = cat.plugins.iter().find(|p| p.uri == uri);
        let featured = FEATURED_PLUGINS.iter().find(|f| f.uri == uri);

        let name = featured
            .map(|f| f.name.to_string())
            .or_else(|| p_info.map(|p| p.name.clone()))
            .unwrap_or_else(|| slot_id.clone());

        let category = featured
            .map(|f| f.category.to_string())
            .or_else(|| p_info.map(|p| p.category.clone()))
            .unwrap_or_else(|| "utility".to_string());

        let color = featured
            .map(|f| f.color.to_string())
            .unwrap_or_else(|| "#3b82f6".to_string());

        let mut params = HashMap::new();
        if let Some(pi) = p_info {
            for c in &pi.controls {
                params.insert(c.symbol.clone(), c.default);
            }
        }

        let pos = if position == "pre" || position == "post" {
            position.to_string()
        } else {
            "post".to_string()
        };

        let mut new_slot = PedalSlot {
            id: slot_id.clone(),
            uri: uri.to_string(),
            name,
            category,
            color,
            position: pos,
            enabled: true,
            params: params.clone(),
        };

        pb.slots.push(new_slot.clone());
        save_pedalboard(pb_file, &pb);

        if !self.start_pedal_process(&slot_id, uri, Some(&params)) {
            new_slot.enabled = false;
            if let Some(last) = pb.slots.last_mut() {
                last.enabled = false;
            }
            save_pedalboard(pb_file, &pb);
        }
        new_slot
    }

    pub fn remove_pedal(&self, slot_id: &str, pb_file: &Path) -> bool {
        let mut pb = get_pedalboard(pb_file);
        let orig_len = pb.slots.len();
        pb.slots.retain(|s| s.id != slot_id);
        if pb.slots.len() != orig_len {
            save_pedalboard(pb_file, &pb);
            self.stop_pedal_process(slot_id);
            true
        } else {
            false
        }
    }

    pub fn reorder_pedals(&self, slot_ids: &[String], pb_file: &Path) -> Pedalboard {
        let pb = get_pedalboard(pb_file);
        let map: HashMap<String, PedalSlot> = pb.slots.into_iter().map(|s| (s.id.clone(), s)).collect();
        let mut new_slots = Vec::new();
        let mut seen = HashSet::new();

        for sid in slot_ids {
            if let Some(slot) = map.get(sid) {
                new_slots.push(slot.clone());
                seen.insert(sid.clone());
            }
        }
        for (sid, slot) in map {
            if !seen.contains(&sid) {
                new_slots.push(slot);
            }
        }

        let new_pb = Pedalboard { slots: new_slots };
        save_pedalboard(pb_file, &new_pb);
        new_pb
    }

    pub fn update_pedal_slot(
        &self,
        slot_id: &str,
        enabled: Option<bool>,
        position: Option<String>,
        params: Option<HashMap<String, f64>>,
        pb_file: &Path,
    ) -> Option<PedalSlot> {
        let mut pb = get_pedalboard(pb_file);
        let idx = pb.slots.iter().position(|s| s.id == slot_id)?;

        {
            let target = &mut pb.slots[idx];
            if let Some(pos) = position {
                if pos == "pre" || pos == "post" {
                    target.position = pos;
                }
            }
            if let Some(ref p) = params {
                for (k, v) in p {
                    target.params.insert(k.clone(), *v);
                }
            }
            if let Some(en) = enabled {
                target.enabled = en;
            }
        }

        let target = pb.slots[idx].clone();
        save_pedalboard(pb_file, &pb);

        if enabled == Some(true) {
            if !self.start_pedal_process(slot_id, &target.uri, Some(&target.params)) {
                if let Some(t) = pb.slots.get_mut(idx) {
                    t.enabled = false;
                }
                save_pedalboard(pb_file, &pb);
                return pb.slots.get(idx).cloned();
            }
        } else if enabled == Some(false) {
            self.stop_pedal_process(slot_id);
        } else if let Some(ref p) = params {
            for k in p.keys() {
                let val = target.params.get(k).copied().unwrap_or(0.0);
                self.send_pedal_param(slot_id, k, val, pb_file);
            }
        }

        Some(target)
    }
}

pub fn get_slot_audio_ports(slot: &PedalSlot, cache_file: &Path) -> (Vec<String>, Vec<String>) {
    let cat = get_plugins_catalog(cache_file);
    if let Some(p) = cat.plugins.iter().find(|p| p.uri == slot.uri) {
        if !p.audio_in.is_empty() && !p.audio_out.is_empty() {
            return (p.audio_in.clone(), p.audio_out.clone());
        }
    }
    (vec!["in".to_string()], vec!["out".to_string()])
}

pub fn build_connections_map(
    in_chan: &str,
    out_chan: &str,
    cab_enabled: bool,
    slots: &[PedalSlot],
    cache_file: &Path,
) -> Vec<(String, String)> {
    let pre_slots: Vec<&PedalSlot> = slots
        .iter()
        .filter(|s| s.enabled && s.position == "pre")
        .collect();
    let post_slots: Vec<&PedalSlot> = slots
        .iter()
        .filter(|s| s.enabled && s.position == "post")
        .collect();

    let mut in_ports = Vec::new();
    if in_chan == "both" || in_chan == "1" {
        in_ports.push("system:capture_1".to_string());
    }
    if in_chan == "both" || in_chan == "2" {
        in_ports.push("system:capture_2".to_string());
    }
    if in_ports.is_empty() {
        in_ports.push("system:capture_1".to_string());
    }

    let mut connections = Vec::new();

    // 1. Input -> PRE-Amp Pedals -> NAM
    let mut curr_sources = in_ports;
    for slot in pre_slots {
        let sid = &slot.id;
        let (audio_in, audio_out) = get_slot_audio_ports(slot, cache_file);
        if audio_in.len() == 1 {
            for src in &curr_sources {
                connections.push((src.clone(), format!("{}:{}", sid, audio_in[0])));
            }
        } else {
            if curr_sources.len() == 1 {
                connections.push((curr_sources[0].clone(), format!("{}:{}", sid, audio_in[0])));
                connections.push((curr_sources[0].clone(), format!("{}:{}", sid, audio_in[1])));
            } else {
                connections.push((curr_sources[0].clone(), format!("{}:{}", sid, audio_in[0])));
                connections.push((curr_sources[1].clone(), format!("{}:{}", sid, audio_in[1])));
            }
        }
        curr_sources = audio_out.iter().map(|p| format!("{}:{}", sid, p)).collect();
    }

    for src in curr_sources {
        connections.push((src, "nam:input".to_string()));
    }

    // 2. NAM -> CAB (if enabled)
    let (mut curr_l, mut curr_r) = if cab_enabled {
        connections.push(("nam:output".to_string(), "cab:in".to_string()));
        ("cab:out".to_string(), "cab:out".to_string())
    } else {
        ("nam:output".to_string(), "nam:output".to_string())
    };

    // 3. CAB/NAM -> POST-Amp Pedals
    for slot in post_slots {
        let sid = &slot.id;
        let (audio_in, audio_out) = get_slot_audio_ports(slot, cache_file);
        if audio_in.len() == 1 {
            connections.push((curr_l.clone(), format!("{}:{}", sid, audio_in[0])));
            if curr_r != curr_l {
                connections.push((curr_r.clone(), format!("{}:{}", sid, audio_in[0])));
            }
        } else {
            connections.push((curr_l.clone(), format!("{}:{}", sid, audio_in[0])));
            connections.push((curr_r.clone(), format!("{}:{}", sid, audio_in[1])));
        }

        if audio_out.len() == 1 {
            curr_l = format!("{}:{}", sid, audio_out[0]);
            curr_r = format!("{}:{}", sid, audio_out[0]);
        } else {
            curr_l = format!("{}:{}", sid, audio_out[0]);
            curr_r = format!("{}:{}", sid, audio_out[1]);
        }
    }

    // 4. Final Stage -> System Playback
    if out_chan == "stereo" || out_chan == "1" {
        connections.push((curr_l, "system:playback_1".to_string()));
    }
    if out_chan == "stereo" || out_chan == "2" {
        connections.push((curr_r, "system:playback_2".to_string()));
    }

    // 5. Metronome Always Summed to Playback
    connections.push(("jnam-metronome:out_1".to_string(), "system:playback_1".to_string()));
    connections.push(("jnam-metronome:out_2".to_string(), "system:playback_2".to_string()));

    connections
}

pub fn generate_connections_xml(
    xml_path: &Path,
    in_chan: &str,
    out_chan: &str,
    cab_enabled: bool,
    slots: &[PedalSlot],
    cache_file: &Path,
) {
    let connections = build_connections_map(in_chan, out_chan, cab_enabled, slots, cache_file);
    let mut clients: HashMap<String, HashMap<String, Vec<String>>> = HashMap::new();

    for (src, dst) in connections {
        if let Some((src_c, src_p)) = src.split_once(':') {
            let client_map = clients.entry(src_c.to_string()).or_default();
            let port_list = client_map.entry(src_p.to_string()).or_default();
            if !port_list.contains(&dst) {
                port_list.push(dst);
            }
        }
    }

    let mut lines = vec![
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>".to_string(),
        "<aj-snapshot>".to_string(),
        "<jack>".to_string(),
    ];

    let mut c_names: Vec<_> = clients.keys().cloned().collect();
    c_names.sort();

    for c in c_names {
        lines.push(format!("  <client name=\"{}\">", c));
        if let Some(ports) = clients.get(&c) {
            let mut p_names: Vec<_> = ports.keys().cloned().collect();
            p_names.sort();
            for p in p_names {
                lines.push(format!("    <port name=\"{}\">", p));
                if let Some(dsts) = ports.get(&p) {
                    for d in dsts {
                        lines.push(format!("      <connection port=\"{}\" />", d));
                    }
                }
                lines.push("    </port>".to_string());
            }
        }
        lines.push("  </client>".to_string());
    }

    lines.push("</jack>".to_string());
    lines.push("</aj-snapshot>".to_string());

    crate::fsutil::write_atomic(xml_path, &(lines.join("\n") + "\n"));
}

struct JackState {
    ports: HashSet<String>,
    connections: HashSet<(String, String)>,
}

/// Read JACK ports and directed output->input connections.
/// Uses `jack_lsp -c -p` so that only output ports are treated as sources.
fn query_jack_state() -> JackState {
    let mut state = JackState {
        ports: HashSet::new(),
        connections: HashSet::new(),
    };
    let output = match Command::new("jack_lsp").args(["-c", "-p"]).output() {
        Ok(o) if o.status.success() => o,
        _ => return state,
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = text.lines().collect();

    // Pass 1: list ports and find which ports are outputs.
    let mut outputs: HashSet<String> = HashSet::new();
    let mut cur: Option<String> = None;
    for line in &lines {
        if line.starts_with('\t') || line.starts_with("properties:") {
            if let Some(ref p) = cur {
                let props = line.trim_start_matches('\t').trim();
                if let Some(rest) = props.strip_prefix("properties:") {
                    if rest.split(',').any(|t| t.trim() == "output") {
                        outputs.insert(p.clone());
                    }
                }
            }
        } else if !line.starts_with(' ') {
            let p = line.trim();
            if !p.is_empty() {
                cur = Some(p.to_string());
                state.ports.insert(p.to_string());
            }
        }
    }

    // Pass 2: collect outgoing connections from output ports only.
    let mut cur: Option<String> = None;
    for line in &lines {
        if line.starts_with('\t') || line.starts_with("properties:") {
            continue;
        }
        if !line.starts_with(' ') {
            let p = line.trim();
            cur = if p.is_empty() { None } else { Some(p.to_string()) };
        } else if let Some(ref src) = cur {
            if outputs.contains(src) {
                let dst = line.trim();
                if !dst.is_empty() && !src.contains("jnam-tuner") && !dst.contains("jnam-tuner") {
                    state.connections.insert((src.clone(), dst.to_string()));
                }
            }
        }
    }

    state
}

pub fn apply_jack_routing_live(
    xml_path: &Path,
    in_chan: &str,
    out_chan: &str,
    cab_enabled: bool,
    slots: &[PedalSlot],
    cache_file: &Path,
) -> bool {
    let desired = build_connections_map(in_chan, out_chan, cab_enabled, slots, cache_file);
    generate_connections_xml(xml_path, in_chan, out_chan, cab_enabled, slots, cache_file);

    let desired_set: HashSet<(String, String)> = desired.iter().cloned().collect();
    let jack = query_jack_state();

    // Connect new paths first, so audio never goes silent while rerouting.
    let mut all_required_connected = true;
    for (src, dst) in &desired {
        if jack.connections.contains(&(src.clone(), dst.clone())) {
            continue;
        }
        let is_optional =
            src.starts_with("jnam-metronome:") || dst.starts_with("jnam-metronome:");
        if !jack.ports.contains(src) || !jack.ports.contains(dst) {
            if !is_optional {
                all_required_connected = false;
            }
            continue;
        }
        let ok = Command::new("jack_connect")
            .args([src, dst])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok && !is_optional {
            all_required_connected = false;
        }
    }

    // Remove old paths only after the new ones are in place.
    for (src, dst) in &jack.connections {
        if !desired_set.contains(&(src.clone(), dst.clone())) {
            let _ = Command::new("jack_disconnect")
                .args([src, dst])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }

    all_required_connected
}

/// Retry routing until all required ports are connected or the timeout expires.
pub fn apply_jack_routing_when_ready(
    xml_path: &Path,
    in_chan: &str,
    out_chan: &str,
    cab_enabled: bool,
    slots: &[PedalSlot],
    cache_file: &Path,
    timeout_ms: u64,
) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        let ok =
            apply_jack_routing_live(xml_path, in_chan, out_chan, cab_enabled, slots, cache_file);
        if ok || std::time::Instant::now() >= deadline {
            return ok;
        }
        thread::sleep(Duration::from_millis(200));
    }
}
