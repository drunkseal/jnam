use crate::modhost;
use crate::plugins::{get_plugins_catalog, FEATURED_PLUGINS};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

fn unassigned_instance() -> i32 {
    -1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PedalSlot {
    pub id: String,
    #[serde(default = "unassigned_instance")]
    pub instance: i32,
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
                instance: 0,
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
                instance: 1,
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
                instance: 2,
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

fn migrate_instances(pb: &mut Pedalboard) -> bool {
    let mut changed = false;
    let mut used: HashSet<i32> = HashSet::new();
    for slot in pb.slots.iter_mut() {
        if slot.instance < 0 || slot.instance > 9990 || used.contains(&slot.instance) {
            let mut n = 0;
            while used.contains(&n) {
                n += 1;
            }
            slot.instance = n;
            changed = true;
        }
        used.insert(slot.instance);
    }
    changed
}

/// Make sure every slot has a valid, unique mod-host instance number.
pub fn prepare_pedalboard(pb: &mut Pedalboard) {
    migrate_instances(pb);
}

fn next_free_instance(slots: &[PedalSlot]) -> i32 {
    let used: HashSet<i32> = slots.iter().map(|s| s.instance).collect();
    let mut n = 0;
    while used.contains(&n) && n <= 9990 {
        n += 1;
    }
    n.min(9990)
}

pub fn get_pedalboard(path: &Path) -> Pedalboard {
    if path.exists() {
        if let Ok(content) = fs::read_to_string(path) {
            if let Ok(mut pb) = serde_json::from_str::<Pedalboard>(&content) {
                if migrate_instances(&mut pb) {
                    save_pedalboard(path, &pb);
                }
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

fn effect_prefix(instance: i32) -> String {
    format!("effect_{}:", instance)
}

fn jack_has_effect(instance: i32) -> bool {
    let prefix = effect_prefix(instance);
    Command::new("jack_lsp")
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .any(|l| l.starts_with(&prefix))
        })
        .unwrap_or(false)
}

fn wait_for_effect_ports(instance: i32, timeout_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        if jack_has_effect(instance) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

pub struct PedalboardManager;

impl PedalboardManager {
    pub fn new() -> Self {
        Self
    }

    /// Load one slot into mod-host and apply its parameters and bypass state.
    pub fn ensure_pedal_loaded(&self, slot: &PedalSlot) -> bool {
        if modhost::is_loaded(slot.instance) {
            if jack_has_effect(slot.instance) {
                return true;
            }
            // mod-host restarted since we loaded it.
            modhost::mark_unloaded(slot.instance);
        }

        if !is_jack_ready() {
            return false;
        }

        if !modhost::add(&slot.uri, slot.instance) {
            // The instance can be left over from an earlier run.
            modhost::remove(slot.instance);
            if !modhost::add(&slot.uri, slot.instance) {
                eprintln!(
                    "[pedalboard] mod-host could not load {} (instance {})",
                    slot.name, slot.instance
                );
                return false;
            }
        }

        if !wait_for_effect_ports(slot.instance, 5000) {
            eprintln!(
                "[pedalboard] mod-host did not create JACK ports for {} (instance {})",
                slot.name, slot.instance
            );
            modhost::remove(slot.instance);
            return false;
        }

        for (k, v) in &slot.params {
            if !modhost::param_set(slot.instance, k, *v) {
                eprintln!(
                    "[pedalboard] Failed to set {} on {} (instance {})",
                    k, slot.name, slot.instance
                );
            }
        }
        modhost::bypass(slot.instance, !slot.enabled);
        modhost::mark_loaded(slot.instance);
        true
    }

    pub fn unload_slot(&self, instance: i32) {
        modhost::remove(instance);
        modhost::mark_unloaded(instance);
    }

    /// Load every saved slot into mod-host, including disabled (bypassed) slots.
    pub fn sync_all_pedals(&self, pb_file: &Path) {
        let pb = get_pedalboard(pb_file);
        let wanted: HashSet<i32> = pb.slots.iter().map(|s| s.instance).collect();
        for inst in modhost::loaded_instances() {
            if !wanted.contains(&inst) {
                modhost::remove(inst);
                modhost::mark_unloaded(inst);
            }
        }
        if !is_jack_ready() {
            return;
        }
        for slot in &pb.slots {
            self.ensure_pedal_loaded(slot);
        }
    }

    pub fn stop_all_pedals(&self) {
        for inst in modhost::loaded_instances() {
            modhost::remove(inst);
            modhost::mark_unloaded(inst);
        }
        modhost::clear_loaded();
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

        let instance = next_free_instance(&pb.slots);
        let mut new_slot = PedalSlot {
            id: slot_id.clone(),
            instance,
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

        if !self.ensure_pedal_loaded(&new_slot) {
            new_slot.enabled = false;
            if let Some(slot) = pb.slots.iter_mut().find(|s| s.id == slot_id) {
                slot.enabled = false;
            }
            save_pedalboard(pb_file, &pb);
        }
        new_slot
    }

    pub fn remove_pedal(&self, slot_id: &str, pb_file: &Path) -> bool {
        let mut pb = get_pedalboard(pb_file);
        let instance = pb.slots.iter().find(|s| s.id == slot_id).map(|s| s.instance);
        let orig_len = pb.slots.len();
        pb.slots.retain(|s| s.id != slot_id);
        if pb.slots.len() != orig_len {
            save_pedalboard(pb_file, &pb);
            if let Some(inst) = instance {
                self.unload_slot(inst);
            }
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

        let mut target = pb.slots[idx].clone();
        save_pedalboard(pb_file, &pb);

        if let Some(en) = enabled {
            if en {
                if !self.ensure_pedal_loaded(&target) {
                    target.enabled = false;
                    if let Some(t) = pb.slots.get_mut(idx) {
                        t.enabled = false;
                    }
                    save_pedalboard(pb_file, &pb);
                    return Some(target);
                }
                modhost::bypass(target.instance, false);
            } else if modhost::is_loaded(target.instance) {
                modhost::bypass(target.instance, true);
            } else {
                self.ensure_pedal_loaded(&target);
            }
        }

        if let Some(ref p) = params {
            if modhost::is_loaded(target.instance) {
                for k in p.keys() {
                    let val = target.params.get(k).copied().unwrap_or(0.0);
                    modhost::param_set(target.instance, k, val);
                }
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
        .filter(|s| modhost::is_loaded(s.instance) && s.position == "pre")
        .collect();
    let post_slots: Vec<&PedalSlot> = slots
        .iter()
        .filter(|s| modhost::is_loaded(s.instance) && s.position == "post")
        .collect();

    let in_ports = crate::audio::input_ports(in_chan);

    let mut connections = Vec::new();

    // Tap the selected hardware inputs into the input level meter.
    let meter_in_l = in_ports
        .first()
        .cloned()
        .unwrap_or_else(|| "system:capture_1".to_string());
    let meter_in_r = in_ports.get(1).cloned().unwrap_or_else(|| meter_in_l.clone());
    connections.push((meter_in_l, "jnam-meter:in_l".to_string()));
    connections.push((meter_in_r, "jnam-meter:in_r".to_string()));

    // 1. Input -> PRE-Amp Pedals -> NAM
    let mut curr_sources = in_ports;
    for slot in pre_slots {
        let sid = format!("effect_{}", slot.instance);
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
        let sid = format!("effect_{}", slot.instance);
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

    // 4. Final Stage -> System Playback and Output Level Meter
    connections.push((curr_l.clone(), "jnam-meter:out_l".to_string()));
    connections.push((curr_r.clone(), "jnam-meter:out_r".to_string()));
    let out_ports = crate::audio::output_ports(out_chan);
    if out_ports.len() >= 2 {
        connections.push((curr_l, out_ports[0].clone()));
        connections.push((curr_r, out_ports[1].clone()));
    } else if let Some(out_p) = out_ports.first() {
        let n = out_chan.parse::<u32>().unwrap_or(1);
        let src = if n >= 2 && n % 2 == 0 { curr_r } else { curr_l };
        connections.push((src, out_p.clone()));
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
        let is_optional = src.starts_with("jnam-metronome:")
            || dst.starts_with("jnam-metronome:")
            || src.starts_with("jnam-meter:")
            || dst.starts_with("jnam-meter:")
            || src.starts_with("system:")
            || dst.starts_with("system:");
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
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        let ok =
            apply_jack_routing_live(xml_path, in_chan, out_chan, cab_enabled, slots, cache_file);
        if ok || Instant::now() >= deadline {
            return ok;
        }
        thread::sleep(Duration::from_millis(200));
    }
}
