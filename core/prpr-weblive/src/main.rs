use anyhow::Result;
use async_trait::async_trait;
use macroquad::prelude::*;
use prpr::{
    config::Config,
    core::{init_assets, BOLD_FONT, PGR_FONT},
    ext::{poll_future, LocalTask},
    fs::FileSystem,
    info::ChartInfo,
    mirror::GameSyncEvent,
    scene::{GameMode, LoadingScene, NextScene, Scene},
    time::TimeManager,
    ui::{FontArc, TextPainter, Ui},
    Main,
};
use serde::Deserialize;
use std::{
    any::Any,
    cell::RefCell,
    collections::HashSet,
    rc::Rc,
    sync::Mutex,
};

fn build_conf() -> Conf {
    Conf {
        window_title: "Phira WebLive".to_string(),
        window_width: 1280,
        window_height: 720,
        window_resizable: true,
        high_dpi: false, // Strict 1x native resolution (no supersampling)
        ..Default::default()
    }
}

fn percent_encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 8);
    for b in path.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(b as char);
            }
            _ => {
                out.push('%');
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0f) as usize] as char);
            }
        }
    }
    out
}

#[derive(Clone)]
struct HttpChartFs {
    seq: u64,
    files: HashSet<String>,
}

#[async_trait]
impl FileSystem for HttpChartFs {
    async fn load_file(&mut self, path: &str) -> Result<Vec<u8>> {
        let rel = path.trim_start_matches("./").trim_start_matches('/');
        if !self.files.is_empty() && !self.files.contains(rel) {
            anyhow::bail!("file not found in chart manifest: {rel}");
        }
        let url = format!("api/chart/{}/{}", self.seq, percent_encode_path(rel));
        Ok(load_file(&url).await?)
    }

    async fn exists(&mut self, path: &str) -> Result<bool> {
        let rel = path.trim_start_matches("./").trim_start_matches('/');
        if !self.files.is_empty() {
            return Ok(self.files.contains(rel));
        }
        Ok(self.load_file(path).await.is_ok())
    }

    fn list_root(&self) -> Result<Vec<String>> {
        Ok(self.files.iter().cloned().collect())
    }

    fn clone_box(&self) -> Box<dyn FileSystem> {
        Box::new(self.clone())
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Deserialize)]
struct SsePayload {
    #[serde(default)]
    active: bool,
    #[serde(default)]
    chart_seq: u64,
    #[serde(default)]
    sync_events: Vec<GameSyncEvent>,
}

#[derive(Default)]
struct SseInbox {
    has_update: bool,
    active: bool,
    chart_seq: u64,
    events: Vec<GameSyncEvent>,
}

static SSE_INBOX: Mutex<SseInbox> = Mutex::new(SseInbox {
    has_update: false,
    active: false,
    chart_seq: 0,
    events: Vec::new(),
});

#[no_mangle]
pub extern "C" fn weblive_alloc(len: usize) -> *mut u8 {
    let mut buf = Vec::<u8>::with_capacity(len);
    let ptr = buf.as_mut_ptr();
    std::mem::forget(buf);
    ptr
}

#[no_mangle]
pub unsafe extern "C" fn weblive_push_sse(ptr: *mut u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    let bytes = Vec::from_raw_parts(ptr, len, len);
    if let Ok(payload) = serde_json::from_slice::<SsePayload>(&bytes) {
        if let Ok(mut inbox) = SSE_INBOX.lock() {
            inbox.has_update = true;
            inbox.active = payload.active;
            inbox.chart_seq = payload.chart_seq;
            inbox.events.extend(payload.sync_events);
            if inbox.events.len() > 2048 {
                let excess = inbox.events.len() - 2048;
                inbox.events.drain(..excess);
            }
        }
    }
}

#[derive(Deserialize)]
struct ChartMetaResponse {
    seq: u64,
    length: f64,
    #[serde(default)]
    files: Vec<String>,
    info: ChartInfo,
    config: Config,
}

#[derive(Default)]
struct SharedPollState {
    active: bool,
    target_chart_seq: u64,
    loaded_chart_seq: u64,
}

struct WebLiveRootScene {
    shared: Rc<RefCell<SharedPollState>>,
    meta_task: LocalTask<Result<ChartMetaResponse>>,
    load_task: LocalTask<Result<LoadingScene>>,
    pending_next: Option<NextScene>,
}

impl WebLiveRootScene {
    fn new(shared: Rc<RefCell<SharedPollState>>) -> Self {
        Self {
            shared,
            meta_task: None,
            load_task: None,
            pending_next: None,
        }
    }
}

impl Scene for WebLiveRootScene {
    fn update(&mut self, _tm: &mut TimeManager) -> Result<()> {
        let (active, target_seq, loaded_seq) = {
            let s = self.shared.borrow();
            (s.active, s.target_chart_seq, s.loaded_chart_seq)
        };

        if active && target_seq != 0 && target_seq != loaded_seq && self.meta_task.is_none() && self.load_task.is_none() {
            self.meta_task = Some(Box::pin(async move {
                let bytes = load_file("api/chart_meta").await?;
                let meta: ChartMetaResponse = serde_json::from_slice(&bytes)?;
                Ok(meta)
            }));
        }

        if let Some(task) = &mut self.meta_task {
            if let Some(res) = poll_future(task.as_mut()) {
                self.meta_task = None;
                if let Ok(meta) = res {
                    self.shared.borrow_mut().loaded_chart_seq = meta.seq;
                    prpr::weblive::set_wasm_track_length(meta.length.max(10.0));
                    let fs = Box::new(HttpChartFs {
                        seq: meta.seq,
                        files: meta.files.into_iter().collect(),
                    });
                    let mut cfg = meta.config;
                    cfg.sample_count = 1; // No MSAA/supersampling on WebLive
                    cfg.res_pack_path = None; // Always use embedded static respack in WASM
                    prpr::mirror::clear_wasm_game_events(); // Never leak stale ChartEnd into new GameScene
                    self.load_task = Some(Box::pin(LoadingScene::new(
                        GameMode::View,
                        meta.info,
                        cfg,
                        fs,
                        None,
                        None,
                        None,
                        None,
                        None,
                    )));
                }
            }
        }

        if let Some(task) = &mut self.load_task {
            if let Some(res) = poll_future(task.as_mut()) {
                self.load_task = None;
                if let Ok(scene) = res {
                    self.pending_next = Some(NextScene::Overlay(Box::new(scene)));
                }
            }
        }

        Ok(())
    }

    fn render(&mut self, _tm: &mut TimeManager, _ui: &mut Ui) -> Result<()> {
        clear_background(Color::from_rgba(8, 11, 18, 255));
        Ok(())
    }

    fn next_scene(&mut self, _tm: &mut TimeManager) -> NextScene {
        self.pending_next.take().unwrap_or_default()
    }
}

async fn run() -> Result<()> {
    prpr::mirror::enable_wasm_receiver();
    init_assets();

    let pgr_font = FontArc::try_from_vec(load_file("phigros.ttf").await?)?;
    PGR_FONT.with(move |it| *it.borrow_mut() = Some(TextPainter::new(pgr_font, None)));

    let font = FontArc::try_from_vec(load_file("font.ttf").await?)?;
    if let Ok(bold_bytes) = load_file("bold.ttf").await {
        if let Ok(bold_font) = FontArc::try_from_vec(bold_bytes) {
            BOLD_FONT.with(|it| *it.borrow_mut() = Some(TextPainter::new(bold_font, Some(font.clone()))));
        }
    }
    let mut painter = TextPainter::new(font, None);

    // Pre-cache all static Phira assets (respack, rank, mod, icons) once at startup
    prpr::core::preload_wasm_static_assets().await;

    let shared = Rc::new(RefCell::new(SharedPollState::default()));
    let root = WebLiveRootScene::new(Rc::clone(&shared));
    let mut main = Main::new(Box::new(root), TimeManager::default(), None).await?;

    loop {
        // Drain SSE-pushed state & GameSyncEvents (zero XHR polling!)
        let drained = if let Ok(mut inbox) = SSE_INBOX.lock() {
            if inbox.has_update {
                inbox.has_update = false;
                Some((inbox.active, inbox.chart_seq, std::mem::take(&mut inbox.events)))
            } else {
                None
            }
        } else {
            None
        };

        if let Some((active, chart_seq, events)) = drained {
            let mut need_end = false;
            let has_loaded;
            {
                let mut s = shared.borrow_mut();
                if (!active && s.loaded_chart_seq != 0)
                    || (active && s.loaded_chart_seq != 0 && chart_seq != s.loaded_chart_seq)
                {
                    need_end = true;
                }
                s.active = active;
                s.target_chart_seq = chart_seq;
                if !active {
                    s.loaded_chart_seq = 0;
                }
                has_loaded = s.loaded_chart_seq != 0;
            }
            if need_end {
                prpr::mirror::push_wasm_game_event(GameSyncEvent::ChartEnd);
            }
            if has_loaded {
                for ev in events {
                    prpr::mirror::push_wasm_game_event(ev);
                }
            }
        }

        main.update()?;
        main.render(&mut painter)?;
        next_frame().await;
    }
}

#[macroquad::main(build_conf)]
async fn main() {
    if let Err(err) = run().await {
        eprintln!("prpr-weblive error: {err:?}");
    }
}
