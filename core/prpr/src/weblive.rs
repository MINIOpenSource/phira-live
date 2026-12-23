//! Built-in WebLive HTTP/SSE server (port 29488) for Phira Live:
//! - Serves a self-contained split-screen HTML5 Canvas 2D page (1x native CSS resolution, no supersampling)
//! - Upper pane: Web PLT (4-lane note timeline, multi-note highlight, NPS, nonlinear error graph, EMA, 32-bin histogram)
//! - Draggable horizontal divider to adjust upper/lower split height (persisted in localStorage)
//! - Lower pane: Web prpr core renderer (blurred cover, judge lines, notes, hit-fx, HUD)
//! - Zero CPU overhead when no browser client is connected (`has_clients() == false`).

use once_cell::sync::OnceCell;
use serde::Serialize;
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Mutex,
    },
};

pub const WEBLIVE_PORT: u16 = 29488;

static STARTED: AtomicBool = AtomicBool::new(false);
static CLIENT_COUNT: AtomicUsize = AtomicUsize::new(0);
static WASM_TRACK_LENGTH: AtomicU64 = AtomicU64::new(0);

pub fn set_wasm_track_length(len: f64) {
    WASM_TRACK_LENGTH.store(len.to_bits(), Ordering::Relaxed);
}

pub fn wasm_track_length() -> f64 {
    let bits = WASM_TRACK_LENGTH.load(Ordering::Relaxed);
    let v = f64::from_bits(bits);
    if v.is_finite() && v > 1.0 {
        v
    } else {
        600.0
    }
}

#[derive(Clone, Serialize, Default)]
pub struct WebJudgeLine {
    pub x: f32,
    pub y: f32,
    pub rot: f32,
    pub alpha: f32,
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

#[derive(Clone, Serialize, Default)]
pub struct WebNote {
    pub x: f32,
    pub y: f32,
    pub rot: f32,
    /// 0=Tap, 1=Hold, 2=Drag, 3=Flick
    pub kind: u8,
    pub multi: bool,
    /// Hold tail screen-space length (0 for non-hold)
    pub hold_len: f32,
    pub alpha: f32,
}

#[derive(Clone, Serialize, Default)]
pub struct WebHitFx {
    pub x: f32,
    pub y: f32,
    /// 0=Perfect, 1=Good, 2=Bad
    pub kind: u8,
    /// 0.0..1.0 normalized age
    pub age: f32,
}

#[derive(Clone, Serialize, Default)]
pub struct WebPrprFrame {
    pub aspect: f32,
    pub bg_dim: f32,
    pub combo: u32,
    pub score: u32,
    pub lines: Vec<WebJudgeLine>,
    pub notes: Vec<WebNote>,
    pub fx: Vec<WebHitFx>,
}

#[derive(Clone, Serialize, Default)]
pub struct WebPltNote {
    pub t: f64,
    pub et: f64,
    pub k: u8,
    pub m: bool,
}

#[derive(Clone, Serialize, Default)]
pub struct WebPltMark {
    pub t: f64,
    pub k: u8,
    pub d: f32,
}

#[derive(Clone, Serialize, Default)]
pub struct WebLiveSnapshot {
    pub active: bool,
    pub connected: bool,
    pub lan_ip: String,
    pub status: String,
    pub status_tag: Option<String>,
    pub cover_ver: u64,
    pub chart_name: String,
    pub chart_id: Option<i32>,
    pub chart_level: String,
    pub chart_diff: f32,
    pub time: f64,
    pub length: f64,
    pub counts: [u32; 4],
    pub early: [u32; 4],
    pub late: [u32; 4],
    pub avg_ms: f64,
    pub std_ms: f64,
    pub score: u32,
    pub nps: f32,
    pub hist: [u32; 32],
    pub plt_notes: Vec<WebPltNote>,
    pub plt_marks: Vec<WebPltMark>,
    pub prpr: Option<WebPrprFrame>,
    pub chart_seq: u64,
    pub sync_events: Vec<crate::mirror::GameSyncEvent>,
}

#[derive(Default)]
struct WebLiveState {
    prpr_frame: Option<WebPrprFrame>,
    cover_path: Option<PathBuf>,
    cover_ver: u64,
    lan_ip: String,
    chart_seq: u64,
    active_chart: Option<(PathBuf, crate::info::ChartInfo, crate::config::Config)>,
    ev_seq: u64,
    sync_events: VecDeque<(u64, crate::mirror::GameSyncEvent)>,
}

static STATE: OnceCell<Mutex<WebLiveState>> = OnceCell::new();

fn state() -> &'static Mutex<WebLiveState> {
    STATE.get_or_init(|| Mutex::new(WebLiveState::default()))
}

#[inline]
pub fn has_clients() -> bool {
    CLIENT_COUNT.load(Ordering::Relaxed) > 0
}

pub fn set_lan_ip(ip: String) {
    if let Ok(mut g) = state().lock() {
        g.lan_ip = ip;
    }
}

pub fn set_cover(path: Option<PathBuf>) {
    if let Ok(mut g) = state().lock() {
        g.cover_path = path;
        g.cover_ver = g.cover_ver.wrapping_add(1).max(1);
    }
}

pub fn set_active_chart_bundle(dir: PathBuf, info: crate::info::ChartInfo, config: crate::config::Config) {
    if let Ok(mut g) = state().lock() {
        g.chart_seq = g.chart_seq.wrapping_add(1).max(1);
        g.active_chart = Some((dir, info, config));
        g.sync_events.clear();
    }
}

pub fn push_sync_event(ev: crate::mirror::GameSyncEvent) {
    if let Ok(mut g) = state().lock() {
        g.ev_seq = g.ev_seq.wrapping_add(1);
        let seq = g.ev_seq;
        g.sync_events.push_back((seq, ev));
        while g.sync_events.len() > 1024 {
            g.sync_events.pop_front();
        }
    }
}

pub fn clear_prpr_frame() {
    if let Ok(mut g) = state().lock() {
        g.prpr_frame = None;
        g.active_chart = None;
    }
}

pub fn push_prpr_frame(frame: WebPrprFrame) {
    if !has_clients() {
        return;
    }
    if let Ok(mut g) = state().lock() {
        g.prpr_frame = Some(frame);
    }
}

fn build_snapshot() -> WebLiveSnapshot {
    let (prpr_frame, cover_ver, lan_ip) = if let Ok(g) = state().lock() {
        (g.prpr_frame.clone(), g.cover_ver, g.lan_ip.clone())
    } else {
        (None, 0, String::new())
    };
    let peer = crate::mirror::get_connected_peer();
    let connected = peer.is_some();
    let status = if let Some(p) = peer {
        crate::mirror::get_peer_status()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("已连接到 {p}"))
    } else {
        "正在等待连接".to_string()
    };
    let status_tag = crate::mirror::get_peer_status_tag();

    let plt = crate::track_window::snapshot_for_weblive();
    let pver = crate::mirror::get_preview_cover_ver();
    WebLiveSnapshot {
        active: plt.active,
        connected,
        lan_ip,
        status,
        status_tag,
        cover_ver: cover_ver.wrapping_add(pver),
        chart_name: plt.chart_name,
        chart_id: plt.chart_id,
        chart_level: plt.chart_level,
        chart_diff: plt.chart_diff,
        time: plt.time,
        length: plt.length,
        counts: plt.counts,
        early: plt.early,
        late: plt.late,
        avg_ms: plt.avg_ms,
        std_ms: plt.std_ms,
        score: plt.score,
        nps: plt.nps,
        hist: plt.hist,
        plt_notes: plt.plt_notes,
        plt_marks: plt.plt_marks,
        prpr: None,
        chart_seq: 0,
        sync_events: Vec::new(),
    }
}

fn load_cover_bytes() -> Option<(Vec<u8>, &'static str)> {
    let path_opt = state()
        .lock()
        .ok()
        .and_then(|g| g.cover_path.clone())
        .or_else(crate::mirror::get_preview_cover_path);
    if let Some(path) = path_opt {
        if let Ok(bytes) = std::fs::read(&path) {
            let mime = match path
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .as_deref()
            {
                Some("png") => "image/png",
                Some("webp") => "image/webp",
                _ => "image/jpeg",
            };
            return Some((bytes, mime));
        }
    }
    let bytes = crate::embedded_assets::read_asset("background.jpg")?;
    Some((bytes, "image/jpeg"))
}

#[cfg(any(target_os = "android", target_os = "ios", target_env = "ohos", target_arch = "wasm32"))]
pub fn start_server() {}

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos", target_arch = "wasm32")))]
pub fn start_server() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("phira-weblive".to_string())
        .spawn(|| {
            let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            else {
                return;
            };
            rt.block_on(async move {
                let Ok(listener) = tokio::net::TcpListener::bind(("0.0.0.0", WEBLIVE_PORT)).await else {
                    return;
                };
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        continue;
                    };
                    let _ = stream.set_nodelay(true);
                    tokio::spawn(handle_client(stream));
                }
            });
        });
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos", target_arch = "wasm32")))]
static WEBLIVE_WASM: &[u8] = include_bytes!("../../../weblive-wasm/dist/weblive_wasm.wasm");

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos", target_arch = "wasm32")))]
static PRPR_WEBLIVE_WASM: &[u8] = include_bytes!("../../../weblive-wasm/dist/prpr-weblive.wasm");

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos", target_arch = "wasm32")))]
static GL_JS: &str = include_str!("../../../vendor/prpr-miniquad/js/gl.js");

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos", target_arch = "wasm32")))]
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let h = |b: u8| -> Option<u8> {
                match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    b'A'..=b'F' => Some(b - b'A' + 10),
                    _ => None,
                }
            };
            if let (Some(hi), Some(lo)) = (h(bytes[i + 1]), h(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos", target_arch = "wasm32")))]
fn safe_join(root: &std::path::Path, rel: &str) -> Option<PathBuf> {
    let decoded = percent_decode(rel);
    let mut p = root.to_path_buf();
    for comp in std::path::Path::new(&decoded).components() {
        match comp {
            std::path::Component::Normal(seg) => p.push(seg),
            std::path::Component::CurDir => {}
            _ => return None,
        }
    }
    Some(p)
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos", target_arch = "wasm32")))]
fn resolve_assets_root() -> Option<PathBuf> {
    let cwd_assets = PathBuf::from("assets");
    if cwd_assets.is_dir() {
        return Some(cwd_assets);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let a = dir.join("assets");
            if a.is_dir() {
                return Some(a);
            }
            if let Some(p1) = dir.parent().and_then(|p| p.parent()) {
                let b = p1.join("assets");
                if b.is_dir() {
                    return Some(b);
                }
            }
        }
    }
    None
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos", target_arch = "wasm32")))]
fn guess_mime(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else if lower.ends_with(".json") {
        "application/json"
    } else if lower.ends_with(".yml") || lower.ends_with(".yaml") || lower.ends_with(".txt") || lower.ends_with(".pec") {
        "text/plain; charset=utf-8"
    } else if lower.ends_with(".ttf") || lower.ends_with(".otf") {
        "font/ttf"
    } else if lower.ends_with(".ogg") {
        "audio/ogg"
    } else if lower.ends_with(".mp3") {
        "audio/mpeg"
    } else if lower.ends_with(".wav") {
        "audio/wav"
    } else {
        "application/octet-stream"
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos", target_arch = "wasm32")))]
async fn handle_client(mut stream: tokio::net::TcpStream) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let Ok(n) = stream.read(&mut chunk).await else {
            return;
        };
        if n == 0 {
            return;
        }
        raw.extend_from_slice(&chunk[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if raw.len() > 32 * 1024 {
            return;
        }
    };

    let req_head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let mut first_line_parts = req_head.lines().next().unwrap_or("").split_whitespace();
    let method = first_line_parts.next().unwrap_or("GET");
    let full_path = first_line_parts.next().unwrap_or("/");
    let content_len: usize = req_head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            if k.trim().eq_ignore_ascii_case("content-length") {
                v.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0)
        .min(1024 * 1024);

    while raw.len() < header_end + content_len {
        let Ok(n) = stream.read(&mut chunk).await else {
            break;
        };
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..n]);
    }
    let body_bytes = &raw[header_end..raw.len().min(header_end + content_len)];

    let mut parts = full_path.splitn(2, '?');
    let raw_clean_path = parts.next().unwrap_or("/");
    let clean_path = raw_clean_path.strip_prefix("/assets").unwrap_or(raw_clean_path);
    let query = parts.next().unwrap_or("");

    if method == "OPTIONS" && clean_path.starts_with("/api/live/") {
        let _ = stream
            .write_all(
                b"HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
        let _ = stream.flush().await;
        return;
    }

    match (method, clean_path) {
        ("POST", "/api/live/event") => {
            let parsed: Result<Vec<crate::meta_window::LiveEvent>, _> =
                if let Ok(single) = serde_json::from_slice::<crate::meta_window::LiveEvent>(body_bytes) {
                    Ok(vec![single])
                } else {
                    serde_json::from_slice::<Vec<crate::meta_window::LiveEvent>>(body_bytes)
                };
            match parsed {
                Ok(events) => {
                    let accepted = events.len();
                    let mut queued = 0usize;
                    for ev in events {
                        if crate::meta_window::ingest_live_event(ev) {
                            queued += 1;
                        }
                    }
                    let resp = serde_json::json!({
                        "ok": true,
                        "accepted": accepted,
                        "queued": queued,
                    })
                    .to_string();
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                        resp.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes()).await;
                    let _ = stream.write_all(resp.as_bytes()).await;
                }
                Err(err) => {
                    let resp = serde_json::json!({ "ok": false, "error": err.to_string() }).to_string();
                    let hdr = format!(
                        "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        resp.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes()).await;
                    let _ = stream.write_all(resp.as_bytes()).await;
                }
            }
            let _ = stream.flush().await;
            return;
        }
        ("GET", "/api/live/queue") => {
            let items: Vec<serde_json::Value> = crate::meta_window::list_queue_items()
                .into_iter()
                .map(|(tag, title)| serde_json::json!({ "tag": tag, "title": title }))
                .collect();
            let resp = serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string());
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                resp.len()
            );
            let _ = stream.write_all(hdr.as_bytes()).await;
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.flush().await;
            return;
        }
        _ => {}
    }

    match clean_path {
        "/" | "/index.html" => {
            let body = INDEX_HTML.as_bytes();
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(hdr.as_bytes()).await;
            let _ = stream.write_all(body).await;
            let _ = stream.flush().await;
        }
        "/gl.js" => {
            let body = GL_JS.as_bytes();
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/javascript; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: public, max-age=3600\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(hdr.as_bytes()).await;
            let _ = stream.write_all(body).await;
            let _ = stream.flush().await;
        }
        "/weblive.wasm" => {
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/wasm\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                WEBLIVE_WASM.len()
            );
            let _ = stream.write_all(hdr.as_bytes()).await;
            let _ = stream.write_all(WEBLIVE_WASM).await;
            let _ = stream.flush().await;
        }
        "/prpr-weblive.wasm" => {
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/wasm\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                PRPR_WEBLIVE_WASM.len()
            );
            let _ = stream.write_all(hdr.as_bytes()).await;
            let _ = stream.write_all(PRPR_WEBLIVE_WASM).await;
            let _ = stream.flush().await;
        }
        "/api/chart_meta" => {
            let meta = if let Ok(g) = state().lock() {
                g.active_chart
                    .as_ref()
                    .map(|(dir, info, cfg)| (g.chart_seq, dir.clone(), info.clone(), cfg.clone()))
            } else {
                None
            };
            if let Some((seq, dir, info, config)) = meta {
                let length = build_snapshot().length;
                let mut files = Vec::new();
                for entry in walkdir::WalkDir::new(&dir).into_iter().flatten() {
                    if entry.file_type().is_file() {
                        if let Ok(rel) = entry.path().strip_prefix(&dir) {
                            files.push(rel.to_string_lossy().replace('\\', "/"));
                        }
                    }
                }
                let payload = serde_json::json!({
                    "seq": seq,
                    "length": if length > 1.0 { length } else { 600.0 },
                    "files": files,
                    "info": info,
                    "config": config,
                });
                let body = serde_json::to_vec(&payload).unwrap_or_default();
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(hdr.as_bytes()).await;
                let _ = stream.write_all(&body).await;
            } else {
                let _ = stream
                    .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            }
            let _ = stream.flush().await;
        }
        "/api/events" => {
            let since: u64 = query
                .split('&')
                .find_map(|kv| kv.strip_prefix("since="))
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let (seq, active, chart_seq, events) = if let Ok(g) = state().lock() {
                let active = g.active_chart.is_some();
                let evs: Vec<crate::mirror::GameSyncEvent> = if since == 0 {
                    Vec::new()
                } else {
                    g.sync_events
                        .iter()
                        .filter(|(s, _)| *s > since)
                        .map(|(_, ev)| ev.clone())
                        .collect()
                };
                (g.ev_seq, active, g.chart_seq, evs)
            } else {
                (since, false, 0, Vec::new())
            };
            let payload = serde_json::json!({
                "seq": seq,
                "active": active,
                "chart_seq": chart_seq,
                "events": events,
            });
            let body = serde_json::to_vec(&payload).unwrap_or_default();
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(hdr.as_bytes()).await;
            let _ = stream.write_all(&body).await;
            let _ = stream.flush().await;
        }
        "/api/cover" => {
            if let Some((bytes, mime)) = load_cover_bytes() {
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                    bytes.len()
                );
                let _ = stream.write_all(hdr.as_bytes()).await;
                let _ = stream.write_all(&bytes).await;
            } else {
                let _ = stream
                    .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            }
            let _ = stream.flush().await;
        }
        "/events" => {
            struct Guard;
            impl Drop for Guard {
                fn drop(&mut self) {
                    CLIENT_COUNT.fetch_sub(1, Ordering::SeqCst);
                }
            }
            CLIENT_COUNT.fetch_add(1, Ordering::SeqCst);
            let _guard = Guard;

            let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\nAccess-Control-Allow-Origin: *\r\n\r\n";
            if stream.write_all(hdr.as_bytes()).await.is_err() {
                return;
            }
            let _ = stream.flush().await;

            let mut last_ev_seq: u64 = state().lock().map(|g| g.ev_seq).unwrap_or(0);
            loop {
                let mut snap = build_snapshot();
                let active = snap.active;
                if let Ok(g) = state().lock() {
                    snap.chart_seq = g.chart_seq;
                    snap.sync_events = g
                        .sync_events
                        .iter()
                        .filter(|(s, _)| *s > last_ev_seq)
                        .map(|(_, ev)| ev.clone())
                        .collect();
                    last_ev_seq = g.ev_seq;
                }
                if let Ok(json) = serde_json::to_string(&snap) {
                    let msg = format!("data: {json}\n\n");
                    if stream.write_all(msg.as_bytes()).await.is_err() {
                        break;
                    }
                    let _ = stream.flush().await;
                }
                let delay_ms = if active { 16 } else { 200 };
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            }
        }
        _ => {
            // Serve active chart files: /api/chart/<seq>/<rel_path>
            if let Some(rest) = clean_path.strip_prefix("/api/chart/") {
                if let Some((_seq_str, rel)) = rest.split_once('/') {
                    let chart_dir = state().lock().ok().and_then(|g| g.active_chart.as_ref().map(|(d, _, _)| d.clone()));
                    if let Some(dir) = chart_dir {
                        if let Some(file_path) = safe_join(&dir, rel) {
                            if let Ok(bytes) = tokio::fs::read(&file_path).await {
                                let mime = guess_mime(rel);
                                let hdr = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                                    bytes.len()
                                );
                                let _ = stream.write_all(hdr.as_bytes()).await;
                                let _ = stream.write_all(&bytes).await;
                                let _ = stream.flush().await;
                                return;
                            }
                        }
                    }
                }
            }
            // Serve static Phira assets (fonts, respack, icons, etc.) from embedded pack or assets/
            let rel = clean_path
                .strip_prefix("/assets/")
                .or_else(|| clean_path.strip_prefix('/'))
                .unwrap_or("");
            if !rel.is_empty() {
                let decoded = percent_decode(rel);
                let disk_bytes = resolve_assets_root()
                    .and_then(|root| safe_join(&root, rel))
                    .and_then(|p| std::fs::read(p).ok());
                let bytes_opt = disk_bytes.or_else(|| {
                    if decoded.contains("..") {
                        None
                    } else {
                        crate::embedded_assets::read_asset(&decoded)
                    }
                });
                if let Some(bytes) = bytes_opt {
                    let mime = guess_mime(rel);
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: public, max-age=86400\r\nConnection: close\r\n\r\n",
                        bytes.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes()).await;
                    let _ = stream.write_all(&bytes).await;
                    let _ = stream.flush().await;
                    return;
                }
            }
            let _ = stream
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            let _ = stream.flush().await;
        }
    }
}

const INDEX_HTML: &str = r##"<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Phira WebLive</title>
<style>
  * { box-sizing: border-box; margin: 0; padding: 0; user-select: none; }
  html, body { width: 100%; height: 100%; overflow: hidden; background: #0c0f18; color: #f2f6ff; font-family: "Segoe UI", system-ui, sans-serif; }

  /* Full-screen blurred cover backdrop (GPU accelerated) */
  #bg-blur {
    position: fixed; inset: -32px; z-index: 0;
    background-color: #0d1220; background-size: cover; background-position: center;
    filter: blur(22px) brightness(0.55); transform: scale(1.06);
    transition: background-image 0.35s ease;
  }

  /* Unified full-screen Waiting Page (when not playing) */
  #waiting-view {
    position: fixed; inset: 0; z-index: 20;
    display: flex; flex-direction: column; align-items: center; justify-content: center;
    background: radial-gradient(circle at 50% 45%, rgba(18,26,44,0.35), rgba(8,11,18,0.72));
    gap: 16px; padding: 32px;
  }
  #waiting-view.hidden { display: none; }
  #wait-cover-wrap {
    display: none; border: 1px solid rgba(255,255,255,0.38);
    box-shadow: 0 14px 44px rgba(0,0,0,0.55); background: #0c101b;
    margin-bottom: 8px;
  }
  #wait-cover-wrap.show { display: block; }
  #wait-cover { display: block; max-height: 36vh; max-width: 58vw; width: auto; height: auto; }
  #wait-title-row { display: flex; align-items: center; gap: 14px; }
  #wait-accent {
    width: 6px; height: 34px; background: #42cdff; transform: skewX(-16deg);
    box-shadow: 0 0 18px rgba(66,205,255,0.65);
  }
  #wait-title { font-size: clamp(28px, 4.2vw, 52px); font-weight: 700; letter-spacing: 0.04em; text-shadow: 0 2px 12px rgba(0,0,0,0.75); }
  #wait-status-row { display: flex; align-items: baseline; gap: 10px; flex-wrap: wrap; justify-content: center; }
  #wait-status { font-size: clamp(16px, 2vw, 24px); font-weight: 600; color: #69f59b; text-shadow: 0 1px 6px rgba(0,0,0,0.8); }
  #wait-status.idle { color: #ffd669; }
  #wait-tag { font-size: clamp(14px, 1.6vw, 19px); font-weight: 600; color: #9aa6bc; text-shadow: 0 1px 6px rgba(0,0,0,0.8); }
  #wait-bar-track {
    position: fixed; left: 0; right: 0; bottom: 0; height: 2px; background: rgba(255,255,255,0.14);
  }
  #wait-bar-glow {
    position: absolute; bottom: 0; height: 2px; left: 50%; transform: translateX(-50%);
    width: 28%; background: linear-gradient(90deg, transparent, #64dcff, #ffffff, #64dcff, transparent);
    animation: breathe 2.8s ease-in-out infinite;
  }
  @keyframes breathe {
    0%, 100% { width: 18%; opacity: 0.55; }
    50% { width: 42%; opacity: 1.0; }
  }

  /* Split-screen Live View (upper WASM PLT + draggable splitter + lower real prpr WASM WebGL) */
  #split-view {
    position: fixed; inset: 0; z-index: 10;
    display: flex; flex-direction: column; width: 100vw; height: 100vh;
  }
  #split-view.hidden { opacity: 0; pointer-events: none; }
  #plt-pane { position: relative; width: 100%; min-height: 110px; overflow: hidden; flex: 0 0 auto; }
  #splitter {
    height: 6px; width: 100%; cursor: row-resize; flex: 0 0 6px;
    background: linear-gradient(90deg, rgba(80,200,255,0.22), rgba(255,255,255,0.28), rgba(80,200,255,0.22));
    position: relative; z-index: 15; transition: background 0.15s;
  }
  #splitter:hover, #splitter.dragging { background: rgba(96,216,255,0.85); }
  #prpr-pane { position: relative; width: 100%; flex: 1 1 auto; min-height: 160px; overflow: hidden; background: #080b12; }
  .layer { position: absolute; inset: 0; width: 100%; height: 100%; display: block; }
  #glcanvas { position: absolute; inset: 0; width: 100%; height: 100%; display: block; outline: none; }
</style>
</head>
<body>
<div id="bg-blur"></div>

<div id="waiting-view">
  <div id="wait-cover-wrap"><img id="wait-cover" alt=""></div>
  <div id="wait-title-row">
    <div id="wait-accent"></div>
    <div id="wait-title">Phira Live</div>
  </div>
  <div id="wait-status-row">
    <span id="wait-status" class="idle">等待选歌</span>
    <span id="wait-tag"></span>
  </div>
  <div id="wait-bar-track"><div id="wait-bar-glow"></div></div>
</div>

<div id="split-view" class="hidden">
  <div id="plt-pane">
    <canvas id="pltWasm" class="layer"></canvas>
    <canvas id="pltText" class="layer"></canvas>
  </div>
  <div id="splitter" title="拖动调节 PLT 与主画面高度（双击重置）"></div>
  <div id="prpr-pane">
    <canvas id="glcanvas" tabindex="1"></canvas>
  </div>
</div>

<script src="/gl.js"></script>
<script>
const bgBlur = document.getElementById('bg-blur');
const waitingView = document.getElementById('waiting-view');
const waitCoverWrap = document.getElementById('wait-cover-wrap');
const waitCover = document.getElementById('wait-cover');
const waitStatus = document.getElementById('wait-status');
const waitTag = document.getElementById('wait-tag');

const splitView = document.getElementById('split-view');
const pltPane = document.getElementById('plt-pane');
const prprPane = document.getElementById('prpr-pane');
const splitter = document.getElementById('splitter');

const pltWasmCanvas = document.getElementById('pltWasm');
const pltTextCanvas = document.getElementById('pltText');

const pltWasmCtx = pltWasmCanvas.getContext('2d');
const pltTextCtx = pltTextCanvas.getContext('2d');

let splitRatio = parseFloat(localStorage.getItem('phira_weblive_split') || '0.22');
if (!isFinite(splitRatio) || splitRatio < 0.10 || splitRatio > 0.55) splitRatio = 0.22;

function resizeCanvases() {
  // 1x native CSS pixel resolution (no supersampling!)
  const pw = Math.max(1, pltPane.clientWidth), ph = Math.max(1, pltPane.clientHeight);
  if (pltWasmCanvas.width !== pw || pltWasmCanvas.height !== ph) {
    pltWasmCanvas.width = pw; pltWasmCanvas.height = ph;
    pltTextCanvas.width = pw; pltTextCanvas.height = ph;
  }
  if (typeof window.onresize === 'function') {
    window.onresize();
  }
}

// Launch the genuine prpr engine compiled to WebAssembly on #glcanvas
load('/prpr-weblive.wasm');

function applySplit() {
  const h = Math.round(window.innerHeight * splitRatio);
  pltPane.style.height = Math.max(110, Math.min(window.innerHeight - 170, h)) + 'px';
  resizeCanvases();
}

let dragging = false;
splitter.addEventListener('pointerdown', (e) => {
  dragging = true;
  splitter.classList.add('dragging');
  splitter.setPointerCapture(e.pointerId);
});
window.addEventListener('pointermove', (e) => {
  if (!dragging) return;
  splitRatio = Math.max(0.10, Math.min(0.55, e.clientY / window.innerHeight));
  localStorage.setItem('phira_weblive_split', splitRatio.toFixed(4));
  applySplit();
});
window.addEventListener('pointerup', () => {
  dragging = false;
  splitter.classList.remove('dragging');
});
splitter.addEventListener('dblclick', () => {
  splitRatio = 0.22;
  localStorage.setItem('phira_weblive_split', '0.22');
  applySplit();
});
window.addEventListener('resize', applySplit);
applySplit();

// ===== Load Rust WebAssembly Renderer (/weblive.wasm) =====
let wasm = null;
let wasmMem = null;
let scratchPtr = 0;
let scratchCap = 0;

function ensureScratch(bytes) {
  if (bytes <= scratchCap && scratchPtr !== 0) return scratchPtr;
  if (scratchPtr !== 0) wasm.dealloc(scratchPtr, scratchCap);
  scratchCap = Math.max(bytes, 65536);
  scratchPtr = wasm.alloc(scratchCap);
  return scratchPtr;
}

(async () => {
  try {
    const resp = await fetch('/weblive.wasm');
    const bytes = await resp.arrayBuffer();
    const { instance } = await WebAssembly.instantiate(bytes, {});
    wasm = instance.exports;
    wasmMem = wasm.memory;
  } catch (err) {
    console.error('Failed to load /weblive.wasm:', err);
  }
})();

let state = null;
let coverImg = null;
let lastCoverVer = -1;
let wasActive = null;

function loadCover(ver) {
  const url = '/api/cover?v=' + ver + '&t=' + Date.now();
  const img = new Image();
  img.onload = () => {
    coverImg = img;
    bgBlur.style.backgroundImage = `url("${url}")`;
    waitCover.src = url;
  };
  img.src = url;
}

const textEncoder = new TextEncoder();
function pushSseToPrprWasm(rawJson) {
  if (typeof wasm_exports === 'undefined' || !wasm_exports || !wasm_exports.weblive_alloc || !wasm_exports.weblive_push_sse) {
    return;
  }
  const bytes = textEncoder.encode(rawJson);
  if (!bytes.length) return;
  const ptr = wasm_exports.weblive_alloc(bytes.length);
  if (!ptr) return;
  new Uint8Array(wasm_memory.buffer, ptr, bytes.length).set(bytes);
  wasm_exports.weblive_push_sse(ptr, bytes.length);
}

function connectSSE() {
  const es = new EventSource('/events');
  es.onmessage = (ev) => {
    try {
      pushSseToPrprWasm(ev.data);
      state = JSON.parse(ev.data);
      if (state.cover_ver !== lastCoverVer) {
        lastCoverVer = state.cover_ver;
        loadCover(lastCoverVer);
      }
      updateModeUI();
    } catch (_) {}
  };
  es.onerror = () => {
    es.close();
    setTimeout(connectSSE, 1000);
  };
}
connectSSE();

function updateModeUI() {
  const active = !!(state && state.active);
  if (active !== wasActive) {
    wasActive = active;
    if (active) {
      waitingView.classList.add('hidden');
      splitView.classList.remove('hidden');
      applySplit();
    } else {
      splitView.classList.add('hidden');
      waitingView.classList.remove('hidden');
    }
  }
  if (!active) {
    const hasSelected = !!(state && state.status && state.status.startsWith('当前选择'));
    if (hasSelected) {
      waitStatus.textContent = state.status;
      waitStatus.classList.remove('idle');
      waitTag.textContent = state.status_tag || '';
      if (coverImg && coverImg.width > 0) waitCoverWrap.classList.add('show');
    } else {
      waitStatus.textContent = '等待选歌';
      waitStatus.classList.add('idle');
      waitTag.textContent = '';
      waitCoverWrap.classList.remove('show');
    }
  }
}

function fmtTime(sec) {
  const s = Math.max(0, sec || 0);
  const m = Math.floor(s / 60);
  const rem = (s - m * 60).toFixed(2).padStart(5, '0');
  return `${m}:${rem}`;
}

function drawTextShadow(ctx, txt, x, y, color, align = 'left') {
  ctx.textAlign = align;
  ctx.fillStyle = 'rgba(6, 9, 15, 0.85)';
  ctx.fillText(txt, x + 1, y + 1);
  ctx.fillStyle = color;
  ctx.fillText(txt, x, y);
}

function renderPLTWasm() {
  if (!wasm || !state || !state.active) return;
  const w = pltWasmCanvas.width, h = pltWasmCanvas.height;
  if (w <= 8 || h <= 8) return;

  const notes = state.plt_notes || [];
  const marks = state.plt_marks || [];
  const hist = state.hist || [];

  const notesBytes = notes.length * 4 * 4;
  const marksBytes = marks.length * 3 * 4;
  const histBytes = 32 * 4;
  const base = ensureScratch(notesBytes + marksBytes + histBytes + 64);

  const notesOff = base;
  const marksOff = notesOff + notesBytes;
  const histOff = marksOff + marksBytes;

  const f32 = new Float32Array(wasmMem.buffer);
  const u32 = new Uint32Array(wasmMem.buffer);
  let ni = notesOff >> 2;
  for (let i = 0; i < notes.length; i++) {
    const n = notes[i];
    f32[ni++] = n.t; f32[ni++] = n.et; f32[ni++] = n.k; f32[ni++] = n.m ? 1.0 : 0.0;
  }
  let mi = marksOff >> 2;
  for (let i = 0; i < marks.length; i++) {
    const m = marks[i];
    f32[mi++] = m.t; f32[mi++] = m.k; f32[mi++] = m.d;
  }
  let hi = histOff >> 2;
  for (let i = 0; i < 32; i++) u32[hi++] = hist[i] || 0;

  wasm.render_plt_wasm(w, h, state.time, state.length, state.nps, notesOff, notes.length, marksOff, marks.length, histOff);
  const fbPtr = wasm.fb_ptr();
  const pixels = new Uint8ClampedArray(wasmMem.buffer, fbPtr, w * h * 4);
  pltWasmCtx.putImageData(new ImageData(pixels, w, h), 0, 0);

  // Crisp ClearType text overlay
  const ctx = pltTextCtx;
  ctx.clearRect(0, 0, w, h);
  const headerH = Math.max(32, Math.round(h * 0.20));
  let lx = 16;
  if (coverImg && coverImg.width > 0) {
    const th = headerH - 6;
    const tw = Math.max(th, Math.min(th * 2.4, Math.round(th * (coverImg.width / coverImg.height))));
    ctx.drawImage(coverImg, lx, 3, tw, th);
    ctx.strokeStyle = 'rgba(255,255,255,0.6)';
    ctx.strokeRect(lx + 0.5, 3.5, tw - 1, th - 1);
    lx += tw + 12;
  }
  const fH = Math.max(12, Math.min(20, Math.round(headerH * 0.46)));
  ctx.font = `700 ${fH}px "Segoe UI", sans-serif`;
  ctx.textBaseline = 'middle';
  const ty = headerH / 2;
  if (state.chart_id != null) {
    const idStr = `#${state.chart_id}`;
    drawTextShadow(ctx, idStr, lx, ty, '#9ca8bc');
    lx += ctx.measureText(idStr).width + 10;
  }
  drawTextShadow(ctx, state.chart_name, lx, ty, '#f8faff');
  lx += ctx.measureText(state.chart_name).width + 12;
  const diffStr = state.chart_level ? `${state.chart_level} (${state.chart_diff.toFixed(1)})` : state.chart_diff.toFixed(1);
  drawTextShadow(ctx, diffStr, lx, ty, '#8ed6ff');
  lx += ctx.measureText(diffStr).width + 12;
  drawTextShadow(ctx, `${fmtTime(state.time)} / ${fmtTime(state.length)}`, lx, ty, '#d8e2f2');

  const c = state.counts, e = state.early, l = state.late;
  const totalJ = c[0] + c[1] + c[2] + c[3];
  const acc = totalJ > 0 ? (c[0] + c[1] * 0.65) / totalJ : 1.0;
  const stdScore = totalJ > 0 ? Math.round(1000000 * acc * Math.exp(-Math.pow(state.std_ms / 80, 2) * 0.15)) : 0;
  const segs = [
    [`P ${c[0]} (-${e[0]}/+${l[0]})`, '#ffe05c'],
    [`G ${c[1]} (-${e[1]}/+${l[1]})`, '#54daff'],
    [`B ${c[2]}`, '#ca7eff'],
    [`M ${c[3]}`, '#ff6060'],
    [`ACC ${(acc * 100).toFixed(2)}%`, '#f0f6ff'],
    [`STD ±${state.std_ms.toFixed(1)}ms (${state.avg_ms >= 0 ? '+' : ''}${state.avg_ms.toFixed(1)})`, '#96dcff'],
    [`PTS ${String(stdScore).padStart(7, '0')}`, '#ffe882'],
    [`SCR ${String(state.score).padStart(7, '0')}`, '#ffffff'],
  ];
  let rx = w - 16;
  for (let i = segs.length - 1; i >= 0; i--) {
    const [txt, col] = segs[i];
    const tw = ctx.measureText(txt).width;
    rx -= tw;
    if (rx > lx + 20) drawTextShadow(ctx, txt, rx, ty, col);
    rx -= 14;
  }

  const leftPad = 62, histW = 40, histGap = 8, rightPad = 14;
  const plotRight = Math.max(leftPad + 120, w - rightPad - histW - histGap);
  const plotW = plotRight - leftPad;
  const gapY = 5, midBarH = 16, botPad = 6;
  const availH = Math.max(60, h - headerH - gapY * 2 - midBarH - botPad);
  const noteTop = headerH + gapY;
  const noteH = Math.round(availH * 0.48);
  const noteBot = noteTop + noteH;
  const errTop = noteBot + midBarH;
  const errBot = h - botPad;
  const errMid = errTop + Math.max(36, errBot - errTop) / 2;
  const laneH = Math.max(8, Math.floor(noteH / 4));
  const laneColors = ['#3ac8ff', '#4da6ff', '#ffe055', '#ff4d8d'];
  const laneNames = ['TAP', 'HOLD', 'DRAG', 'FLICK'];
  ctx.font = '600 11px "Segoe UI", sans-serif';
  for (let i = 0; i < 4; i++) {
    drawTextShadow(ctx, laneNames[i], 20, noteTop + i * laneH + laneH / 2, laneColors[i]);
  }
  drawTextShadow(ctx, '-160', 14, errTop + 6, '#81d4fa');
  drawTextShadow(ctx, '0ms', 18, errMid, '#ffe05c');
  drawTextShadow(ctx, '+160', 14, errBot - 6, '#ffab91');

  const hx = plotRight + histGap;
  drawTextShadow(ctx, state.nps.toFixed(1), hx + histW / 2, noteTop + noteH * 0.36, '#f2f8ff', 'center');
  drawTextShadow(ctx, 'NPS', hx + histW / 2, noteTop + noteH * 0.68, '#9bc8eb', 'center');

  const totalSec = 7.0, cruisePast = 4.48;
  const winStart = state.length <= totalSec ? 0 : Math.max(0, Math.min(state.length - totalSec, state.time - cruisePast));
  const winEnd = winStart + Math.max(totalSec, state.length <= totalSec ? state.length : totalSec);
  for (let s = Math.floor(winStart); s <= Math.ceil(winEnd); s++) {
    const gx = leftPad + ((s - winStart) / Math.max(0.001, winEnd - winStart)) * plotW;
    if (gx > leftPad + 4 && gx < plotRight - 4 && s >= 0) {
      drawTextShadow(ctx, fmtTime(s), gx, noteBot + midBarH / 2, '#c3d2ee', 'center');
    }
  }
}

function tick() {
  if (state && state.active) {
    renderPLTWasm();
  }
  requestAnimationFrame(tick);
}
requestAnimationFrame(tick);
</script>
</body>
</html>
"##;
