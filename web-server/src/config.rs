use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Config {
    pub nam_dir: PathBuf,
    pub models_dir: PathBuf,
    pub irs_dir: PathBuf,
    pub current_model: PathBuf,
    pub nam_status_file: PathBuf,
    pub current_ir: PathBuf,
    pub cab_conf: PathBuf,
    pub cab_mode_file: PathBuf,
    pub audio_dev_file: PathBuf,
    pub buffer_file: PathBuf,
    pub in_chan_file: PathBuf,
    pub out_chan_file: PathBuf,
    pub connections_xml: PathBuf,
    pub fx_file: PathBuf,
    pub dsp_file: PathBuf,
    pub metronome_file: PathBuf,
    pub pedalboard_file: PathBuf,
    pub presets_file: PathBuf,
    pub plugins_cache_file: PathBuf,
    pub static_dir: PathBuf,
}

impl Config {
    pub fn new() -> Self {
        let nam_dir = std::env::var("JNAM_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| {
                if let Ok(home) = std::env::var("HOME") {
                    PathBuf::from(home).join("nam")
                } else {
                    PathBuf::from("/home/ilia/nam")
                }
            });

        let static_dir = if let Ok(s) = std::env::var("JNAM_STATIC_DIR") {
            PathBuf::from(s)
        } else if nam_dir.join("web").join("static").exists() {
            nam_dir.join("web").join("static")
        } else if PathBuf::from("static").exists() {
            PathBuf::from("static")
        } else if PathBuf::from("../web/static").exists() {
            PathBuf::from("../web/static")
        } else if PathBuf::from("/opt/jnam/web/static").exists() {
            PathBuf::from("/opt/jnam/web/static")
        } else {
            PathBuf::from("/home/ilia/nam/web/static")
        };

        Self {
            models_dir: nam_dir.join("models"),
            irs_dir: nam_dir.join("irs"),
            current_model: nam_dir.join("current_model.nam"),
            nam_status_file: nam_dir.join("nam_active_model"),
            current_ir: nam_dir.join("current_ir.wav"),
            cab_conf: nam_dir.join("cab.conf"),
            cab_mode_file: nam_dir.join("cab_mode"),
            audio_dev_file: nam_dir.join("audio_device"),
            buffer_file: nam_dir.join("buffer_size"),
            in_chan_file: nam_dir.join("input_channel"),
            out_chan_file: nam_dir.join("output_channel"),
            connections_xml: nam_dir.join("connections.xml"),
            fx_file: nam_dir.join("fx.json"),
            dsp_file: nam_dir.join("dsp.json"),
            metronome_file: nam_dir.join("metronome.json"),
            pedalboard_file: nam_dir.join("pedalboard.json"),
            presets_file: nam_dir.join("presets.json"),
            plugins_cache_file: nam_dir.join("plugins_cache.json"),
            static_dir,
            nam_dir,
        }
    }
}
