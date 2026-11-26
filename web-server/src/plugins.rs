use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::process::Command;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FeaturedPlugin {
    pub uri: &'static str,
    pub name: &'static str,
    pub tagline: &'static str,
    pub category: &'static str,
    pub color: &'static str,
    pub icon: &'static str,
}

pub static FEATURED_PLUGINS: &[FeaturedPlugin] = &[
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gxts9#ts9sim",
        name: "GxTubeScreamer",
        tagline: "Classic TS-9 Tube Screamer Overdrive",
        category: "distortion",
        color: "#10b981",
        icon: "ts9",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gx_bossds1_#_bossds1_",
        name: "GxBoss DS-1",
        tagline: "Iconic Orange Hard-Clipping Distortion",
        category: "distortion",
        color: "#f97316",
        icon: "ds1",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gx_muff_#_muff_",
        name: "GxMuff",
        tagline: "Electro-Harmonix Big Muff Pi Fuzz Sustainer",
        category: "distortion",
        color: "#a855f7",
        icon: "muff",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gx_fuzzface_#_fuzzface_",
        name: "GxFuzzFace",
        tagline: "Vintage Germanium Transistor Fuzz",
        category: "distortion",
        color: "#ec4899",
        icon: "fuzz",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gx_mxrdist_#_mxrdist_",
        name: "GxMXR Distortion+",
        tagline: "70s Classic Germanium Distortion / Overdrive",
        category: "distortion",
        color: "#eab308",
        icon: "mxr",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gxbooster#booster",
        name: "GxBooster",
        tagline: "Clean Signal Boost & Treble Enhancer",
        category: "distortion",
        color: "#06b6d4",
        icon: "boost",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gx_rangem_#_rangem_",
        name: "GxRangemaster",
        tagline: "Dallas Rangemaster Treble Booster",
        category: "distortion",
        color: "#84cc16",
        icon: "boost",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gx_chorus_stereo#_chorus_stereo",
        name: "GxChorus-Stereo",
        tagline: "Lush Analog Stereo Chorus with Depth & Rate",
        category: "modulation",
        color: "#3b82f6",
        icon: "chorus",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gx_flanger#_flanger",
        name: "GxFlanger",
        tagline: "Jet Plane Comb-Filtered Sweep Flanger",
        category: "modulation",
        color: "#6366f1",
        icon: "flanger",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gx_phaser#_phaser",
        name: "GxPhaser",
        tagline: "4-Stage Analog Optical Phase Shifter",
        category: "modulation",
        color: "#8b5cf6",
        icon: "phaser",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gx_tremolo#_tremolo",
        name: "GxTremolo",
        tagline: "Vintage Amp Optical Amplitude Pulsing Tremolo",
        category: "modulation",
        color: "#14b8a6",
        icon: "tremolo",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gxtubevibrato#tubevibrato",
        name: "GxTubeVibrato",
        tagline: "True Pitch Modulation Vibrato",
        category: "modulation",
        color: "#0ea5e9",
        icon: "vibrato",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gx_delay_stereo#_delay_stereo",
        name: "GxDelay-Stereo",
        tagline: "Stereo Delay with Modulation LFO & Pan",
        category: "delay",
        color: "#00e5ff",
        icon: "delay",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gxtape_st#tape",
        name: "GxTapeDelay",
        tagline: "Warm Tape Saturation & Flutter Echo",
        category: "delay",
        color: "#d97706",
        icon: "tape",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gxechocat#echocat",
        name: "GxEchocat",
        tagline: "Multi-Head Binson/Echoplex Vintage Echo",
        category: "delay",
        color: "#f59e0b",
        icon: "echo",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gx_digital_delay_st_#_digital_delay_st_",
        name: "GxDigitalDelay",
        tagline: "Pristine Studio Stereo Digital Delay",
        category: "delay",
        color: "#38bdf8",
        icon: "delay",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gx_reverb_stereo#_reverb_stereo",
        name: "GxReverb-Stereo",
        tagline: "Studio Plate & Acoustic Room Reverb",
        category: "reverb",
        color: "#2dd4bf",
        icon: "reverb",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gx_zita_rev1_stereo#_zita_rev1_stereo",
        name: "GxZita-Rev1",
        tagline: "Pristine Algorithmic Studio Hall Reverb",
        category: "reverb",
        color: "#22c55e",
        icon: "reverb",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gx_shimmizita_#_shimmizita_",
        name: "GxShimmizita",
        tagline: "Ambient Shimmer Reverb with Pitch Shifter",
        category: "reverb",
        color: "#c084fc",
        icon: "shimmer",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gx_compressor#_compressor",
        name: "GxCompressor",
        tagline: "Studio Leveler & Guitar Sustain Compressor",
        category: "dynamics",
        color: "#ef4444",
        icon: "comp",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gx_expander#_expander",
        name: "GxNoiseGate",
        tagline: "Fast Attack Downward Noise Expander & Gate",
        category: "dynamics",
        color: "#f43f5e",
        icon: "gate",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gx_oc_2_#_oc_2_",
        name: "GxOC-2 Octaver",
        tagline: "Boss OC-2 Dual Sub-Octave Down Divider",
        category: "pitch",
        color: "#7c3aed",
        icon: "octave",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gxautowah#autowah",
        name: "GxAutoWah",
        tagline: "Dynamic Envelope Follower Funk Wah",
        category: "filter",
        color: "#f97316",
        icon: "wah",
    },
    FeaturedPlugin {
        uri: "http://guitarix.sourceforge.net/plugins/gx_graphiceq_#_graphiceq_",
        name: "GxGraphicEQ",
        tagline: "10-Band Precision Graphic Tone Sculpting EQ",
        category: "filter",
        color: "#64748b",
        icon: "eq",
    },
];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ControlMeta {
    pub symbol: String,
    pub name: String,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    pub is_toggle: bool,
    pub is_integer: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginMeta {
    pub uri: String,
    pub name: String,
    pub category: String,
    pub class: String,
    pub author: String,
    pub audio_in: Vec<String>,
    pub audio_out: Vec<String>,
    pub is_stereo: bool,
    pub controls: Vec<ControlMeta>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PluginsCatalogResponse {
    pub featured: &'static [FeaturedPlugin],
    pub plugins: Vec<PluginMeta>,
}

struct RawPort {
    types: Vec<String>,
    symbol: String,
    name: String,
    min: f64,
    max: f64,
    default: f64,
    is_toggle: bool,
    is_integer: bool,
}

pub fn parse_single_lv2info(uri: &str) -> Option<PluginMeta> {
    let output = Command::new("lv2info").arg(uri).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);

    let mut name = uri.to_string();
    let mut class_name = String::new();
    let mut author = String::new();
    let mut raw_ports: Vec<RawPort> = Vec::new();
    let mut curr_port: Option<RawPort> = None;

    let port_re = Regex::new(r"^\tPort \d+:").unwrap();

    for line in text.lines() {
        if line.starts_with("\tName:") {
            if let Some((_, val)) = line.split_once(':') {
                name = val.trim().to_string();
            }
        } else if line.starts_with("\tClass:") {
            if let Some((_, val)) = line.split_once(':') {
                class_name = val.trim().to_string();
            }
        } else if line.starts_with("\tAuthor:") {
            if let Some((_, val)) = line.split_once(':') {
                author = val.trim().to_string();
            }
        } else if port_re.is_match(line) {
            if let Some(p) = curr_port.take() {
                raw_ports.push(p);
            }
            curr_port = Some(RawPort {
                types: Vec::new(),
                symbol: String::new(),
                name: String::new(),
                min: 0.0,
                max: 1.0,
                default: 0.0,
                is_toggle: false,
                is_integer: false,
            });
        } else if let Some(ref mut p) = curr_port {
            let s = line.trim();
            if s.starts_with("Type:") || s.starts_with("http://") {
                p.types.push(s.replace("Type:", "").trim().to_string());
            } else if s.starts_with("Symbol:") {
                if let Some((_, val)) = s.split_once(':') {
                    p.symbol = val.trim().to_string();
                }
            } else if s.starts_with("Name:") {
                if let Some((_, val)) = s.split_once(':') {
                    p.name = val.trim().to_string();
                }
            } else if s.starts_with("Minimum:") {
                if let Some((_, val)) = s.split_once(':') {
                    p.min = val.trim().parse().unwrap_or(0.0);
                }
            } else if s.starts_with("Maximum:") {
                if let Some((_, val)) = s.split_once(':') {
                    p.max = val.trim().parse().unwrap_or(1.0);
                }
            } else if s.starts_with("Default:") {
                if let Some((_, val)) = s.split_once(':') {
                    p.default = val.trim().parse().unwrap_or(0.0);
                }
            } else if s.contains("toggled") {
                p.is_toggle = true;
            } else if s.contains("integer") {
                p.is_integer = true;
            }
        }
    }
    if let Some(p) = curr_port {
        raw_ports.push(p);
    }

    let mut audio_in = Vec::new();
    let mut audio_out = Vec::new();
    let mut controls = Vec::new();

    for p in raw_ports {
        let is_audio = p.types.iter().any(|t| t.contains("AudioPort"));
        let is_control = p.types.iter().any(|t| t.contains("ControlPort"));
        let is_input = p.types.iter().any(|t| t.contains("InputPort"));
        let is_output = p.types.iter().any(|t| t.contains("OutputPort"));

        if is_audio && is_input {
            audio_in.push(p.symbol);
        } else if is_audio && is_output {
            audio_out.push(p.symbol);
        } else if is_control && is_input {
            if p.symbol != "BYPASS" && p.symbol != "bypass" {
                controls.push(ControlMeta {
                    symbol: p.symbol,
                    name: p.name,
                    min: p.min,
                    max: p.max,
                    default: p.default,
                    is_toggle: p.is_toggle,
                    is_integer: p.is_integer,
                });
            }
        }
    }

    if audio_in.is_empty() || audio_out.is_empty() {
        return None;
    }

    if uri.contains("neural-amp-modeler") || uri.contains("neural_amp_modeler") {
        return None;
    }

    let name_lower = name.to_lowercase();
    let class_lower = class_name.to_lowercase();
    let uri_lower = uri.to_lowercase();

    let category = if (name_lower.contains("fuzz")
        || name_lower.contains("distortion")
        || name_lower.contains("overdrive")
        || name_lower.contains("scream")
        || name_lower.contains("ds1")
        || name_lower.contains("muff")
        || name_lower.contains("boost")
        || name_lower.contains("drive")
        || name_lower.contains("clipper")
        || class_lower.contains("distortion")
        || uri_lower.contains("distortion")
        || uri_lower.contains("overdrive"))
        && !name_lower.contains("delay")
    {
        "distortion"
    } else if (name_lower.contains("chorus")
        || name_lower.contains("flanger")
        || name_lower.contains("phaser")
        || name_lower.contains("tremolo")
        || name_lower.contains("vibrato")
        || name_lower.contains("leslie")
        || name_lower.contains("detune")
        || class_lower.contains("modulator"))
        && !name_lower.contains("reverb")
    {
        "modulation"
    } else if (name_lower.contains("delay")
        || name_lower.contains("echo")
        || class_lower.contains("delay"))
        && !name_lower.contains("reverb")
    {
        "delay"
    } else if name_lower.contains("reverb")
        || name_lower.contains("room")
        || name_lower.contains("ambience")
        || name_lower.contains("zita")
        || name_lower.contains("plate")
        || name_lower.contains("gverb")
        || class_lower.contains("reverb")
    {
        "reverb"
    } else if name_lower.contains("compressor")
        || name_lower.contains("expander")
        || name_lower.contains("gate")
        || name_lower.contains("limiter")
        || name_lower.contains("dynamics")
        || class_lower.contains("compressor")
        || class_lower.contains("expander")
    {
        "dynamics"
    } else if name_lower.contains("wah")
        || name_lower.contains("filter")
        || name_lower.contains("eq")
        || name_lower.contains("tone")
        || name_lower.contains("graphiceq")
        || class_lower.contains("filter")
        || class_lower.contains("eq")
    {
        "filter"
    } else if name_lower.contains("pitch")
        || name_lower.contains("octav")
        || name_lower.contains("ringmod")
        || name_lower.contains("shifter")
        || class_lower.contains("pitch")
    {
        "pitch"
    } else {
        "utility"
    };

    let is_stereo = audio_out.len() > 1;

    Some(PluginMeta {
        uri: uri.to_string(),
        name,
        category: category.to_string(),
        class: class_name,
        author,
        audio_in,
        audio_out,
        is_stereo,
        controls,
    })
}

pub fn scan_all_installed_plugins() -> Vec<PluginMeta> {
    let output = match Command::new("lv2ls").output() {
        Ok(out) => out,
        Err(_) => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut catalog = Vec::new();

    for line in text.lines() {
        let uri = line.trim();
        if uri.is_empty() {
            continue;
        }
        if let Some(p) = parse_single_lv2info(uri) {
            catalog.push(p);
        }
    }

    catalog.sort_by(|a, b| {
        let a_featured = FEATURED_PLUGINS.iter().any(|f| f.uri == a.uri);
        let b_featured = FEATURED_PLUGINS.iter().any(|f| f.uri == b.uri);
        let a_gx = a.uri.contains("guitarix");
        let b_gx = b.uri.contains("guitarix");

        (!a_featured)
            .cmp(&(!b_featured))
            .then_with(|| (!a_gx).cmp(&(!b_gx)))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    catalog
}

pub fn get_plugins_catalog(cache_path: &Path) -> PluginsCatalogResponse {
    if cache_path.exists() {
        if let Ok(content) = fs::read_to_string(cache_path) {
            if let Ok(cached) = serde_json::from_str::<Vec<PluginMeta>>(&content) {
                if !cached.is_empty() {
                    return PluginsCatalogResponse {
                        featured: FEATURED_PLUGINS,
                        plugins: cached,
                    };
                }
            }
        }
    }

    let catalog = scan_all_installed_plugins();
    if !catalog.is_empty() {
        if let Some(parent) = cache_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json_str) = serde_json::to_string_pretty(&catalog) {
            let _ = fs::write(cache_path, json_str);
        }
    }

    PluginsCatalogResponse {
        featured: FEATURED_PLUGINS,
        plugins: catalog,
    }
}
