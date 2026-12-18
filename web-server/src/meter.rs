use std::net::SocketAddr;
use tokio::net::UdpSocket;
use tokio::sync::broadcast;

const DEFAULT_PORT: u16 = 5560;
const PACKET_MAGIC: u32 = 0x4A4E_4D31;
const PACKET_SIZE: usize = 36;

fn meter_port() -> u16 {
    std::env::var("JNAM_METER_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_PORT)
}

fn finite_nonneg(v: f32) -> f32 {
    if v.is_finite() && v >= 0.0 {
        v.min(1000.0)
    } else {
        0.0
    }
}

fn f32_at(buf: &[u8], offset: usize) -> f32 {
    finite_nonneg(f32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ]))
}

fn parse_packet(buf: &[u8]) -> Option<String> {
    if buf.len() < PACKET_SIZE {
        return None;
    }
    let magic = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    if magic != PACKET_MAGIC {
        return None;
    }
    let rms_l = f32_at(buf, 4);
    let rms_r = f32_at(buf, 8);
    let peak_l = f32_at(buf, 12);
    let peak_r = f32_at(buf, 16);
    let in_rms_l = f32_at(buf, 20);
    let in_rms_r = f32_at(buf, 24);
    let in_peak_l = f32_at(buf, 28);
    let in_peak_r = f32_at(buf, 32);
    Some(format!(
        "{{\"rms_l\":{:.5},\"rms_r\":{:.5},\"peak_l\":{:.5},\"peak_r\":{:.5},\"in_rms_l\":{:.5},\"in_rms_r\":{:.5},\"in_peak_l\":{:.5},\"in_peak_r\":{:.5}}}",
        rms_l, rms_r, peak_l, peak_r, in_rms_l, in_rms_r, in_peak_l, in_peak_r
    ))
}

/// Listen for UDP meter frames from jnam-meter and fan them out to WebSocket clients.
pub fn spawn_listener(tx: broadcast::Sender<String>) {
    tokio::spawn(async move {
        let addr = SocketAddr::from(([127, 0, 0, 1], meter_port()));
        let sock = match UdpSocket::bind(addr).await {
            Ok(s) => s,
            Err(e) => {
                eprintln!("[meter] Could not bind UDP {}: {}", addr, e);
                return;
            }
        };
        let mut buf = [0u8; 64];
        loop {
            match sock.recv_from(&mut buf).await {
                Ok((n, _)) => {
                    if let Some(json) = parse_packet(&buf[..n]) {
                        let _ = tx.send(json);
                    }
                }
                Err(e) => {
                    eprintln!("[meter] UDP receive error: {}", e);
                }
            }
        }
    });
}

pub fn silent_frame() -> String {
    "{\"rms_l\":0,\"rms_r\":0,\"peak_l\":0,\"peak_r\":0,\"in_rms_l\":0,\"in_rms_r\":0,\"in_peak_l\":0,\"in_peak_r\":0}".to_string()
}
