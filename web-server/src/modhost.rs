use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

const DEFAULT_PORT: u16 = 5555;

struct Connections {
    ctrl: TcpStream,
    _feedback: TcpStream,
}

static CONNECTIONS: LazyLock<Mutex<Option<Connections>>> = LazyLock::new(|| Mutex::new(None));
static LOADED: LazyLock<Mutex<HashSet<i32>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

fn port() -> u16 {
    std::env::var("JNAM_MODHOST_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_PORT)
}

fn connect() -> Option<Connections> {
    let p = port();
    let addr = SocketAddr::from(([127, 0, 0, 1], p));
    let timeout = Duration::from_millis(600);
    let ctrl = TcpStream::connect_timeout(&addr, timeout).ok()?;
    ctrl.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    ctrl.set_write_timeout(Some(Duration::from_secs(2))).ok()?;
    // mod-host accepts a control connection and a feedback connection before
    // it starts processing commands. Keep both open.
    let fb_addr = SocketAddr::from(([127, 0, 0, 1], p + 1));
    let feedback = TcpStream::connect_timeout(&fb_addr, timeout).ok()?;
    Some(Connections {
        ctrl,
        _feedback: feedback,
    })
}

/// Send one command to mod-host and return the reply text without the NUL.
pub fn command(cmd: &str) -> Option<String> {
    let line: String = cmd.chars().filter(|c| *c != '\0' && *c != '\n' && *c != '\r').collect();
    if line.is_empty() {
        return None;
    }
    let mut guard = CONNECTIONS.lock().unwrap();
    for attempt in 0..2 {
        if guard.is_none() {
            *guard = connect();
        }
        let Some(conn) = guard.as_mut() else {
            return None;
        };
        let data = format!("{}\0", line);
        if conn.ctrl.write_all(data.as_bytes()).is_err() || conn.ctrl.flush().is_err() {
            *guard = None;
            continue;
        }
        let mut buf = Vec::new();
        let mut chunk = [0u8; 512];
        let got_reply = loop {
            match conn.ctrl.read(&mut chunk) {
                Ok(0) => break false,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.contains(&0) {
                        break true;
                    }
                }
                Err(_) => break false,
            }
        };
        if !got_reply {
            *guard = None;
            if attempt == 0 {
                continue;
            }
            return None;
        }
        let text = String::from_utf8_lossy(&buf);
        let reply = text.split('\0').next().unwrap_or("").trim().to_string();
        return Some(reply);
    }
    None
}

fn status_ok(reply: &str) -> bool {
    reply
        .strip_prefix("resp ")
        .and_then(|s| s.split_whitespace().next())
        .and_then(|n| n.parse::<i32>().ok())
        .map(|n| n >= 0)
        .unwrap_or(false)
}

pub fn add(uri: &str, instance: i32) -> bool {
    command(&format!("add {} {}", uri, instance))
        .map(|r| status_ok(&r))
        .unwrap_or(false)
}

pub fn remove(instance: i32) -> bool {
    command(&format!("remove {}", instance))
        .map(|r| status_ok(&r))
        .unwrap_or(false)
}

pub fn bypass(instance: i32, bypassed: bool) -> bool {
    command(&format!("bypass {} {}", instance, if bypassed { 1 } else { 0 }))
        .map(|r| status_ok(&r))
        .unwrap_or(false)
}

pub fn param_set(instance: i32, symbol: &str, value: f64) -> bool {
    command(&format!("param_set {} {} {:.6}", instance, symbol, value))
        .map(|r| status_ok(&r))
        .unwrap_or(false)
}

pub fn mark_loaded(instance: i32) {
    LOADED.lock().unwrap().insert(instance);
}

pub fn mark_unloaded(instance: i32) {
    LOADED.lock().unwrap().remove(&instance);
}

pub fn clear_loaded() {
    LOADED.lock().unwrap().clear();
}

pub fn is_loaded(instance: i32) -> bool {
    LOADED.lock().unwrap().contains(&instance)
}

pub fn loaded_instances() -> Vec<i32> {
    LOADED.lock().unwrap().iter().copied().collect()
}
