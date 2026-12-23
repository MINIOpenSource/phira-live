pub mod bin;
#[cfg(feature = "server")]
pub mod companion_ui;
#[cfg(not(feature = "server"))]
pub mod companion_ui {
    pub fn is_cjk_char(c: char) -> bool {
        let cp = c as u32;
        (0x3000..=0x303F).contains(&cp)
            || (0x3040..=0x30FF).contains(&cp)
            || (0x3400..=0x4DBF).contains(&cp)
            || (0x4E00..=0x9FFF).contains(&cp)
            || (0xAC00..=0xD7AF).contains(&cp)
            || (0xF900..=0xFAFF).contains(&cp)
            || (0xFF00..=0xFFEF).contains(&cp)
    }
    pub fn notify_artwork_active(_active: bool) {}
    pub fn set_chart_artwork(_path: Option<std::path::PathBuf>) {}
    pub fn set_preview_artwork(_path: Option<std::path::PathBuf>) {}
    pub fn shared_artwork_version() -> u64 {
        0
    }
    pub fn sample_shared_canvas_rgba(_w: usize, _h: usize, _u0: f32, _v0: f32, _u1: f32, _v1: f32) -> (u64, Vec<u8>) {
        (0, vec![0u8; _w * _h * 4])
    }
}
pub mod config;
pub mod core;
#[cfg(feature = "server")]
pub mod dashboard;
pub mod dir;
pub mod embedded_assets;
pub mod ext;
pub mod fs;
pub mod info;
pub mod judge;
#[cfg(feature = "server")]
pub mod meta_window;
#[cfg(not(feature = "server"))]
pub mod meta_window {
    pub fn start_offscreen_worker() {}
    pub fn remove_matching_queue_item(_chart_id: Option<i32>, _chart_name: &str) -> bool {
        false
    }
}
pub mod mirror;
pub mod parse;
pub mod particle;
#[cfg(feature = "server")]
pub mod rephi;
#[cfg(not(feature = "server"))]
pub mod rephi {
    use crate::{config::Config, info::ChartInfo, scene::Scene, time::TimeManager, ui::Ui};
    use std::path::Path;

    #[derive(Clone, Copy)]
    pub struct OfflineHudFlags {
        pub show_pause: bool,
        pub show_score: bool,
        pub show_combo: bool,
        pub show_acc: bool,
        pub show_name: bool,
        pub show_level: bool,
        pub show_progress_bar: bool,
    }
    impl Default for OfflineHudFlags {
        fn default() -> Self {
            Self {
                show_pause: true,
                show_score: true,
                show_combo: true,
                show_acc: true,
                show_name: true,
                show_level: true,
                show_progress_bar: true,
            }
        }
    }
    pub struct OfflineRenderSetupScene;
    impl OfflineRenderSetupScene {
        pub fn new() -> Self {
            Self
        }
    }
    impl Default for OfflineRenderSetupScene {
        fn default() -> Self {
            Self
        }
    }
    impl Scene for OfflineRenderSetupScene {
        fn update(&mut self, _tm: &mut TimeManager) -> anyhow::Result<()> {
            Ok(())
        }
        fn render(&mut self, _tm: &mut TimeManager, _ui: &mut Ui) -> anyhow::Result<()> {
            Ok(())
        }
    }
    pub fn is_offline_rendering() -> bool {
        false
    }
    pub fn is_offline_ui_active() -> bool {
        false
    }
    pub fn offline_hud_flags() -> Option<OfflineHudFlags> {
        None
    }
    pub fn save_rephi(
        _dir: &Path,
        _hash: &str,
        _info: &ChartInfo,
        _cfg: &Config,
        _raw: &[Vec<u8>],
    ) -> anyhow::Result<std::path::PathBuf> {
        Ok(std::path::PathBuf::new())
    }
}
pub mod scene;
#[cfg(feature = "server")]
pub mod smtc;
#[cfg(not(feature = "server"))]
pub mod smtc {
    use std::path::PathBuf;
    pub fn set_placeholder(_status: String) {}
    pub fn set_preview_track(_title: String, _artist: String, _album: String, _cover: Option<PathBuf>) {}
    pub fn set_playing_track(_title: String, _artist: String, _album: String, _cover: Option<PathBuf>, _dur: f64) {}
    pub fn set_paused_track(_title: String, _artist: String, _album: String, _cover: Option<PathBuf>, _dur: f64) {}
    pub fn update_progress(_pos: f64, _dur: f64, _paused: bool) {}
    pub fn pause_at_end(_dur: f64) {}
    pub fn stop() {}
}
#[cfg(feature = "server")]
pub mod spout_out;
pub mod task;
pub mod time;
pub mod tournament;
#[cfg(feature = "server")]
pub mod track_window;
#[cfg(not(feature = "server"))]
pub mod track_window {
    use std::path::PathBuf;
    #[derive(Clone, Copy, Default)]
    pub struct ChartNoteEntry {
        pub time: f64,
        pub end_time: f64,
        pub kind: u8,
    }
    #[derive(Clone, Copy)]
    pub struct TournamentEndingMeta {
        pub seat: char,
        pub round_rank: usize,
        pub total_players: usize,
        pub gap_to_first: u32,
    }
    pub fn start_offscreen_worker() {}
    pub fn set_window_icon(_rgba: &[u8], _w: u32, _h: u32) {}
    pub fn is_active() -> bool {
        false
    }
    pub fn is_open() -> bool {
        false
    }
    pub fn is_stream_enabled() -> bool {
        false
    }
    pub fn toggle_window() -> bool {
        false
    }
    pub fn toggle_stream() -> bool {
        false
    }
    pub fn clear_active_chart() {}
    pub fn set_chart_cover(_path: Option<PathBuf>) {}
    pub fn set_preview_cover(_path: Option<PathBuf>) {}
    pub fn set_chart_notes(
        _name: String,
        _id: Option<i32>,
        _level: String,
        _difficulty: f32,
        _track_length: f64,
        _notes: Vec<ChartNoteEntry>,
    ) {
    }
    pub fn push_frame(_t: f64, _score: u32, _touches: &[(f32, f32)], _judgements: &[(f64, u8, f64, bool, u8)]) {}
    pub fn rebuild_from_judgements(_t: f64, _score: u32, _judgements: &[(f64, u8, f64, bool, u8)]) {}
    pub fn enter_ending_summary(
        _score: u32,
        _accuracy: f32,
        _max_combo: u32,
        _num_of_notes: u32,
        _counts: [u32; 4],
        _early: u32,
        _late: u32,
    ) {
    }
    pub fn enter_tournament_ending_summary(
        _meta: TournamentEndingMeta,
        _score: u32,
        _accuracy: f32,
        _max_combo: u32,
        _num_of_notes: u32,
        _counts: [u32; 4],
        _early: u32,
        _late: u32,
    ) {
    }
}
pub mod ui;
#[cfg(feature = "server")]
pub mod weblive;
#[cfg(not(feature = "server"))]
pub mod weblive {
    use std::path::PathBuf;
    pub const WEBLIVE_PORT: u16 = 29488;
    #[derive(Clone, Default)]
    pub struct WebJudgeLine {
        pub x: f32,
        pub y: f32,
        pub rot: f32,
        pub alpha: f32,
        pub r: u8,
        pub g: u8,
        pub b: u8,
    }
    #[derive(Clone, Default)]
    pub struct WebNote {
        pub x: f32,
        pub y: f32,
        pub rot: f32,
        pub kind: u8,
        pub multi: bool,
        pub hold_len: f32,
        pub alpha: f32,
    }
    #[derive(Clone, Default)]
    pub struct WebHitFx {
        pub x: f32,
        pub y: f32,
        pub kind: u8,
        pub age: f32,
    }
    #[derive(Clone, Default)]
    pub struct WebPrprFrame {
        pub aspect: f32,
        pub bg_dim: f32,
        pub combo: u32,
        pub score: u32,
        pub lines: Vec<WebJudgeLine>,
        pub notes: Vec<WebNote>,
        pub fx: Vec<WebHitFx>,
    }
    pub fn start_server() {}
    pub fn set_lan_ip(_ip: String) {}
    pub fn set_cover(_path: Option<PathBuf>) {}
    pub fn set_active_chart_bundle(_dir: PathBuf, _info: crate::info::ChartInfo, _config: crate::config::Config) {}
    pub fn push_sync_event(_ev: crate::mirror::GameSyncEvent) {}
    pub fn has_clients() -> bool {
        false
    }
    pub fn push_prpr_frame(_frame: WebPrprFrame) {}
    pub fn clear_prpr_frame() {}
    pub fn wasm_track_length() -> f64 {
        0.0
    }
}

#[cfg(target_arch = "wasm32")]
fn wasm_getrandom(buf: &mut [u8]) -> Result<(), getrandom::Error> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEED: AtomicU64 = AtomicU64::new(0x9e37_79b9_7f4a_7c15);
    let mut s = SEED.load(Ordering::Relaxed) ^ (miniquad::date::now().to_bits().wrapping_mul(0xbf58_476d_1ce4_e5b9));
    if s == 0 {
        s = 0x1234_5678_9abc_def0;
    }
    for b in buf.iter_mut() {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        *b = (s & 0xff) as u8;
    }
    SEED.store(s, Ordering::Relaxed);
    Ok(())
}

#[cfg(target_arch = "wasm32")]
getrandom::register_custom_getrandom!(wasm_getrandom);

#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub unsafe extern "Rust" fn __getrandom_v03_custom(dest: *mut u8, len: usize) -> Result<(), std::num::NonZeroU32> {
    let slice = std::slice::from_raw_parts_mut(dest, len);
    let _ = wasm_getrandom(slice);
    Ok(())
}

#[cfg(target_arch = "wasm32")]
pub mod inputbox {
    #[derive(Clone, Copy, PartialEq, Eq, Default)]
    pub enum InputMode {
        #[default]
        Text,
        Password,
        Multiline,
    }

    #[derive(Default)]
    pub struct InputBox {
        pub title: Option<String>,
        pub prompt: Option<String>,
        pub cancel_label: Option<String>,
        pub ok_label: Option<String>,
        pub default_text: String,
        pub mode: InputMode,
    }

    impl InputBox {
        pub fn new() -> Self {
            Self::default()
        }
        pub fn title(mut self, t: impl Into<String>) -> Self {
            self.title = Some(t.into());
            self
        }
        pub fn prompt(mut self, t: impl Into<String>) -> Self {
            self.prompt = Some(t.into());
            self
        }
        pub fn cancel_label(mut self, t: impl Into<String>) -> Self {
            self.cancel_label = Some(t.into());
            self
        }
        pub fn ok_label(mut self, t: impl Into<String>) -> Self {
            self.ok_label = Some(t.into());
            self
        }
        pub fn default_text(mut self, t: impl Into<String>) -> Self {
            self.default_text = t.into();
            self
        }
        pub fn mode(mut self, m: InputMode) -> Self {
            self.mode = m;
            self
        }
        pub fn show_with(self, _backend: &dyn backend::Backend) -> Result<Option<String>, String> {
            Ok(None)
        }
        pub fn show_with_async<F>(self, _backend: &dyn backend::Backend, _cb: F) -> Result<(), String>
        where
            F: FnOnce(Result<Option<String>, String>) + Send + 'static,
        {
            Ok(())
        }
    }

    pub mod backend {
        pub trait Backend {}
        pub struct DummyBackend;
        impl Backend for DummyBackend {}
        pub fn default_backend() -> Box<dyn Backend> {
            Box::new(DummyBackend)
        }
    }
}

#[cfg(feature = "log")]
pub mod log;

#[rustfmt::skip]
#[cfg(closed)]
pub mod inner;

pub use scene::Main;

pub fn build_conf() -> macroquad::window::Conf {
    macroquad::window::Conf {
        window_title: "Phira Live".to_string(),
        window_width: 1280,
        window_height: 720,
        window_resizable: true,
        high_dpi: true,
        ..Default::default()
    }
}
