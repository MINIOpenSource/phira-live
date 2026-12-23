//! Independent native Windows companion window ("Phira Live Tap"):
//! - Luminous frosted-glass Phigros/Phira editorial aesthetic over real blurred chart illustration
//! - Center-expanded nonlinear hit-error axis (±80ms Perfect = 70% height, ±80..160ms Good = 30%)
//! - Live Phigros diamond hit-flash bursts on the playhead + full-width bottom song progress bar
//! - Exact Perfect & Good Early/Late counts + real-time ACC + real-time Precision Score (STD Score)
//! - Borderless 1536x200 locked size (draggable), native Phira icon, monitor VSync (DwmFlush)

use once_cell::sync::OnceCell;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::Instant,
};

#[derive(Clone, Copy)]
pub struct ChartNoteEntry {
    pub time: f64,
    pub end_time: f64,
    /// 0=Tap, 1=Hold, 2=Drag, 3=Flick
    pub kind: u8,
}

#[derive(Clone, Copy)]
pub struct TrackJudgeMark {
    pub time: f64,
    /// 0=Perfect, 1=Good, 2=Bad, 3=Miss
    pub kind: u8,
    /// Timing error in milliseconds (negative = early, positive = late)
    pub diff_ms: f32,
}

#[derive(Clone, Copy)]
struct HitFlash {
    lane: u8,
    kind: u8,
    born: Instant,
}

#[derive(Clone)]
struct CachedBg {
    bw: u32,
    bh: u32,
    rgb: Vec<u8>,
    tw: u32,
    th: u32,
    thumb_bgra: Vec<u8>,
    version: u64,
}

#[derive(Clone, Copy)]
pub struct TournamentEndingMeta {
    pub seat: char,
    pub round_rank: usize,
    pub total_players: usize,
    pub gap_to_first: u32,
}

#[derive(Clone, Copy)]
struct EndingSummaryData {
    score: u32,
    accuracy: f32,
    max_combo: u32,
    num_of_notes: u32,
    counts: [u32; 4],
    early: u32,
    late: u32,
    tournament: Option<TournamentEndingMeta>,
}

#[derive(Clone, Copy)]
struct FineHist([u32; 96]);

impl Default for FineHist {
    fn default() -> Self {
        Self([0; 96])
    }
}

#[derive(Default)]
struct TrackState {
    active: bool,
    ending_summary: Option<EndingSummaryData>,
    chart_name: String,
    chart_id: Option<i32>,
    chart_level: String,
    chart_difficulty: f32,
    game_score: u32,
    track_length: f64,
    notes: Vec<ChartNoteEntry>,
    multi_flags: Vec<bool>,
    marks: VecDeque<TrackJudgeMark>,
    /// Uncapped full-song (hit_time, kind: 1=Good, 2=Bad, 3=Miss) for tournament settlement error timeline
    non_perfect_events: Vec<(f64, u8)>,
    flashes: Vec<HitFlash>,
    counts: [u32; 4],
    /// Exact Phira JudgeInner per-judgement Early/Late counts (index 0=Perfect, 1=Good, 2=Bad)
    early_kind: [u32; 4],
    late_kind: [u32; 4],
    /// 32-bin hit timing distribution aligned to nonlinear ms_to_norm(-1..+1)
    err_hist: [u32; 32],
    /// 96-bin high-density hit timing distribution for post-play ending summary histogram
    err_hist_fine: FineHist,
    err_sum_ms: f64,
    err_sq_sum_ms: f64,
    err_samples: u32,
    chart_time: f64,
    chart_bg: Option<CachedBg>,
    preview_bg: Option<CachedBg>,
    idle_bg: Option<CachedBg>,
    bg_version: u64,
}

#[inline]
fn ms_to_norm(ms: f32) -> f32 {
    let a = ms.abs().min(160.0);
    let mag = if a <= 80.0 {
        (a / 80.0) * 0.70
    } else {
        0.70 + ((a - 80.0) / 80.0) * 0.30
    };
    if ms < 0.0 { -mag } else { mag }
}

static STATE: OnceCell<Mutex<TrackState>> = OnceCell::new();
static ICON_RGBA: OnceCell<Mutex<Option<(Vec<u8>, u32, u32)>>> = OnceCell::new();
static WINDOW_OPEN: AtomicBool = AtomicBool::new(false);
static STREAM_ENABLED: AtomicBool = AtomicBool::new(false);
static OFFSCREEN_WORKER_STARTED: AtomicBool = AtomicBool::new(false);
static LATEST_PLT_FRAME: OnceCell<Mutex<Option<(u64, std::sync::Arc<Vec<u8>>)>>> = OnceCell::new();

pub fn latest_offscreen_bgra() -> Option<(u64, std::sync::Arc<Vec<u8>>)> {
    LATEST_PLT_FRAME
        .get()
        .and_then(|c| c.lock().ok().and_then(|g| g.clone()))
}

pub fn is_stream_enabled() -> bool {
    STREAM_ENABLED.load(Ordering::Relaxed)
}

#[cfg(not(windows))]
pub fn toggle_stream() -> bool {
    false
}

#[cfg(windows)]
pub fn toggle_stream() -> bool {
    let was = STREAM_ENABLED.load(Ordering::SeqCst);
    let next = !was;
    STREAM_ENABLED.store(next, Ordering::SeqCst);
    if next {
        let _ = std::thread::Builder::new()
            .name("phira-tap-stream".to_string())
            .spawn(win32::run_tap_stream);
    }
    next
}

fn state_lock() -> &'static Mutex<TrackState> {
    STATE.get_or_init(|| {
        let mut st = TrackState::default();
        if let Some(bytes) = crate::embedded_assets::read_asset("background.jpg") {
            st.idle_bg = build_blurred_bg_bytes(&bytes, 1);
            st.bg_version = 1;
        }
        Mutex::new(st)
    })
}

fn box_blur_rgb(src: &[u8], w: usize, h: usize, radius: usize) -> Vec<u8> {
    let mut tmp = vec![0u8; w * h * 3];
    let mut dst = vec![0u8; w * h * 3];
    for y in 0..h {
        for x in 0..w {
            let mut r = 0u32;
            let mut g = 0u32;
            let mut b = 0u32;
            let mut cnt = 0u32;
            let x0 = x.saturating_sub(radius);
            let x1 = (x + radius).min(w - 1);
            for ix in x0..=x1 {
                let idx = (y * w + ix) * 3;
                r += src[idx] as u32;
                g += src[idx + 1] as u32;
                b += src[idx + 2] as u32;
                cnt += 1;
            }
            let out = (y * w + x) * 3;
            tmp[out] = (r / cnt) as u8;
            tmp[out + 1] = (g / cnt) as u8;
            tmp[out + 2] = (b / cnt) as u8;
        }
    }
    for y in 0..h {
        let y0 = y.saturating_sub(radius);
        let y1 = (y + radius).min(h - 1);
        for x in 0..w {
            let mut r = 0u32;
            let mut g = 0u32;
            let mut b = 0u32;
            let mut cnt = 0u32;
            for iy in y0..=y1 {
                let idx = (iy * w + x) * 3;
                r += tmp[idx] as u32;
                g += tmp[idx + 1] as u32;
                b += tmp[idx + 2] as u32;
                cnt += 1;
            }
            let out = (y * w + x) * 3;
            dst[out] = (r / cnt) as u8;
            dst[out + 1] = (g / cnt) as u8;
            dst[out + 2] = (b / cnt) as u8;
        }
    }
    dst
}

fn build_blurred_bg(path: &Path, version: u64) -> Option<CachedBg> {
    let img = image::open(path).ok()?;
    build_blurred_bg_image(img, version)
}

fn build_blurred_bg_bytes(bytes: &[u8], version: u64) -> Option<CachedBg> {
    let img = image::load_from_memory(bytes).ok()?;
    build_blurred_bg_image(img, version)
}

fn build_blurred_bg_image(img: image::DynamicImage, version: u64) -> Option<CachedBg> {
    let iw = img.width().max(1);
    let ih = img.height().max(1);

    let target_aspect = 7.68f32;
    let cur_aspect = iw as f32 / ih as f32;
    let cropped = if cur_aspect < target_aspect {
        let ch = ((iw as f32 / target_aspect).round() as u32).clamp(1, ih);
        let cy = (ih - ch) / 2;
        img.crop_imm(0, cy, iw, ch)
    } else {
        let cw = ((ih as f32 * target_aspect).round() as u32).clamp(1, iw);
        let cx = (iw - cw) / 2;
        img.crop_imm(cx, 0, cw, ih)
    };

    let bw = 240u32;
    let bh = 32u32;
    let small = cropped
        .resize_exact(bw, bh, image::imageops::FilterType::Triangle)
        .to_rgb8();
    let b1 = box_blur_rgb(small.as_raw(), bw as usize, bh as usize, 6);
    let b2_pass = box_blur_rgb(&b1, bw as usize, bh as usize, 6);
    let mut b2 = box_blur_rgb(&b2_pass, bw as usize, bh as usize, 5);
    // Unified Phira frosted-glass color curve (matches PLM & main PL backdrop)
    for px in b2.chunks_exact_mut(3) {
        let rf = px[0] as f32;
        let gf = px[1] as f32;
        let bf = px[2] as f32;
        let luma = 0.299 * rf + 0.587 * gf + 0.114 * bf;
        let sat = 1.24;
        let bright = 0.52;
        px[0] = ((luma + (rf - luma) * sat) * bright).clamp(0.0, 255.0) as u8;
        px[1] = ((luma + (gf - luma) * sat) * bright).clamp(0.0, 255.0) as u8;
        px[2] = ((luma + (bf - luma) * sat) * bright).clamp(0.0, 255.0) as u8;
    }

    // Keep full original aspect ratio of chart illustration at 2x SSAA high resolution (144px tall)
    let th = 144u32;
    let tw = ((th as f32 * (iw as f32 / ih as f32)).round() as u32).clamp(96, 336);
    let thumb_rgba = img
        .resize_exact(tw, th, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    let mut thumb_bgra = vec![0u8; (tw * th * 4) as usize];
    for (i, px) in thumb_rgba.chunks_exact(4).enumerate() {
        thumb_bgra[i * 4] = px[2];
        thumb_bgra[i * 4 + 1] = px[1];
        thumb_bgra[i * 4 + 2] = px[0];
        thumb_bgra[i * 4 + 3] = px[3];
    }

    Some(CachedBg {
        bw,
        bh,
        rgb: b2,
        tw,
        th,
        thumb_bgra,
        version,
    })
}

pub fn set_chart_cover(cover_path: Option<PathBuf>) {
    std::thread::spawn(move || {
        crate::companion_ui::update_shared_chart_cover(cover_path.as_deref());
        let next_ver = if let Ok(mut g) = state_lock().lock() {
            g.bg_version = g.bg_version.wrapping_add(1).max(2);
            g.bg_version
        } else {
            return;
        };
        let bg = cover_path.and_then(|p| build_blurred_bg(&p, next_ver));
        if let Ok(mut g) = state_lock().lock() {
            g.chart_bg = bg;
        }
    });
}

pub fn set_preview_cover(cover_path: Option<PathBuf>) {
    std::thread::spawn(move || {
        crate::companion_ui::update_shared_preview_cover(cover_path.as_deref());
        let next_ver = if let Ok(mut g) = state_lock().lock() {
            g.bg_version = g.bg_version.wrapping_add(1).max(2);
            g.bg_version
        } else {
            return;
        };
        let bg = cover_path.and_then(|p| build_blurred_bg(&p, next_ver));
        if let Ok(mut g) = state_lock().lock() {
            g.preview_bg = bg;
        }
    });
}

pub fn set_window_icon(rgba: &[u8], width: u32, height: u32) {
    let cell = ICON_RGBA.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = cell.lock() {
        *g = Some((rgba.to_vec(), width, height));
    }
}

pub fn get_window_icon_rgba() -> Option<(Vec<u8>, u32, u32)> {
    ICON_RGBA.get().and_then(|c| c.lock().ok().and_then(|g| g.clone()))
}

pub fn current_chart_brief() -> Option<(Option<i32>, String, String, f32)> {
    let g = state_lock().lock().ok()?;
    if !g.active || g.chart_name.trim().is_empty() {
        return None;
    }
    Some((
        g.chart_id,
        g.chart_name.clone(),
        g.chart_level.clone(),
        g.chart_difficulty,
    ))
}

pub fn is_open() -> bool {
    WINDOW_OPEN.load(Ordering::Relaxed)
}

pub fn is_active() -> bool {
    is_open() || is_stream_enabled() || OFFSCREEN_WORKER_STARTED.load(Ordering::Relaxed)
}

pub struct WebPltSnapshot {
    pub active: bool,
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
    pub plt_notes: Vec<crate::weblive::WebPltNote>,
    pub plt_marks: Vec<crate::weblive::WebPltMark>,
}

pub fn snapshot_for_weblive() -> WebPltSnapshot {
    let Ok(g) = state_lock().lock() else {
        return WebPltSnapshot {
            active: false,
            chart_name: String::new(),
            chart_id: None,
            chart_level: String::new(),
            chart_diff: 0.0,
            time: 0.0,
            length: 0.0,
            counts: [0; 4],
            early: [0; 4],
            late: [0; 4],
            avg_ms: 0.0,
            std_ms: 0.0,
            score: 0,
            nps: 0.0,
            hist: [0; 32],
            plt_notes: Vec::new(),
            plt_marks: Vec::new(),
        };
    };
    let n = g.err_samples.max(1) as f64;
    let avg = if g.err_samples > 0 { g.err_sum_ms / n } else { 0.0 };
    let var = if g.err_samples > 0 {
        (g.err_sq_sum_ms / n - avg * avg).max(0.0)
    } else {
        0.0
    };
    let total_sec = 7.0f64;
    let cruise_past = 4.48f64;
    let win_start = if g.track_length <= total_sec {
        0.0
    } else {
        (g.chart_time - cruise_past).clamp(0.0, (g.track_length - total_sec).max(0.0))
    };
    let win_end = win_start + total_sec.max(if g.track_length <= total_sec { g.track_length } else { total_sec });
    let vis_min = win_start - 0.5;
    let vis_max = win_end + 0.5;

    let mut plt_notes = Vec::new();
    let mut nps = 0.0f32;
    if g.active {
        let lo = g.notes.partition_point(|nt| nt.time < g.chart_time - 1.0);
        let hi = g.notes.partition_point(|nt| nt.time <= g.chart_time + 1.0);
        nps = (hi.saturating_sub(lo)) as f32 * 0.5;

        let start_i = g.notes.partition_point(|nt| nt.end_time < vis_min);
        for (off, nt) in g.notes[start_i..].iter().enumerate() {
            if nt.time > vis_max {
                break;
            }
            plt_notes.push(crate::weblive::WebPltNote {
                t: nt.time,
                et: nt.end_time,
                k: nt.kind,
                m: g.multi_flags.get(start_i + off).copied().unwrap_or(false),
            });
        }
    }
    let plt_marks = if g.active {
        g.marks
            .iter()
            .filter(|m| m.time >= vis_min && m.time <= vis_max)
            .map(|m| crate::weblive::WebPltMark {
                t: m.time,
                k: m.kind,
                d: m.diff_ms,
            })
            .collect()
    } else {
        Vec::new()
    };

    WebPltSnapshot {
        active: g.active,
        chart_name: g.chart_name.clone(),
        chart_id: g.chart_id,
        chart_level: g.chart_level.clone(),
        chart_diff: g.chart_difficulty,
        time: g.chart_time,
        length: g.track_length,
        counts: g.counts,
        early: g.early_kind,
        late: g.late_kind,
        avg_ms: avg,
        std_ms: var.sqrt(),
        score: g.game_score,
        nps,
        hist: g.err_hist,
        plt_notes,
        plt_marks,
    }
}

pub fn enter_ending_summary(
    score: u32,
    accuracy: f32,
    max_combo: u32,
    num_of_notes: u32,
    counts: [u32; 4],
    early: u32,
    late: u32,
) {
    crate::companion_ui::notify_artwork_active(true);
    if let Ok(mut g) = state_lock().lock() {
        g.active = true;
        g.game_score = score;
        g.ending_summary = Some(EndingSummaryData {
            score,
            accuracy,
            max_combo,
            num_of_notes,
            counts,
            early,
            late,
            tournament: None,
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub fn enter_tournament_ending_summary(
    meta: TournamentEndingMeta,
    score: u32,
    accuracy: f32,
    max_combo: u32,
    num_of_notes: u32,
    counts: [u32; 4],
    early: u32,
    late: u32,
) {
    crate::companion_ui::notify_artwork_active(true);
    if let Ok(mut g) = state_lock().lock() {
        g.active = true;
        g.game_score = score;
        g.ending_summary = Some(EndingSummaryData {
            score,
            accuracy,
            max_combo,
            num_of_notes,
            counts,
            early,
            late,
            tournament: Some(meta),
        });
    }
}

pub fn clear_active_chart() {
    crate::companion_ui::notify_artwork_active(false);
    if let Ok(mut g) = state_lock().lock() {
        g.active = false;
        g.ending_summary = None;
        g.chart_name.clear();
        g.chart_id = None;
        g.chart_level.clear();
        g.chart_difficulty = 0.0;
        g.game_score = 0;
        g.chart_bg = None;
        g.notes.clear();
        g.multi_flags.clear();
        g.marks.clear();
        g.non_perfect_events.clear();
        g.flashes.clear();
        g.counts = [0; 4];
        g.early_kind = [0; 4];
        g.late_kind = [0; 4];
        g.err_hist = [0; 32];
        g.err_hist_fine = FineHist::default();
        g.err_sum_ms = 0.0;
        g.err_sq_sum_ms = 0.0;
        g.err_samples = 0;
        g.chart_time = 0.0;
        g.track_length = 0.0;
    }
}

pub fn reset_track() {
    if let Ok(mut g) = state_lock().lock() {
        g.marks.clear();
        g.non_perfect_events.clear();
        g.flashes.clear();
        g.counts = [0; 4];
        g.early_kind = [0; 4];
        g.late_kind = [0; 4];
        g.err_hist = [0; 32];
        g.err_hist_fine = FineHist::default();
        g.game_score = 0;
        g.err_sum_ms = 0.0;
        g.err_sq_sum_ms = 0.0;
        g.err_samples = 0;
        g.chart_time = 0.0;
    }
}

pub fn set_chart_notes(
    chart_name: String,
    chart_id: Option<i32>,
    chart_level: String,
    chart_difficulty: f32,
    track_length: f64,
    mut notes: Vec<ChartNoteEntry>,
) {
    notes.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(std::cmp::Ordering::Equal));
    let mut multi_flags = vec![false; notes.len()];
    for i in 0..notes.len() {
        let prev_same = i > 0 && (notes[i].time - notes[i - 1].time).abs() <= 0.002;
        let next_same = i + 1 < notes.len() && (notes[i + 1].time - notes[i].time).abs() <= 0.002;
        multi_flags[i] = prev_same || next_same;
    }
    let max_note_t = notes.iter().map(|n| n.end_time).fold(0.0f64, f64::max);
    let len = track_length.max(max_note_t).max(1.0);
    crate::companion_ui::notify_artwork_active(true);
    if let Ok(mut g) = state_lock().lock() {
        g.active = true;
        g.ending_summary = None;
        g.chart_name = chart_name;
        g.chart_id = chart_id;
        g.chart_level = chart_level;
        g.chart_difficulty = chart_difficulty;
        g.game_score = 0;
        g.track_length = len;
        g.notes = notes;
        g.multi_flags = multi_flags;
        g.marks.clear();
        g.non_perfect_events.clear();
        g.flashes.clear();
        g.counts = [0; 4];
        g.early_kind = [0; 4];
        g.late_kind = [0; 4];
        g.err_hist = [0; 32];
        g.err_hist_fine = FineHist::default();
        g.err_sum_ms = 0.0;
        g.err_sq_sum_ms = 0.0;
        g.err_samples = 0;
        g.chart_time = 0.0;
    }
}

/// Silently rebuilds PLT state up to `chart_time` from a slot's full judgement history.
/// Used on instant camera switching in Tournament Mode so PLT switches to the new player in 1 frame.
pub fn rebuild_from_judgements(
    chart_time: f64,
    game_score: u32,
    judgements: &[(f64, u8, f64, bool, u8)],
) {
    if !is_active() {
        return;
    }
    if let Ok(mut g) = state_lock().lock() {
        g.chart_time = chart_time;
        g.game_score = game_score;
        g.marks.clear();
        g.non_perfect_events.clear();
        g.flashes.clear();
        g.counts = [0; 4];
        g.early_kind = [0; 4];
        g.late_kind = [0; 4];
        g.err_hist = [0; 32];
        g.err_hist_fine = FineHist::default();
        g.err_sum_ms = 0.0;
        g.err_sq_sum_ms = 0.0;
        g.err_samples = 0;
        for &(hit_time, kind, diff_s, is_hold_head_only, _lane) in judgements {
            let k = (kind as usize).min(3);
            if !is_hold_head_only {
                g.counts[k] = g.counts[k].saturating_add(1);
                if k >= 1 {
                    g.non_perfect_events.push((hit_time, k as u8));
                }
            }
            if diff_s.is_nan() {
                continue;
            }
            let diff_ms = (diff_s * 1000.0) as f32;
            if kind <= 2 {
                if diff_s < 0.0 {
                    g.early_kind[k] = g.early_kind[k].saturating_add(1);
                } else if diff_s > 0.0 {
                    g.late_kind[k] = g.late_kind[k].saturating_add(1);
                }
                g.err_sum_ms += diff_ms as f64;
                g.err_sq_sum_ms += (diff_ms as f64) * (diff_ms as f64);
                g.err_samples += 1;
                let bin = (((ms_to_norm(diff_ms) + 1.0) * 0.5) * 32.0)
                    .floor()
                    .clamp(0.0, 31.0) as usize;
                g.err_hist[bin] = g.err_hist[bin].saturating_add(1);
                let bin_fine = (((ms_to_norm(diff_ms) + 1.0) * 0.5) * 96.0)
                    .floor()
                    .clamp(0.0, 95.0) as usize;
                g.err_hist_fine.0[bin_fine] = g.err_hist_fine.0[bin_fine].saturating_add(1);
            }
            g.marks.push_back(TrackJudgeMark {
                time: hit_time,
                kind,
                diff_ms,
            });
            while g.marks.len() > 600 {
                g.marks.pop_front();
            }
        }
    }
}

/// judgements entries: (hit_time, kind, diff_seconds_or_NaN, is_hold_head_only, lane)
pub fn push_frame(chart_time: f64, game_score: u32, _touches: &[(f32, f32)], judgements: &[(f64, u8, f64, bool, u8)]) {
    if !is_active() {
        return;
    }
    let now = Instant::now();
    if let Ok(mut g) = state_lock().lock() {
        g.chart_time = chart_time;
        g.game_score = game_score;
        g.flashes.retain(|f| now.duration_since(f.born).as_millis() < 240);
        for &(hit_time, kind, diff_s, is_hold_head_only, lane) in judgements {
            let k = (kind as usize).min(3);
            if !is_hold_head_only {
                g.counts[k] = g.counts[k].saturating_add(1);
                if k >= 1 {
                    g.non_perfect_events.push((hit_time, k as u8));
                }
            }
            if kind <= 2 {
                g.flashes.push(HitFlash {
                    lane: lane.min(3),
                    kind,
                    born: now,
                });
            }
            if diff_s.is_nan() {
                continue;
            }
            let diff_ms = (diff_s * 1000.0) as f32;
            // Track exact Early/Late for Perfect (0), Good (1), Bad (2) matching JudgeInner!
            if kind <= 2 {
                if diff_s < 0.0 {
                    g.early_kind[k] = g.early_kind[k].saturating_add(1);
                } else if diff_s > 0.0 {
                    g.late_kind[k] = g.late_kind[k].saturating_add(1);
                }
                g.err_sum_ms += diff_ms as f64;
                g.err_sq_sum_ms += (diff_ms as f64) * (diff_ms as f64);
                g.err_samples += 1;
                let bin = (((ms_to_norm(diff_ms) + 1.0) * 0.5) * 32.0)
                    .floor()
                    .clamp(0.0, 31.0) as usize;
                g.err_hist[bin] = g.err_hist[bin].saturating_add(1);
                let bin_fine = (((ms_to_norm(diff_ms) + 1.0) * 0.5) * 96.0)
                    .floor()
                    .clamp(0.0, 95.0) as usize;
                g.err_hist_fine.0[bin_fine] = g.err_hist_fine.0[bin_fine].saturating_add(1);
            }
            g.marks.push_back(TrackJudgeMark {
                time: hit_time,
                kind,
                diff_ms,
            });
            while g.marks.len() > 600 {
                g.marks.pop_front();
            }
        }
    }
}

#[cfg(not(windows))]
pub fn start_offscreen_worker() {}

#[cfg(windows)]
pub fn start_offscreen_worker() {
    win32::ensure_lyricify_resizer();
    if OFFSCREEN_WORKER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("phira-plt-offscreen".to_string())
        .spawn(win32::run_offscreen_worker);
}

#[cfg(not(windows))]
pub fn open_window() {}

#[cfg(windows)]
pub fn open_window() {
    win32::ensure_lyricify_resizer();
    if !WINDOW_OPEN.swap(true, Ordering::SeqCst) {
        let _ = std::thread::Builder::new()
            .name("phira-live-tap".to_string())
            .spawn(win32::run_window);
    }
}

#[cfg(not(windows))]
pub fn toggle_window() {}

#[cfg(windows)]
pub fn toggle_window() {
    if WINDOW_OPEN.load(Ordering::SeqCst) {
        WINDOW_OPEN.store(false, Ordering::SeqCst);
        return;
    }
    open_window();
}

#[cfg(windows)]
mod win32 {
    use super::*;
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    type HWND = *mut c_void;
    type HDC = *mut c_void;
    type HBRUSH = *mut c_void;
    type HBITMAP = *mut c_void;
    type HICON = *mut c_void;
    type HGDIOBJ = *mut c_void;
    type HINSTANCE = *mut c_void;
    type LRESULT = isize;
    type WPARAM = usize;
    type LPARAM = isize;
    type WNDPROC = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

    #[repr(C)]
    struct WNDCLASSW {
        style: u32,
        lpfn_wnd_proc: WNDPROC,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: HINSTANCE,
        h_icon: HICON,
        h_cursor: *mut c_void,
        hbr_background: HBRUSH,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
    }

    #[repr(C)]
    struct RECT {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct POINT {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct MSG {
        hwnd: HWND,
        message: u32,
        w_param: WPARAM,
        l_param: LPARAM,
        time: u32,
        pt: POINT,
    }

    #[repr(C)]
    struct PAINTSTRUCT {
        hdc: HDC,
        f_erase: i32,
        rc_paint: RECT,
        f_restore: i32,
        f_inc_update: i32,
        rgb_reserved: [u8; 32],
    }

    #[repr(C)]
    struct BITMAPINFOHEADER {
        bi_size: u32,
        bi_width: i32,
        bi_height: i32,
        bi_planes: u16,
        bi_bit_count: u16,
        bi_compression: u32,
        bi_size_image: u32,
        bi_x_pels_per_meter: i32,
        bi_y_pels_per_meter: i32,
        bi_clr_used: u32,
        bi_clr_important: u32,
    }

    #[repr(C)]
    struct ICONINFO {
        f_icon: i32,
        x_hotspot: u32,
        y_hotspot: u32,
        hbm_mask: HBITMAP,
        hbm_color: HBITMAP,
    }

    const WM_DESTROY: u32 = 0x0002;
    const WM_PAINT: u32 = 0x000F;
    const WM_CLOSE: u32 = 0x0010;
    const WM_ERASEBKGND: u32 = 0x0014;
    const WM_SETICON: u32 = 0x0080;
    const WM_NCHITTEST: u32 = 0x0084;
    const HTCAPTION: LRESULT = 2;
    const ICON_SMALL: usize = 0;
    const ICON_BIG: usize = 1;
    const WS_POPUP: u32 = 0x80000000;
    const WS_VISIBLE: u32 = 0x10000000;
    const SRCCOPY: u32 = 0x00CC0020;
    const PM_REMOVE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SW_RESTORE: i32 = 9;

    type WndEnumProc = unsafe extern "system" fn(HWND, LPARAM) -> i32;

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassW(wc: *const WNDCLASSW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            parent: HWND,
            menu: *mut c_void,
            inst: HINSTANCE,
            param: *mut c_void,
        ) -> HWND;
        fn PeekMessageW(msg: *mut MSG, hwnd: HWND, min: u32, max: u32, remove: u32) -> i32;
        fn TranslateMessage(msg: *const MSG) -> i32;
        fn DispatchMessageW(msg: *const MSG) -> LRESULT;
        fn DefWindowProcW(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT;
        fn SendMessageW(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT;
        fn PostQuitMessage(code: i32);
        fn DestroyWindow(hwnd: HWND) -> i32;
        fn InvalidateRect(hwnd: HWND, rect: *const RECT, erase: i32) -> i32;
        fn UpdateWindow(hwnd: HWND) -> i32;
        fn GetClientRect(hwnd: HWND, rect: *mut RECT) -> i32;
        fn BeginPaint(hwnd: HWND, ps: *mut PAINTSTRUCT) -> HDC;
        fn EndPaint(hwnd: HWND, ps: *const PAINTSTRUCT) -> i32;
        fn CreateIconIndirect(info: *const ICONINFO) -> HICON;
        fn DestroyIcon(icon: HICON) -> i32;
        fn EnumWindows(cb: WndEnumProc, lparam: LPARAM) -> i32;
        fn IsWindowVisible(hwnd: HWND) -> i32;
        fn IsIconic(hwnd: HWND) -> i32;
        fn ShowWindow(hwnd: HWND, cmd: i32) -> i32;
        fn GetWindowTextW(hwnd: HWND, buf: *mut u16, max_count: i32) -> i32;
        fn GetWindowRect(hwnd: HWND, rect: *mut RECT) -> i32;
        fn SetWindowPos(
            hwnd: HWND,
            insert_after: HWND,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(hdc: HDC) -> HDC;
        fn DeleteDC(hdc: HDC) -> i32;
        fn CreateDIBSection(
            hdc: HDC,
            bmi: *const BITMAPINFOHEADER,
            usage: u32,
            bits: *mut *mut c_void,
            section: *mut c_void,
            offset: u32,
        ) -> HBITMAP;
        fn CreateBitmap(w: i32, h: i32, planes: u32, bpp: u32, bits: *const c_void) -> HBITMAP;
        fn SelectObject(hdc: HDC, obj: HGDIOBJ) -> HGDIOBJ;
        fn DeleteObject(obj: HGDIOBJ) -> i32;
        fn GdiFlush() -> i32;
        fn BitBlt(
            dst: HDC,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            src: HDC,
            x1: i32,
            y1: i32,
            rop: u32,
        ) -> i32;
    }

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmFlush() -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> HINSTANCE;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn build_phira_hicon() -> HICON {
        let icon_opt = ICON_RGBA.get().and_then(|c| c.lock().ok().and_then(|g| g.clone()));
        let Some((rgba, w, h)) = icon_opt else {
            return null_mut();
        };
        if rgba.len() < (w * h * 4) as usize {
            return null_mut();
        }
        let bmi = BITMAPINFOHEADER {
            bi_size: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            bi_width: w as i32,
            bi_height: -(h as i32),
            bi_planes: 1,
            bi_bit_count: 32,
            bi_compression: 0,
            bi_size_image: 0,
            bi_x_pels_per_meter: 0,
            bi_y_pels_per_meter: 0,
            bi_clr_used: 0,
            bi_clr_important: 0,
        };
        let mut bits: *mut c_void = null_mut();
        let hbm_color = CreateDIBSection(null_mut(), &bmi, 0, &mut bits, null_mut(), 0);
        if hbm_color.is_null() || bits.is_null() {
            return null_mut();
        }
        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, (w * h * 4) as usize);
        for i in 0..(w * h) as usize {
            dst[i * 4] = rgba[i * 4 + 2];
            dst[i * 4 + 1] = rgba[i * 4 + 1];
            dst[i * 4 + 2] = rgba[i * 4];
            dst[i * 4 + 3] = rgba[i * 4 + 3];
        }
        let hbm_mask = CreateBitmap(w as i32, h as i32, 1, 1, null());
        let ii = ICONINFO {
            f_icon: 1,
            x_hotspot: 0,
            y_hotspot: 0,
            hbm_mask,
            hbm_color,
        };
        let icon = CreateIconIndirect(&ii);
        DeleteObject(hbm_color);
        DeleteObject(hbm_mask);
        icon
    }

    fn blend_rect(buf: &mut [u8], w: i32, h: i32, l: i32, t: i32, r: i32, b: i32, cr: u8, cg: u8, cb: u8, alpha: u8) {
        let x0 = l.clamp(0, w) as usize;
        let x1 = r.clamp(0, w) as usize;
        let y0 = t.clamp(0, h) as usize;
        let y1 = b.clamp(0, h) as usize;
        if x1 <= x0 || y1 <= y0 || alpha == 0 {
            return;
        }
        let stride = w as usize * 4;
        if alpha == 255 {
            for y in y0..y1 {
                let row = y * stride;
                for x in x0..x1 {
                    let i = row + x * 4;
                    buf[i] = cb;
                    buf[i + 1] = cg;
                    buf[i + 2] = cr;
                    buf[i + 3] = 255;
                }
            }
            return;
        }
        let a = alpha as u32;
        let ia = 255 - a;
        let sr = cr as u32 * a;
        let sg = cg as u32 * a;
        let sb = cb as u32 * a;
        for y in y0..y1 {
            let row = y * stride;
            for x in x0..x1 {
                let i = row + x * 4;
                buf[i] = ((buf[i] as u32 * ia + sb) >> 8) as u8;
                buf[i + 1] = ((buf[i + 1] as u32 * ia + sg) >> 8) as u8;
                buf[i + 2] = ((buf[i + 2] as u32 * ia + sr) >> 8) as u8;
                buf[i + 3] = 255;
            }
        }
    }

    #[inline]
    fn blend_px(buf: &mut [u8], w: i32, h: i32, x: i32, y: i32, cr: u8, cg: u8, cb: u8, alpha: u8) {
        if x < 0 || x >= w || y < 0 || y >= h || alpha == 0 {
            return;
        }
        let i = (y as usize * w as usize + x as usize) * 4;
        if alpha == 255 {
            buf[i] = cb;
            buf[i + 1] = cg;
            buf[i + 2] = cr;
            buf[i + 3] = 255;
        } else {
            let a = alpha as u32;
            let ia = 255 - a;
            buf[i] = ((buf[i] as u32 * ia + cb as u32 * a) >> 8) as u8;
            buf[i + 1] = ((buf[i + 1] as u32 * ia + cg as u32 * a) >> 8) as u8;
            buf[i + 2] = ((buf[i + 2] as u32 * ia + cr as u32 * a) >> 8) as u8;
            buf[i + 3] = 255;
        }
    }

    /// Subpixel anti-aliased circle with smooth radial falloff
    fn aa_circle(buf: &mut [u8], w: i32, h: i32, cx: f32, cy: f32, rad: f32, cr: u8, cg: u8, cb: u8, max_alpha: u8) {
        let x0 = (cx - rad - 1.5).floor() as i32;
        let x1 = (cx + rad + 1.5).ceil() as i32;
        let y0 = (cy - rad - 1.5).floor() as i32;
        let y1 = (cy + rad + 1.5).ceil() as i32;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                let d = (dx * dx + dy * dy).sqrt();
                let cov = (rad + 0.75 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    blend_px(buf, w, h, x, y, cr, cg, cb, (max_alpha as f32 * cov) as u8);
                }
            }
        }
    }

    /// Xiaolin Wu anti-aliased line
    fn aa_line(buf: &mut [u8], w: i32, h: i32, mut x0: f32, mut y0: f32, mut x1: f32, mut y1: f32, cr: u8, cg: u8, cb: u8, alpha: u8) {
        let steep = (y1 - y0).abs() > (x1 - x0).abs();
        if steep {
            std::mem::swap(&mut x0, &mut y0);
            std::mem::swap(&mut x1, &mut y1);
        }
        if x0 > x1 {
            std::mem::swap(&mut x0, &mut x1);
            std::mem::swap(&mut y0, &mut y1);
        }
        let dx = x1 - x0;
        let dy = y1 - y0;
        let grad = if dx.abs() < 1e-4 { 0.0 } else { dy / dx };
        let ix0 = x0.round() as i32;
        let ix1 = x1.round() as i32;
        let mut intery = y0 + grad * (ix0 as f32 - x0);
        for x in ix0..=ix1 {
            let iy = intery.floor() as i32;
            let frac = intery - iy as f32;
            let a0 = ((1.0 - frac) * alpha as f32) as u8;
            let a1 = (frac * alpha as f32) as u8;
            if steep {
                blend_px(buf, w, h, iy, x, cr, cg, cb, a0);
                blend_px(buf, w, h, iy + 1, x, cr, cg, cb, a1);
            } else {
                blend_px(buf, w, h, x, iy, cr, cg, cb, a0);
                blend_px(buf, w, h, x, iy + 1, cr, cg, cb, a1);
            }
            intery += grad;
        }
    }

    /// 4x4 supersampled anti-aliased convex polygon (eliminates all jagged edges on slanted bars, diamonds, arrows!)
    fn aa_poly(buf: &mut [u8], w: i32, h: i32, pts: &[(f32, f32)], cr: u8, cg: u8, cb: u8, alpha: u8) {
        if pts.len() < 3 {
            return;
        }
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for &(px, py) in pts {
            min_x = min_x.min(px);
            max_x = max_x.max(px);
            min_y = min_y.min(py);
            max_y = max_y.max(py);
        }
        let x0 = (min_x.floor() as i32).max(0);
        let x1 = (max_x.ceil() as i32).min(w - 1);
        let y0 = (min_y.floor() as i32).max(0);
        let y1 = (max_y.ceil() as i32).min(h - 1);
        let offsets = [0.125f32, 0.375, 0.625, 0.875];
        for y in y0..=y1 {
            for x in x0..=x1 {
                let mut hits = 0u32;
                for &oy in &offsets {
                    let sy = y as f32 + oy;
                    for &ox in &offsets {
                        let sx = x as f32 + ox;
                        let mut pos = 0u32;
                        let mut neg = 0u32;
                        for i in 0..pts.len() {
                            let (ax, ay) = pts[i];
                            let (bx, by) = pts[(i + 1) % pts.len()];
                            let cross = (bx - ax) * (sy - ay) - (by - ay) * (sx - ax);
                            if cross >= 0.0 {
                                pos += 1;
                            }
                            if cross <= 0.0 {
                                neg += 1;
                            }
                        }
                        if pos == pts.len() as u32 || neg == pts.len() as u32 {
                            hits += 1;
                        }
                    }
                }
                if hits > 0 {
                    let a = ((hits as f32 / 16.0) * alpha as f32) as u8;
                    blend_px(buf, w, h, x, y, cr, cg, cb, a);
                }
            }
        }
    }

    /// Soft alpha-blended diamond burst (Phigros Hit-Flash effect) directly into BGRA buffer!
    fn blend_diamond(buf: &mut [u8], w: i32, h: i32, cx: i32, cy: i32, rad: i32, cr: u8, cg: u8, cb: u8, max_alpha: u8) {
        if rad <= 1 || max_alpha == 0 {
            return;
        }
        let y0 = (cy - rad).max(0);
        let y1 = (cy + rad).min(h - 1);
        let stride = w as usize * 4;
        for y in y0..=y1 {
            let dy = (y - cy).abs();
            let span = rad - dy;
            let x0 = (cx - span).max(0);
            let x1 = (cx + span).min(w - 1);
            let row = y as usize * stride;
            for x in x0..=x1 {
                let d = (x - cx).abs() + dy;
                // Hollow glowing ring + bright core
                let falloff = ((rad - d) as f32 / rad as f32).clamp(0.0, 1.0);
                let a = (max_alpha as f32 * falloff) as u32;
                let ia = 255 - a;
                let i = row + x as usize * 4;
                buf[i] = ((buf[i] as u32 * ia + cb as u32 * a) >> 8) as u8;
                buf[i + 1] = ((buf[i + 1] as u32 * ia + cg as u32 * a) >> 8) as u8;
                buf[i + 2] = ((buf[i + 2] as u32 * ia + cr as u32 * a) >> 8) as u8;
                buf[i + 3] = 255;
            }
        }
    }

    fn blit_blurred_bg(buf: &mut [u8], w: i32, h: i32, bg: Option<&CachedBg>) {
        let wu = w as usize;
        let hu = h as usize;
        if let Some(bg) = bg {
            let bw = bg.bw as usize;
            let bh = bg.bh as usize;
            let src = &bg.rgb;
            for y in 0..hu {
                let fy = (y as f32 / hu.max(1) as f32) * (bh - 1) as f32;
                let y0 = fy as usize;
                let y1 = (y0 + 1).min(bh - 1);
                let ty = ((fy - y0 as f32) * 256.0) as u32;
                let ity = 256 - ty;
                let row = y * wu * 4;
                for x in 0..wu {
                    let fx = (x as f32 / wu.max(1) as f32) * (bw - 1) as f32;
                    let x0 = fx as usize;
                    let x1 = (x0 + 1).min(bw - 1);
                    let tx = ((fx - x0 as f32) * 256.0) as u32;
                    let itx = 256 - tx;

                    let i00 = (y0 * bw + x0) * 3;
                    let i10 = (y0 * bw + x1) * 3;
                    let i01 = (y1 * bw + x0) * 3;
                    let i11 = (y1 * bw + x1) * 3;

                    let r = ((src[i00] as u32 * itx + src[i10] as u32 * tx) * ity
                        + (src[i01] as u32 * itx + src[i11] as u32 * tx) * ty)
                        >> 16;
                    let g = ((src[i00 + 1] as u32 * itx + src[i10 + 1] as u32 * tx) * ity
                        + (src[i01 + 1] as u32 * itx + src[i11 + 1] as u32 * tx) * ty)
                        >> 16;
                    let b = ((src[i00 + 2] as u32 * itx + src[i10 + 2] as u32 * tx) * ity
                        + (src[i01 + 2] as u32 * itx + src[i11 + 2] as u32 * tx) * ty)
                        >> 16;
                    let out = row + x * 4;
                    buf[out] = b as u8;
                    buf[out + 1] = g as u8;
                    buf[out + 2] = r as u8;
                    buf[out + 3] = 255;
                }
            }
        } else {
            blend_rect(buf, w, h, 0, 0, w, h, 14, 18, 28, 255);
        }
    }

    fn blit_thumb_aspect(buf: &mut [u8], w: i32, h: i32, dx: i32, dy: i32, dw: i32, dh: i32, bg: &CachedBg) {
        crate::companion_ui::blit_bgra_scaled(buf, w, h, dx, dy, dw, dh, &bg.thumb_bgra, bg.tw, bg.th);
    }

    /// Soft horizontal fade-out along the left and right edges of a panel by blending back
    /// toward the frosted panel backdrop (bg_pixels tinted with dark glass).
    fn feather_panel_edges(
        pixels: &mut [u8],
        bg_pixels: &[u8],
        w: i32,
        h: i32,
        x0: i32,
        x1: i32,
        y0: i32,
        y1: i32,
        fade_w: i32,
        tint_a: u32,
    ) {
        let x0 = x0.max(0);
        let x1 = x1.min(w);
        let y0 = y0.max(0);
        let y1 = y1.min(h);
        let fw = fade_w.min((x1 - x0) / 3).max(1);
        let stride = w as usize * 4;
        let inv_tint = 255 - tint_a;
        for y in y0..y1 {
            let row = y as usize * stride;
            // Left feather
            for dx in 0..fw {
                let t = 1.0 - (dx as f32 / fw as f32);
                let a = (t * t * 235.0) as u32;
                let inv = 255 - a;
                let idx = row + (x0 + dx) as usize * 4;
                let tb = (bg_pixels[idx] as u32 * inv_tint + 24 * tint_a) / 255;
                let tg = (bg_pixels[idx + 1] as u32 * inv_tint + 14 * tint_a) / 255;
                let tr = (bg_pixels[idx + 2] as u32 * inv_tint + 10 * tint_a) / 255;
                pixels[idx] = ((pixels[idx] as u32 * inv + tb * a) / 255) as u8;
                pixels[idx + 1] = ((pixels[idx + 1] as u32 * inv + tg * a) / 255) as u8;
                pixels[idx + 2] = ((pixels[idx + 2] as u32 * inv + tr * a) / 255) as u8;
            }
            // Right feather
            for dx in 0..fw {
                let t = 1.0 - (dx as f32 / fw as f32);
                let a = (t * t * 235.0) as u32;
                let inv = 255 - a;
                let idx = row + (x1 - 1 - dx) as usize * 4;
                let tb = (bg_pixels[idx] as u32 * inv_tint + 24 * tint_a) / 255;
                let tg = (bg_pixels[idx + 1] as u32 * inv_tint + 14 * tint_a) / 255;
                let tr = (bg_pixels[idx + 2] as u32 * inv_tint + 10 * tint_a) / 255;
                pixels[idx] = ((pixels[idx] as u32 * inv + tb * a) / 255) as u8;
                pixels[idx + 1] = ((pixels[idx + 1] as u32 * inv + tg * a) / 255) as u8;
                pixels[idx + 2] = ((pixels[idx + 2] as u32 * inv + tr * a) / 255) as u8;
            }
        }
    }

    fn fmt_mmss_2(sec: f64) -> String {
        let s = sec.max(0.0);
        let mins = (s / 60.0).floor() as u64;
        let rem = s - (mins as f64) * 60.0;
        format!("{}:{:05.2}", mins, rem)
    }

    struct SurfaceCache {
        w: i32,
        h: i32,
        mem_dc: HDC,
        dib: HBITMAP,
        old_bmp: HGDIOBJ,
        bits: *mut u8,
        bg_ver: u64,
        bg_pixels: Vec<u8>,
        thumb: Option<(u32, u32, Vec<u8>)>,
    }

    impl SurfaceCache {
        unsafe fn ensure(&mut self, w: i32, h: i32) {
            if self.w == w && self.h == h && !self.dib.is_null() {
                return;
            }
            self.destroy();
            let mem_dc = CreateCompatibleDC(null_mut());
            let bmi = BITMAPINFOHEADER {
                bi_size: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                bi_width: w,
                bi_height: -h,
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: 0,
                bi_size_image: 0,
                bi_x_pels_per_meter: 0,
                bi_y_pels_per_meter: 0,
                bi_clr_used: 0,
                bi_clr_important: 0,
            };
            let mut bits: *mut c_void = null_mut();
            let dib = CreateDIBSection(mem_dc, &bmi, 0, &mut bits, null_mut(), 0);
            let old_bmp = SelectObject(mem_dc, dib);
            self.w = w;
            self.h = h;
            self.mem_dc = mem_dc;
            self.dib = dib;
            self.old_bmp = old_bmp;
            self.bits = bits as *mut u8;
            self.bg_ver = u64::MAX;
            self.bg_pixels = vec![0u8; (w * h * 4) as usize];
            self.thumb = None;
        }

        unsafe fn destroy(&mut self) {
            if !self.dib.is_null() {
                SelectObject(self.mem_dc, self.old_bmp);
                DeleteObject(self.dib);
                DeleteDC(self.mem_dc);
                self.dib = null_mut();
                self.mem_dc = null_mut();
                self.bits = null_mut();
            }
        }
    }

    impl Default for SurfaceCache {
        fn default() -> Self {
            Self {
                w: 0,
                h: 0,
                mem_dc: null_mut(),
                dib: null_mut(),
                old_bmp: null_mut(),
                bits: null_mut(),
                bg_ver: u64::MAX,
                bg_pixels: Vec::new(),
                thumb: None,
            }
        }
    }

    impl Drop for SurfaceCache {
        fn drop(&mut self) {
            unsafe { self.destroy() };
        }
    }

    unsafe fn render_into_surface(surf: &mut SurfaceCache, w: i32, h: i32) {
        if w <= 20 || h <= 20 {
            return;
        }
        surf.ensure(w, h);
        if surf.bits.is_null() {
            return;
        }

        let now_inst = Instant::now();
        let (
            active,
            chart_name,
            chart_id,
            chart_level,
            chart_diff,
            game_score,
            track_len,
            notes,
            multi_flags,
            marks,
            flashes,
            counts,
            early_k,
            late_k,
            err_hist,
            err_hist_fine,
            avg_ms,
            std_ms,
            now_t,
            bg_opt,
            ending_summary,
            non_perfect_events,
        ) = if let Ok(g) = state_lock().lock() {
            let n = g.err_samples.max(1) as f64;
            let avg = if g.err_samples > 0 { g.err_sum_ms / n } else { 0.0 };
            let var = if g.err_samples > 0 {
                (g.err_sq_sum_ms / n - avg * avg).max(0.0)
            } else {
                0.0
            };
            let bg = if g.active {
                g.chart_bg.clone().or_else(|| g.preview_bg.clone()).or_else(|| g.idle_bg.clone())
            } else {
                g.preview_bg.clone().or_else(|| g.idle_bg.clone())
            };
            let active_flashes: Vec<HitFlash> = g
                .flashes
                .iter()
                .copied()
                .filter(|f| now_inst.duration_since(f.born).as_millis() < 240)
                .collect();
            (
                g.active,
                g.chart_name.clone(),
                g.chart_id,
                g.chart_level.clone(),
                g.chart_difficulty,
                g.game_score,
                g.track_length,
                g.notes.clone(),
                g.multi_flags.clone(),
                g.marks.iter().copied().collect::<Vec<_>>(),
                active_flashes,
                g.counts,
                g.early_kind,
                g.late_kind,
                g.err_hist,
                g.err_hist_fine.0,
                avg,
                var.sqrt(),
                g.chart_time,
                bg,
                g.ending_summary,
                g.non_perfect_events.clone(),
            )
        } else {
            (
                false,
                String::new(),
                None,
                String::new(),
                0.0,
                0,
                0.0,
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                [0; 4],
                [0; 4],
                [0; 4],
                [0; 32],
                [0; 96],
                0.0,
                0.0,
                0.0,
                None,
                None,
                Vec::new(),
            )
        };

        // Sample PLT's exact top slice [0..3072, 0..400] from the shared 3072x2160 blurred canvas
        // so in idle mode PL+PLT+PLM share one seamless background, and in gameplay PLT+PLM merge seamlessly!
        let cur_ver = crate::companion_ui::shared_artwork_version();
        if surf.bg_ver != cur_ver || surf.bg_pixels.len() != (w * h * 4) as usize {
            let (ver, bg, thumb) = crate::companion_ui::sample_shared_canvas_bgra(
                w,
                h,
                0.0,
                0.0,
                1.0,
                400.0 / 2160.0,
            );
            surf.bg_pixels = bg;
            surf.thumb = thumb;
            surf.bg_ver = ver;
        }
        let byte_len = (w * h * 4) as usize;
        let pixels = std::slice::from_raw_parts_mut(surf.bits, byte_len);
        pixels.copy_from_slice(&surf.bg_pixels);

        let sh = (h as f32 / 200.0).clamp(0.6, 8.0);
        let sw = (w as f32 / 1536.0).clamp(0.5, 8.0);
        let s_ui = sh.min(sw * 1.15).max(0.75);
        let sx = |v: f32| -> i32 { (v * s_ui).round().max(1.0) as i32 };
        let sy = |v: f32| -> i32 { (v * sh).round().max(1.0) as i32 };
        let px1 = (sh * 0.5).round().max(1.0) as i32; // 1 physical pixel under 2x SSAA

        use crate::companion_ui::{
            draw_slanted_bar, draw_text_line, ellipsize_text, measure_text_px, FontRole,
        };

        // ===== MINIMALIST IDLE / TOURNAMENT PRE-MATCH WAITING MODE (!active) =====
        if !active {
            static START_INST: OnceCell<Instant> = OnceCell::new();
            let t_sec = START_INST.get_or_init(Instant::now).elapsed().as_secs_f32();
            let pulse = 0.5 + 0.5 * (t_sec * 2.2).sin();

            // Subtle dark frosted glass veil + delicate hairline borders
            blend_rect(pixels, w, h, 0, 0, w, h, 8, 12, 20, 146);
            blend_rect(pixels, w, h, 0, 0, w, px1, 255, 255, 255, 28);
            blend_rect(pixels, w, h, 0, h - px1, w, h, 255, 255, 255, 22);

            // Dedicated Non-Redundant Tournament Pre-Match Data UI (Song identity lives exclusively on PL below!)
            if crate::mirror::host_tournament_mode() {
                if let Some(brief) = crate::mirror::get_tournament_chart_briefing() {
                    let cx = w / 2;
                    let bar_h = sy(2.2).max(2);
                    let bar_half = ((w as f32 * (0.16 + 0.10 * pulse)).round() as i32).max(60);
                    blend_rect(pixels, w, h, 0, 0, w, bar_h, 255, 255, 255, 20);
                    blend_rect(pixels, w, h, cx - bar_half, 0, cx + bar_half, bar_h, 88, 218, 255, (135.0 + 110.0 * pulse) as u8);

                    let pad_x = sx(22.0);
                    let pad_y = sy(14.0);
                    let card_y0 = pad_y;
                    let card_y1 = h - pad_y;
                    let gap = sx(16.0);
                    let inner_w = (w - pad_x * 2 - gap).max(sx(400.0));
                    let left_w = (inner_w as f32 * 0.30).round() as i32;
                    let right_w = (inner_w - left_w).max(sx(240.0));

                    let x_left = pad_x;
                    let x_right = x_left + left_w + gap;

                    let draw_card = |buf: &mut [u8], x0: i32, pw: i32| {
                        blend_rect(buf, w, h, x0, card_y0, x0 + pw, card_y1, 7, 11, 20, 152);
                        blend_rect(buf, w, h, x0, card_y0, x0 + pw, card_y0 + px1, 255, 255, 255, 28);
                        blend_rect(buf, w, h, x0, card_y1 - px1, x0 + pw, card_y1, 255, 255, 255, 18);
                        blend_rect(buf, w, h, x0, card_y0, x0 + px1, card_y1, 255, 255, 255, 16);
                        blend_rect(buf, w, h, x0 + pw - px1, card_y0, x0 + pw, card_y1, 255, 255, 255, 16);
                    };

                    // --- Card 1 (Left 30%): Note Counts & Composition ---
                    draw_card(pixels, x_left, left_w);
                    draw_slanted_bar(
                        pixels,
                        w,
                        h,
                        (x_left + sx(12.0)) as f32,
                        (card_y0 + sy(12.0)) as f32,
                        (card_y0 + sy(28.0)) as f32,
                        sx(4.0) as f32,
                        sx(5.5) as f32,
                        (255, 224, 118, 248),
                    );
                    draw_text_line(
                        pixels,
                        w,
                        h,
                        FontRole::Bold,
                        sx(14.0) as f32,
                        (x_left + sx(26.0)) as f32,
                        (card_y0 + sy(20.0)) as f32,
                        "谱面数据",
                        (244, 248, 255, 252),
                        false,
                        true,
                    );

                    let top_stat_y = (card_y0 + sy(56.0)) as f32;
                    draw_text_line(
                        pixels,
                        w,
                        h,
                        FontRole::Bold,
                        sx(21.0) as f32,
                        (x_left + sx(16.0)) as f32,
                        top_stat_y,
                        &format!("物量 {}", brief.total_notes),
                        (255, 255, 255, 255),
                        true,
                        true,
                    );
                    crate::companion_ui::draw_text_right(
                        pixels,
                        w,
                        h,
                        FontRole::Regular,
                        sx(14.0) as f32,
                        (x_left + left_w - sx(16.0)) as f32,
                        top_stat_y,
                        &format!("多押 {}", brief.chord_notes),
                        (255, 224, 128, 242),
                        true,
                        true,
                    );

                    let bar_x0 = x_left + sx(16.0);
                    let bar_x1 = x_left + left_w - sx(16.0);
                    let bar_w_tot = (bar_x1 - bar_x0).max(20);
                    let bar_y0 = card_y0 + sy(82.0);
                    let bar_y1 = bar_y0 + sy(12.0);
                    blend_rect(pixels, w, h, bar_x0, bar_y0, bar_x1, bar_y1, 255, 255, 255, 20);
                    let tot_n = brief.total_notes.max(1) as f32;
                    let seg_cols = [
                        (96, 212, 255),
                        (128, 176, 255),
                        (255, 224, 118),
                        (255, 118, 168),
                    ];
                    let mut sx_cur = bar_x0;
                    for ti in 0..4 {
                        if brief.type_counts[ti] == 0 {
                            continue;
                        }
                        let sw_seg = if ti == 3 {
                            (bar_x1 - sx_cur).max(0)
                        } else {
                            ((brief.type_counts[ti] as f32 / tot_n) * bar_w_tot as f32).round() as i32
                        };
                        let (r, g_c, b) = seg_cols[ti];
                        blend_rect(pixels, w, h, sx_cur, bar_y0, (sx_cur + sw_seg).min(bar_x1), bar_y1, r, g_c, b, 234);
                        sx_cur = (sx_cur + sw_seg).min(bar_x1);
                    }

                    let comp_str = format!(
                        "TAP {}   HOLD {}   DRAG {}   FLICK {}",
                        brief.type_counts[0], brief.type_counts[1], brief.type_counts[2], brief.type_counts[3]
                    );
                    draw_text_line(
                        pixels,
                        w,
                        h,
                        FontRole::Phigros,
                        sx(13.0) as f32,
                        (x_left + sx(16.0)) as f32,
                        (card_y0 + sy(116.0)) as f32,
                        &comp_str,
                        (218, 232, 250, 245),
                        true,
                        true,
                    );

                    draw_text_line(
                        pixels,
                        w,
                        h,
                        FontRole::Bold,
                        sx(13.5) as f32,
                        (x_left + sx(16.0)) as f32,
                        (card_y1 - sy(20.0)) as f32,
                        &format!("峰值 {} NPS", brief.peak_nps),
                        (112, 238, 178, 248),
                        true,
                        true,
                    );
                    crate::companion_ui::draw_text_right(
                        pixels,
                        w,
                        h,
                        FontRole::Bold,
                        sx(13.5) as f32,
                        (x_left + left_w - sx(16.0)) as f32,
                        (card_y1 - sy(20.0)) as f32,
                        &format!("均值 {:.2} NPS", brief.avg_nps),
                        (176, 206, 242, 240),
                        true,
                        true,
                    );

                    // --- Card 2 (Right 70%): Expansive Full-Song NPS Curve ---
                    draw_card(pixels, x_right, right_w);
                    draw_slanted_bar(
                        pixels,
                        w,
                        h,
                        (x_right + sx(12.0)) as f32,
                        (card_y0 + sy(12.0)) as f32,
                        (card_y0 + sy(28.0)) as f32,
                        sx(4.0) as f32,
                        sx(5.5) as f32,
                        (104, 238, 174, 248),
                    );
                    draw_text_line(
                        pixels,
                        w,
                        h,
                        FontRole::Bold,
                        sx(14.0) as f32,
                        (x_right + sx(26.0)) as f32,
                        (card_y0 + sy(20.0)) as f32,
                        "音符密度 (NPS)",
                        (244, 248, 255, 252),
                        false,
                        true,
                    );

                    let gx0 = x_right + sx(18.0);
                    let gx1 = x_right + right_w - sx(18.0);
                    let gw = (gx1 - gx0).max(60);
                    let gy0 = card_y0 + sy(38.0);
                    let gy1 = card_y1 - sy(26.0);
                    let gh = (gy1 - gy0).max(30);
                    blend_rect(pixels, w, h, gx0, gy0, gx1, gy1, 4, 8, 16, 140);
                    let max_d = brief
                        .density_bins
                        .iter()
                        .copied()
                        .fold(1.0f32, f32::max)
                        .max(brief.peak_nps as f32 * 0.75)
                        .max(1.0);
                    let avg_y = gy1 - (((brief.avg_nps / max_d).clamp(0.0, 1.0)) * (gh - sy(6.0)) as f32).round() as i32;
                    blend_rect(pixels, w, h, gx0, avg_y.clamp(gy0, gy1 - px1), gx1, (avg_y + px1).clamp(gy0 + px1, gy1), 132, 214, 255, 58);
                    blend_rect(pixels, w, h, gx0, gy1 - px1, gx1, gy1, 255, 255, 255, 48);

                    let n_bins = brief.density_bins.len().max(1);
                    let bar_gap = (px1 / 2).max(1);
                    for (bi, &nps_v) in brief.density_bins.iter().enumerate() {
                        if nps_v <= 0.01 {
                            continue;
                        }
                        let ratio = (nps_v / max_d).clamp(0.0, 1.0);
                        let bh = (ratio * (gh - sy(6.0)) as f32).round().max(2.0) as i32;
                        let bx0 = gx0 + (bi as i32 * gw) / n_bins as i32 + bar_gap / 2;
                        let bx1 = (gx0 + ((bi as i32 + 1) * gw) / n_bins as i32 - bar_gap / 2).max(bx0 + 1);
                        let (r, g_c, b) = if ratio >= 0.82 {
                            (255, 118, 158)
                        } else if ratio >= 0.52 {
                            (255, 222, 112)
                        } else {
                            (88, 212, 255)
                        };
                        blend_rect(pixels, w, h, bx0, gy1 - bh, bx1, gy1 - px1, r, g_c, b, 226);
                        blend_rect(pixels, w, h, bx0, gy1 - bh, bx1, (gy1 - bh + px1 * 2).min(gy1), 255, 255, 255, 105);
                    }

                    let tot_s = brief.track_length as u32;
                    let mid_s = tot_s / 2;
                    let tick_y = (gy1 + sy(13.0)) as f32;
                    let tick_px = sx(10.5) as f32;
                    let tcol = (156, 176, 204, 225);
                    draw_text_line(pixels, w, h, FontRole::Phigros, tick_px, gx0 as f32, tick_y, "0:00", tcol, false, true);
                    crate::companion_ui::draw_text_center(
                        pixels,
                        w,
                        h,
                        FontRole::Phigros,
                        tick_px,
                        (gx0 + gw / 2) as f32,
                        tick_y,
                        &format!("{}:{:02}", mid_s / 60, mid_s % 60),
                        tcol,
                        false,
                        true,
                    );
                    crate::companion_ui::draw_text_right(
                        pixels,
                        w,
                        h,
                        FontRole::Phigros,
                        tick_px,
                        gx1 as f32,
                        tick_y,
                        &format!("{}:{:02}", tot_s / 60, tot_s % 60),
                        tcol,
                        false,
                        true,
                    );
                    return;
                }
            }

            // Soft breathing horizontal accent light bar at TOP of PLT
            let connected = crate::mirror::get_connected_peer().is_some()
                || (crate::mirror::host_tournament_mode() && !crate::mirror::list_hub_clients().is_empty());
            let (br, bg_c, bb) = if connected { (90, 232, 160) } else { (255, 212, 96) };
            let bar_half = ((w as f32 * (0.12 + 0.08 * pulse)).round() as i32).max(40);
            let cx = w / 2;
            let bar_h = sy(2.0).max(2);
            blend_rect(pixels, w, h, 0, 0, w, bar_h, 255, 255, 255, 18);
            blend_rect(pixels, w, h, cx - bar_half, 0, cx + bar_half, bar_h, br, bg_c, bb, (115.0 + 110.0 * pulse) as u8);

            let title_px = sx(23.0) as f32;
            let sub_px = sx(14.5) as f32;
            let title_str = "Phira Live Tap";
            let title_w = measure_text_px(FontRole::Bold, title_px, title_str, false);

            let (status_str, status_rgba, status_tag) = if crate::mirror::host_tournament_mode() {
                let n = crate::mirror::list_hub_clients().len();
                if n > 0 {
                    ("等待选择谱面".to_string(), (110, 242, 168, 245), None)
                } else {
                    ("等待设备连接".to_string(), (255, 214, 108, 240), None)
                }
            } else if let Some(peer) = crate::mirror::get_connected_peer() {
                let s = crate::mirror::get_peer_status()
                    .filter(|st| !st.trim().is_empty())
                    .unwrap_or_else(|| format!("已连接到 {peer}"));
                (s, (110, 242, 168, 245), crate::mirror::get_peer_status_tag())
            } else {
                ("正在等待连接".to_string(), (255, 214, 108, 240), None)
            };
            let status_w = measure_text_px(FontRole::Regular, sub_px, &status_str, false);
            let tag_gap = sx(9.0) as f32;
            let tag_w = status_tag
                .as_deref()
                .map(|t| measure_text_px(FontRole::Phigros, sub_px * 0.94, t, false))
                .unwrap_or(0.0);
            let total_sub_w = if tag_w > 0.0 { status_w + tag_gap + tag_w } else { status_w };

            let title_cy = (h as f32) * 0.40;
            let sub_cy = (h as f32) * 0.65;

            // Slanted `/` Phigros accent bar beside centered title
            let skew = sx(6.5) as f32;
            let bar_w = sx(4.2) as f32;
            let ax = (cx as f32) - title_w * 0.5 - sx(16.0) as f32;
            draw_slanted_bar(
                pixels,
                w,
                h,
                ax,
                title_cy - title_px * 0.44,
                title_cy + title_px * 0.44,
                bar_w,
                skew,
                (br, bg_c, bb, (195.0 + 55.0 * pulse) as u8),
            );

            draw_text_line(
                pixels,
                w,
                h,
                FontRole::Bold,
                title_px,
                (cx as f32) - title_w * 0.5,
                title_cy,
                title_str,
                (246, 250, 255, 255),
                false,
                true,
            );
            let sub_x = (cx as f32) - total_sub_w * 0.5;
            draw_text_line(pixels, w, h, FontRole::Regular, sub_px, sub_x, sub_cy, &status_str, status_rgba, false, true);
            if let Some(tag) = status_tag.as_deref() {
                draw_text_line(
                    pixels,
                    w,
                    h,
                    FontRole::Phigros,
                    sub_px * 0.94,
                    sub_x + status_w + tag_gap,
                    sub_cy,
                    tag,
                    (154, 168, 190, 230),
                    false,
                    true,
                );
            }
            return;
        }

        // ===== ENDING SUMMARY MODE: non-redundant deep analytics + dedicated large offset histogram =====
        if let Some(sum) = ending_summary {
            static END_INST: OnceCell<Instant> = OnceCell::new();
            let t_sec = END_INST.get_or_init(Instant::now).elapsed().as_secs_f32();
            let pulse = 0.5 + 0.5 * (t_sec * 2.2).sin();

            // Match gameplay frosted glass veil (alpha 96) so PLT + PLM share one unbroken backdrop!
            blend_rect(pixels, w, h, 0, 0, w, h, 8, 12, 20, 96);
            // Top breathing accent light bar (gold for Tournament #1, cyan otherwise)
            let cx = w / 2;
            let bar_h = sy(2.2).max(2);
            let bar_half = ((w as f32 * (0.16 + 0.10 * pulse)).round() as i32).max(60);
            let (top_r, top_g, top_b) = if sum.tournament.is_some_and(|tm| tm.round_rank == 1) {
                (255, 218, 98)
            } else {
                (82, 214, 255)
            };
            blend_rect(pixels, w, h, 0, 0, w, bar_h, 255, 255, 255, 22);
            blend_rect(pixels, w, h, cx - bar_half, 0, cx + bar_half, bar_h, top_r, top_g, top_b, (135.0 + 115.0 * pulse) as u8);
            blend_rect(pixels, w, h, 0, h - px1, w, h, 255, 255, 255, 20);

            let pad_x = sx(22.0);
            let pad_y = sy(14.0);
            let card_y0 = pad_y;
            let card_y1 = h - pad_y;
            let gap = sx(14.0);
            let inner_w = (w - pad_x * 2 - gap * 2).max(sx(400.0));
            let left_w = (inner_w as f32 * 0.27).round() as i32;
            let mid_w = (inner_w as f32 * 0.43).round() as i32;
            let right_w = (inner_w - left_w - mid_w).max(sx(180.0));

            let x_left = pad_x;
            let x_mid = x_left + left_w + gap;
            let x_right = x_mid + mid_w + gap;

            let draw_panel = |buf: &mut [u8], x0: i32, pw: i32| {
                blend_rect(buf, w, h, x0, card_y0, x0 + pw, card_y1, 7, 11, 20, 148);
                blend_rect(buf, w, h, x0, card_y0, x0 + pw, card_y0 + px1, 255, 255, 255, 28);
                blend_rect(buf, w, h, x0, card_y1 - px1, x0 + pw, card_y1, 255, 255, 255, 18);
                blend_rect(buf, w, h, x0, card_y0, x0 + px1, card_y1, 255, 255, 255, 16);
                blend_rect(buf, w, h, x0 + pw - px1, card_y0, x0 + pw, card_y1, 255, 255, 255, 16);
            };

            // ----- PANEL 1 (Left): TIMING STATS -----
            draw_panel(pixels, x_left, left_w);
            draw_slanted_bar(
                pixels,
                w,
                h,
                (x_left + sx(12.0)) as f32,
                (card_y0 + sy(12.0)) as f32,
                (card_y0 + sy(28.0)) as f32,
                sx(4.0) as f32,
                sx(5.5) as f32,
                (top_r, top_g, top_b, 248),
            );
            let p1_title = if let Some(tm) = sum.tournament {
                format!("{} · 偏移统计", tm.seat)
            } else {
                "偏移统计".to_string()
            };
            draw_text_line(
                pixels,
                w,
                h,
                FontRole::Bold,
                sx(14.0) as f32,
                (x_left + sx(26.0)) as f32,
                (card_y0 + sy(20.0)) as f32,
                &p1_title,
                (244, 248, 255, 252),
                false,
                true,
            );

            let row1_y = (card_y0 + sy(58.0)) as f32;
            draw_text_line(
                pixels,
                w,
                h,
                FontRole::Phigros,
                sx(26.0) as f32,
                (x_left + sx(16.0)) as f32,
                row1_y,
                &format!("±{:.1}ms", std_ms),
                (255, 255, 255, 255),
                true,
                true,
            );
            crate::companion_ui::draw_text_right(
                pixels,
                w,
                h,
                FontRole::Bold,
                sx(18.5) as f32,
                (x_left + left_w - sx(16.0)) as f32,
                row1_y,
                &format!("平均 {:+.1}ms", avg_ms),
                if avg_ms.abs() <= 3.0 {
                    (96, 238, 168, 250)
                } else if avg_ms < 0.0 {
                    (128, 212, 255, 250)
                } else {
                    (255, 178, 138, 250)
                },
                true,
                true,
            );

            let el_summary = format!("偏早 {}   /   偏晚 {}", sum.early, sum.late);
            draw_text_line(
                pixels,
                w,
                h,
                FontRole::Regular,
                sx(13.5) as f32,
                (x_left + sx(16.0)) as f32,
                (card_y0 + sy(94.0)) as f32,
                &el_summary,
                (186, 206, 232, 238),
                true,
                true,
            );

            let p_el = format!("PERFECT   -{} / +{}", early_k[0], late_k[0]);
            draw_text_line(
                pixels,
                w,
                h,
                FontRole::Phigros,
                sx(13.5) as f32,
                (x_left + sx(16.0)) as f32,
                (card_y1 - sy(44.0)) as f32,
                &p_el,
                (255, 228, 128, 248),
                true,
                true,
            );
            let g_el = format!("GOOD   -{} / +{}", early_k[1], late_k[1]);
            draw_text_line(
                pixels,
                w,
                h,
                FontRole::Phigros,
                sx(13.5) as f32,
                (x_left + sx(16.0)) as f32,
                (card_y1 - sy(20.0)) as f32,
                &g_el,
                (136, 214, 255, 245),
                true,
                true,
            );

            // ----- PANEL 2 (Center): 96-BIN OFFSET HISTOGRAM -----
            draw_panel(pixels, x_mid, mid_w);
            draw_slanted_bar(
                pixels,
                w,
                h,
                (x_mid + sx(12.0)) as f32,
                (card_y0 + sy(12.0)) as f32,
                (card_y0 + sy(28.0)) as f32,
                sx(4.0) as f32,
                sx(5.5) as f32,
                (255, 224, 118, 248),
            );
            let p2_title = if let Some(tm) = sum.tournament {
                format!("{} · 误差分布", tm.seat)
            } else {
                "误差分布".to_string()
            };
            draw_text_line(
                pixels,
                w,
                h,
                FontRole::Bold,
                sx(14.0) as f32,
                (x_mid + sx(26.0)) as f32,
                (card_y0 + sy(20.0)) as f32,
                &p2_title,
                (244, 248, 255, 252),
                false,
                true,
            );

            let hx0 = x_mid + sx(18.0);
            let hx1 = x_mid + mid_w - sx(18.0);
            let hw = (hx1 - hx0).max(64);
            let hy0 = card_y0 + sy(38.0);
            let hy1 = card_y1 - sy(28.0);
            let hh = (hy1 - hy0).max(32);

            blend_rect(pixels, w, h, hx0, hy0, hx1, hy1, 4, 8, 16, 138);
            let p_left_x = hx0 + ((hw as f32) * 0.15).round() as i32;
            let p_right_x = hx0 + ((hw as f32) * 0.85).round() as i32;
            let zero_x = hx0 + hw / 2;
            blend_rect(pixels, w, h, p_left_x, hy0, p_left_x + px1, hy1, 255, 224, 118, 56);
            blend_rect(pixels, w, h, p_right_x, hy0, p_right_x + px1, hy1, 255, 224, 118, 56);
            blend_rect(pixels, w, h, zero_x, hy0, zero_x + px1, hy1, 255, 255, 255, 115);
            blend_rect(pixels, w, h, hx0, hy1 - px1, hx1, hy1, 255, 255, 255, 48);

            let hist_max = err_hist_fine.iter().copied().max().unwrap_or(1).max(1) as f32;
            let bar_gap = (px1 / 2).max(1);
            for (bi, &cnt) in err_hist_fine.iter().enumerate() {
                if cnt == 0 {
                    continue;
                }
                let bh = ((cnt as f32 / hist_max) * (hh - sy(6.0)) as f32).round().max(3.0) as i32;
                let bx0 = hx0 + (bi as i32 * hw) / 96 + bar_gap / 2;
                let bx1 = (hx0 + ((bi as i32 + 1) * hw) / 96 - bar_gap / 2).max(bx0 + 1);
                let norm_pos = (bi as f32 + 0.5) / 48.0 - 1.0;
                let (r, g_c, b) = if norm_pos.abs() < 0.70 {
                    (255, 224, 116)
                } else {
                    (104, 210, 255)
                };
                blend_rect(pixels, w, h, bx0, hy1 - bh, bx1, hy1 - px1, r, g_c, b, 232);
                blend_rect(pixels, w, h, bx0, hy1 - bh, bx1, (hy1 - bh + px1 * 2).min(hy1), 255, 255, 255, 110);
            }

            let tick_y = (hy1 + sy(14.0)) as f32;
            let tick_px = sx(10.5) as f32;
            let tick_col = (156, 174, 200, 225);
            draw_text_line(pixels, w, h, FontRole::Phigros, tick_px, hx0 as f32, tick_y, "-160ms", tick_col, false, true);
            crate::companion_ui::draw_text_center(pixels, w, h, FontRole::Phigros, tick_px, p_left_x as f32, tick_y, "-80ms", (255, 224, 128, 228), false, true);
            crate::companion_ui::draw_text_center(pixels, w, h, FontRole::Phigros, tick_px, zero_x as f32, tick_y, "0ms", (244, 250, 255, 245), false, true);
            crate::companion_ui::draw_text_center(pixels, w, h, FontRole::Phigros, tick_px, p_right_x as f32, tick_y, "+80ms", (255, 224, 128, 228), false, true);
            crate::companion_ui::draw_text_right(pixels, w, h, FontRole::Phigros, tick_px, hx1 as f32, tick_y, "+160ms", tick_col, false, true);

            // ----- PANEL 3 (Right): TOURNAMENT ERROR TIMELINE or NORMAL CHART DATA -----
            draw_panel(pixels, x_right, right_w);
            if let Some(tm) = sum.tournament {
                draw_slanted_bar(
                    pixels,
                    w,
                    h,
                    (x_right + sx(12.0)) as f32,
                    (card_y0 + sy(12.0)) as f32,
                    (card_y0 + sy(28.0)) as f32,
                    sx(4.0) as f32,
                    sx(5.5) as f32,
                    (255, 118, 152, 245),
                );
                draw_text_line(
                    pixels,
                    w,
                    h,
                    FontRole::Bold,
                    sx(14.0) as f32,
                    (x_right + sx(26.0)) as f32,
                    (card_y0 + sy(20.0)) as f32,
                    &format!("{} · 失误分布", tm.seat),
                    (244, 248, 255, 252),
                    false,
                    true,
                );

                let ex0 = x_right + sx(16.0);
                let ex1 = x_right + right_w - sx(16.0);
                let ew = (ex1 - ex0).max(60);
                let ey0 = card_y0 + sy(38.0);
                let ey1 = card_y1 - sy(28.0);
                let eh = (ey1 - ey0).max(28);
                blend_rect(pixels, w, h, ex0, ey0, ex1, ey1, 4, 8, 16, 142);

                let eff_len = track_len.max(1.0);
                const E_BINS: usize = 72;
                let mut d_bins = [0u32; E_BINS];
                for n in &notes {
                    let bi = ((n.time / eff_len) * E_BINS as f64).floor().clamp(0.0, (E_BINS - 1) as f64) as usize;
                    d_bins[bi] += 1;
                }
                let d_max = d_bins.iter().copied().max().unwrap_or(1).max(1) as f32;
                for (bi, &dc) in d_bins.iter().enumerate() {
                    if dc == 0 {
                        continue;
                    }
                    let bh = ((dc as f32 / d_max) * (eh - sy(8.0)) as f32).round().max(2.0) as i32;
                    let bx0 = ex0 + (bi as i32 * ew) / E_BINS as i32;
                    let bx1 = (ex0 + ((bi as i32 + 1) * ew) / E_BINS as i32).max(bx0 + 1);
                    blend_rect(pixels, w, h, bx0, ey1 - bh, bx1, ey1 - px1, 88, 142, 198, 42);
                }
                blend_rect(pixels, w, h, ex0, ey1 - px1, ex1, ey1, 255, 255, 255, 42);

                let non_p_total = sum.counts[1] + sum.counts[2] + sum.counts[3];
                if non_p_total == 0 && non_perfect_events.is_empty() {
                    crate::companion_ui::draw_text_center(
                        pixels,
                        w,
                        h,
                        FontRole::Bold,
                        sx(14.5) as f32,
                        (ex0 + ew / 2) as f32,
                        (ey0 + eh / 2) as f32,
                        "无失误",
                        (255, 226, 112, 248),
                        false,
                        true,
                    );
                } else {
                    let tick_w = (px1 * 2).max(2);
                    for &(ht, hk) in &non_perfect_events {
                        let rx = ex0 + (((ht / eff_len).clamp(0.0, 1.0)) * (ew - tick_w) as f64).round() as i32;
                        match hk {
                            1 => {
                                blend_rect(
                                    pixels,
                                    w,
                                    h,
                                    rx,
                                    ey0 + (eh * 42) / 100,
                                    rx + tick_w,
                                    ey1 - px1,
                                    92,
                                    214,
                                    255,
                                    215,
                                );
                            }
                            2 => {
                                blend_rect(
                                    pixels,
                                    w,
                                    h,
                                    rx,
                                    ey0 + (eh * 20) / 100,
                                    rx + tick_w + px1,
                                    ey1 - px1,
                                    255,
                                    168,
                                    82,
                                    235,
                                );
                            }
                            _ => {
                                blend_rect(
                                    pixels,
                                    w,
                                    h,
                                    rx,
                                    ey0 + sy(3.0),
                                    rx + tick_w + px1,
                                    ey1 - px1,
                                    255,
                                    82,
                                    112,
                                    248,
                                );
                            }
                        }
                    }
                }

                let tot_s = eff_len as u32;
                let foot1_y = (ey1 + sy(14.0)) as f32;
                draw_text_line(
                    pixels,
                    w,
                    h,
                    FontRole::Phigros,
                    sx(10.5) as f32,
                    ex0 as f32,
                    foot1_y,
                    "0:00",
                    (156, 174, 200, 225),
                    false,
                    true,
                );
                crate::companion_ui::draw_text_right(
                    pixels,
                    w,
                    h,
                    FontRole::Phigros,
                    sx(10.5) as f32,
                    ex1 as f32,
                    foot1_y,
                    &format!("{}:{:02}", tot_s / 60, tot_s % 60),
                    (156, 174, 200, 225),
                    false,
                    true,
                );
                return;
            }

            // Normal Single-Player Mode Panel 3: Chart Data
            draw_slanted_bar(
                pixels,
                w,
                h,
                (x_right + sx(12.0)) as f32,
                (card_y0 + sy(12.0)) as f32,
                (card_y0 + sy(28.0)) as f32,
                sx(4.0) as f32,
                sx(5.5) as f32,
                (104, 232, 168, 245),
            );
            draw_text_line(
                pixels,
                w,
                h,
                FontRole::Bold,
                sx(14.0) as f32,
                (x_right + sx(26.0)) as f32,
                (card_y0 + sy(20.0)) as f32,
                "谱面数据",
                (244, 248, 255, 252),
                false,
                true,
            );

            let mut type_cnt = [0u32; 4];
            for n in &notes {
                type_cnt[(n.kind as usize).min(3)] += 1;
            }
            let mut peak_nps = 0usize;
            let mut l_idx = 0usize;
            for r_idx in 0..notes.len() {
                while l_idx < r_idx && notes[r_idx].time - notes[l_idx].time > 1.0 {
                    l_idx += 1;
                }
                let win = r_idx - l_idx + 1;
                if win > peak_nps {
                    peak_nps = win;
                }
            }
            let avg_nps = if track_len > 0.1 {
                notes.len() as f64 / track_len
            } else {
                0.0
            };

            let nps_y = (card_y0 + sy(56.0)) as f32;
            draw_text_line(
                pixels,
                w,
                h,
                FontRole::Bold,
                sx(18.5) as f32,
                (x_right + sx(16.0)) as f32,
                nps_y,
                &format!("峰值 {peak_nps} NPS"),
                (112, 236, 176, 250),
                true,
                true,
            );
            crate::companion_ui::draw_text_right(
                pixels,
                w,
                h,
                FontRole::Bold,
                sx(16.5) as f32,
                (x_right + right_w - sx(16.0)) as f32,
                nps_y,
                &format!("均值 {avg_nps:.1} NPS"),
                (198, 218, 244, 240),
                true,
                true,
            );

            let bar_x0 = x_right + sx(16.0);
            let bar_x1 = x_right + right_w - sx(16.0);
            let bar_w_tot = (bar_x1 - bar_x0).max(20);
            let bar_y0 = card_y0 + sy(80.0);
            let bar_y1 = bar_y0 + sy(12.0);
            blend_rect(pixels, w, h, bar_x0, bar_y0, bar_x1, bar_y1, 255, 255, 255, 20);
            let tot_n = notes.len().max(1) as f32;
            let seg_cols = [
                (96, 212, 255),
                (128, 176, 255),
                (255, 224, 118),
                (255, 118, 168),
            ];
            let mut sx_cur = bar_x0;
            for ti in 0..4 {
                if type_cnt[ti] == 0 {
                    continue;
                }
                let sw_seg = if ti == 3 {
                    (bar_x1 - sx_cur).max(0)
                } else {
                    ((type_cnt[ti] as f32 / tot_n) * bar_w_tot as f32).round() as i32
                };
                let (r, g, b) = seg_cols[ti];
                blend_rect(pixels, w, h, sx_cur, bar_y0, (sx_cur + sw_seg).min(bar_x1), bar_y1, r, g, b, 232);
                sx_cur = (sx_cur + sw_seg).min(bar_x1);
            }

            let comp_y = (card_y0 + sy(112.0)) as f32;
            let comp_str = format!(
                "TAP {}   HOLD {}   DRAG {}   FLICK {}",
                type_cnt[0], type_cnt[1], type_cnt[2], type_cnt[3]
            );
            draw_text_line(
                pixels,
                w,
                h,
                FontRole::Phigros,
                sx(12.5) as f32,
                (x_right + sx(16.0)) as f32,
                comp_y,
                &comp_str,
                (214, 228, 248, 240),
                true,
                true,
            );

            let mins = (track_len as u32) / 60;
            let secs = (track_len as u32) % 60;
            let spec_str = match chart_id {
                Some(id) => format!("#{id}  ·  {chart_diff:.1}  ·  {mins}:{secs:02}"),
                None => format!("{chart_diff:.1}  ·  {mins}:{secs:02}"),
            };
            draw_text_line(
                pixels,
                w,
                h,
                FontRole::Phigros,
                sx(13.0) as f32,
                (x_right + sx(16.0)) as f32,
                (card_y1 - sy(20.0)) as f32,
                &spec_str,
                (162, 184, 214, 230),
                true,
                true,
            );
            return;
        }

        // ===== ACTIVE GAMEPLAY: Base frosted veil matches PLM (alpha 96) so PLT & PLM merge into 1 unbroken background! =====
        blend_rect(pixels, w, h, 0, 0, w, h, 8, 12, 20, 96);

        // ===== HEADER BAR (Refined Frosted Glass, Zero Overlap, Phira Fonts) =====
        let header_h = (h as f32 * 0.20).round().max(36.0) as i32;
        let pad_x = sx(18.0);
        blend_rect(pixels, w, h, 0, 0, w, header_h, 7, 10, 18, 104);
        blend_rect(pixels, w, h, 0, 0, w, px1, 255, 255, 255, 26);
        blend_rect(pixels, w, h, 0, header_h - px1, w, header_h, 255, 255, 255, 22);

        let skew = sx(6.5);
        let bar_w = sx(4.2);
        let mut left_x = pad_x + skew + bar_w + sx(12.0);
        if let Some((tw, th, ref t_bgra)) = surf.thumb {
            let thumb_h = (header_h - sy(8.0)).max(16);
            let thumb_w = ((thumb_h as f32 * (tw as f32 / th.max(1) as f32)).round() as i32)
                .clamp(thumb_h, thumb_h * 2 + thumb_h / 2);
            let tx = left_x;
            let ty = (header_h - thumb_h) / 2;
            crate::companion_ui::blit_bgra_scaled(pixels, w, h, tx, ty, thumb_w, thumb_h, t_bgra, tw, th);
            // Subtle glass sheen border (1 physical pixel)
            blend_rect(pixels, w, h, tx, ty, tx + thumb_w, ty + px1, 255, 255, 255, 62);
            blend_rect(pixels, w, h, tx, ty + thumb_h - px1, tx + thumb_w, ty + thumb_h, 255, 255, 255, 42);
            blend_rect(pixels, w, h, tx, ty, tx + px1, ty + thumb_h, 255, 255, 255, 50);
            blend_rect(pixels, w, h, tx + thumb_w - px1, ty, tx + thumb_w, ty + thumb_h, 255, 255, 255, 50);
            left_x = tx + thumb_w + sx(12.0);
        } else if let Some(bg) = bg_opt.as_ref() {
            let thumb_h = (header_h - sy(8.0)).max(16);
            let thumb_w = ((thumb_h as f32 * (bg.tw as f32 / bg.th.max(1) as f32)).round() as i32)
                .clamp(thumb_h, thumb_h * 2 + thumb_h / 2);
            let tx = left_x;
            let ty = (header_h - thumb_h) / 2;
            blit_thumb_aspect(pixels, w, h, tx, ty, thumb_w, thumb_h, bg);
            left_x = tx + thumb_w + sx(12.0);
        }

        // Dynamic sliding time window + right-side mini distribution histogram slot
        let left_pad = sx(74.0).min(w / 7);
        let hist_w = sx(46.0);
        let hist_gap = sx(8.0);
        let right_pad = sx(18.0);
        let plot_right = (w - right_pad - hist_w - hist_gap).max(left_pad + 120);
        let gap_y = sy(5.0);
        let font_sm_h = sx(11.5).clamp(10, 36);
        let mid_bar_h = (font_sm_h + sy(5.0)).max(15);
        let bot_pad = sy(8.0);
        let plot_w = (plot_right - left_pad).max(100);
        let total_sec = 7.0f64;
        let cruise_past = 4.48f64;
        let (win_start, win_end) = if track_len <= total_sec {
            (0.0, total_sec.max(track_len))
        } else {
            let ws = (now_t - cruise_past).clamp(0.0, (track_len - total_sec).max(0.0));
            (ws, ws + total_sec)
        };
        let win_span = (win_end - win_start).max(0.001);
        let time_to_x = |t: f64| -> i32 {
            let rel = (t - win_start) / win_span;
            left_pad + (rel * plot_w as f64).round() as i32
        };
        let playhead_x = time_to_x(now_t).clamp(left_pad, plot_right);

        // ===== TOP PANEL: Translucent Frosted 4-Lane Note Timeline (Subtle Hairlines) =====
        let avail_h = (h - header_h - gap_y * 2 - mid_bar_h - bot_pad).max(70);
        let note_top = header_h + gap_y;
        let note_h = (avail_h as f32 * 0.48).round() as i32;
        let note_bot = note_top + note_h;
        blend_rect(pixels, w, h, left_pad, note_top, plot_right, note_bot, 7, 10, 18, 138);
        blend_rect(pixels, w, h, left_pad, note_top, plot_right, note_top + px1, 255, 255, 255, 22);
        blend_rect(pixels, w, h, left_pad, note_bot - px1, plot_right, note_bot, 255, 255, 255, 18);

        let lane_h = (note_h / 4).max(10);
        let lane_rgb: [(u8, u8, u8); 4] = [
            (64, 206, 255),  // TAP
            (92, 174, 255),  // HOLD
            (255, 224, 92),  // DRAG
            (255, 92, 148),  // FLICK
        ];
        for i in 0..4 {
            let ly = note_top + i * lane_h;
            if i % 2 == 1 {
                blend_rect(pixels, w, h, left_pad, ly, plot_right, (ly + lane_h).min(note_bot), 255, 255, 255, 8);
            }
            if i > 0 {
                blend_rect(pixels, w, h, left_pad, ly, plot_right, ly + px1, 255, 255, 255, 16);
            }
            let (lr, lg, lb) = lane_rgb[i as usize];
            blend_rect(
                pixels,
                w,
                h,
                pad_x - sx(4.0),
                ly + sy(3.0),
                pad_x - sx(1.5),
                (ly + lane_h - sy(3.0)).max(ly + sy(4.0)),
                lr,
                lg,
                lb,
                235,
            );
        }

        // ===== BOTTOM PANEL: Center-Expanded Nonlinear Hit-Error Graph =====
        let err_top = note_bot + mid_bar_h;
        let err_bot = h - bot_pad;
        let err_h = (err_bot - err_top).max(40);
        let err_mid = err_top + err_h / 2;
        let err_half = (err_h as f32 * 0.46) as i32;
        blend_rect(pixels, w, h, left_pad, err_top, plot_right, err_bot, 7, 10, 18, 142);
        blend_rect(pixels, w, h, left_pad, err_top, plot_right, err_top + px1, 255, 255, 255, 22);
        blend_rect(pixels, w, h, left_pad, err_bot - px1, plot_right, err_bot, 255, 255, 255, 18);

        let p_half = (err_half as f32 * 0.70) as i32;
        let c_half = (err_half as f32 * ms_to_norm(20.0)) as i32;
        blend_rect(pixels, w, h, left_pad, err_mid - err_half, plot_right, err_mid + err_half, 60, 175, 230, 16);
        blend_rect(pixels, w, h, left_pad, err_mid - p_half, plot_right, err_mid + p_half, 255, 212, 72, 24);
        blend_rect(pixels, w, h, left_pad, err_mid - c_half, plot_right, err_mid + c_half, 255, 245, 190, 12);
        blend_rect(pixels, w, h, left_pad, err_mid, plot_right, err_mid + px1, 255, 236, 165, 118);
        blend_rect(pixels, w, h, left_pad, err_mid - p_half, plot_right, err_mid - p_half + px1, 255, 215, 90, 56);
        blend_rect(pixels, w, h, left_pad, err_mid + p_half, plot_right, err_mid + p_half + px1, 255, 215, 90, 56);

        // ===== RIGHT-SIDE MINI HIT DISTRIBUTION HISTOGRAM =====
        let hist_x0 = plot_right + hist_gap;
        let hist_x1 = w - right_pad;
        blend_rect(pixels, w, h, hist_x0, err_top, hist_x1, err_bot, 7, 10, 18, 148);
        blend_rect(pixels, w, h, hist_x0, err_top, hist_x1, err_top + px1, 255, 255, 255, 22);
        blend_rect(pixels, w, h, hist_x0, err_bot - px1, hist_x1, err_bot, 255, 255, 255, 18);
        blend_rect(pixels, w, h, hist_x0, err_mid, hist_x1, err_mid + px1, 255, 238, 165, 96);
        let max_bin = err_hist.iter().copied().max().unwrap_or(0);
        if max_bin > 0 {
            let inner_w = (hist_x1 - hist_x0 - 6).max(4) as f32;
            for (bi, &cnt) in err_hist.iter().enumerate() {
                if cnt == 0 {
                    continue;
                }
                let norm0 = (bi as f32 / 32.0) * 2.0 - 1.0;
                let norm1 = ((bi + 1) as f32 / 32.0) * 2.0 - 1.0;
                let norm_mid = (norm0 + norm1) * 0.5;
                let by0 = (err_mid as f32 + norm0 * err_half as f32).round() as i32;
                let by1 = ((err_mid as f32 + norm1 * err_half as f32).round() as i32).max(by0 + 1);
                let bw = ((cnt as f32 / max_bin as f32) * inner_w).round().max(2.0) as i32;
                let (hr, hg, hb) = if norm_mid.abs() <= 0.70 {
                    (255, 220, 92)
                } else {
                    (88, 214, 255)
                };
                blend_rect(
                    pixels,
                    w,
                    h,
                    hist_x0 + 3,
                    by0.max(err_top + 1),
                    (hist_x0 + 3 + bw).min(hist_x1 - 3),
                    by1.min(err_bot - 1),
                    hr,
                    hg,
                    hb,
                    220,
                );
            }
        }

        // Right-side NPS mini card aligned with Note Timeline
        let nps_lo = notes.partition_point(|n| n.time < now_t - 1.0);
        let nps_hi = notes.partition_point(|n| n.time <= now_t + 1.0);
        let nps_val = (nps_hi.saturating_sub(nps_lo)) as f32 * 0.5;
        blend_rect(pixels, w, h, hist_x0, note_top, hist_x1, note_bot, 7, 10, 18, 148);
        blend_rect(pixels, w, h, hist_x0, note_top, hist_x1, note_top + px1, 255, 255, 255, 22);
        blend_rect(pixels, w, h, hist_x0, note_bot - px1, hist_x1, note_bot, 255, 255, 255, 18);
        // Vertical NPS meter bar inside the NPS card
        let nps_fill = (nps_val / 24.0).clamp(0.0, 1.0);
        let nps_bar_h = ((note_bot - note_top - 4) as f32 * nps_fill).round() as i32;
        if nps_bar_h > 0 {
            let (nr, ng, nb) = if nps_val >= 16.0 {
                (255, 110, 145)
            } else if nps_val >= 8.0 {
                (255, 214, 88)
            } else {
                (80, 212, 255)
            };
            blend_rect(pixels, w, h, hist_x0 + 2, (note_bot - 2 - nps_bar_h).max(note_top + 2), hist_x1 - 2, note_bot - 2, nr, ng, nb, 85);
        }

        // Vertical 1-second time grid
        let t_start_sec = win_start.floor() as i64;
        let t_end_sec = win_end.ceil() as i64;
        for s in t_start_sec..=t_end_sec {
            let gx = time_to_x(s as f64);
            if gx > left_pad + 4 && gx < plot_right - 4 {
                blend_rect(pixels, w, h, gx, note_top, gx + px1, note_bot, 255, 255, 255, 24);
                blend_rect(pixels, w, h, gx, err_top, gx + px1, err_bot, 255, 255, 255, 20);
            }
        }

        let mut ema_pts: Vec<(f32, f32)> = Vec::new();
        let note_hw = sx(4.5);
        let note_hh = (lane_h as f32 * 0.34).round().max(3.0) as i32;
        let hold_hh = (lane_h as f32 * 0.22).round().max(2.0) as i32;
        let dot_r = sx(3.5).max(3);

        let vis_min = win_start - 0.5;
        let vis_max = win_end + 0.5;
        let start_i = notes.partition_point(|n| n.end_time < vis_min);
        for (offset, n) in notes[start_i..].iter().enumerate() {
            if n.time > vis_max {
                break;
            }
            let idx = start_i + offset;
            let is_multi = multi_flags.get(idx).copied().unwrap_or(false);
            let lane = (n.kind as i32).clamp(0, 3);
            let cy = note_top + lane * lane_h + lane_h / 2;
            let x0 = time_to_x(n.time).clamp(left_pad, plot_right);
            let x1 = time_to_x(n.end_time).clamp(left_pad, plot_right);
            let past = n.time < now_t;
            let (nr, ng, nb) = lane_rgb[lane as usize];
            let na = if past { 115 } else { 248 };
            if n.kind == 1 && x1 > x0 + note_hw {
                blend_rect(pixels, w, h, x0, cy - hold_hh, x1, cy + hold_hh, nr, ng, nb, if past { 95 } else { 200 });
                if is_multi && !past {
                    blend_rect(pixels, w, h, x0 - note_hw / 2 - 1, cy - note_hh - 1, x0 + note_hw / 2 + 2, cy + note_hh + 1, 255, 218, 72, 240);
                }
                blend_rect(pixels, w, h, x0 - note_hw / 2, cy - note_hh, x0 + note_hw / 2 + 1, cy + note_hh, 235, 248, 255, na);
                blend_rect(pixels, w, h, x1 - sx(2.0), cy - hold_hh - 1, x1 + sx(1.0), cy + hold_hh + 1, 220, 240, 255, na);
            } else {
                if is_multi {
                    // Authentic Phigros golden highlight outline for simultaneous multi-notes!
                    blend_rect(
                        pixels,
                        w,
                        h,
                        x0 - note_hw - 2,
                        cy - note_hh - 2,
                        x0 + note_hw + 2,
                        cy + note_hh + 2,
                        255,
                        218,
                        72,
                        if past { 120 } else { 245 },
                    );
                } else if !past {
                    blend_rect(pixels, w, h, x0 - note_hw - 1, cy - note_hh - 1, x0 + note_hw + 1, cy + note_hh + 1, nr, ng, nb, 95);
                }
                blend_rect(pixels, w, h, x0 - note_hw, cy - note_hh, x0 + note_hw, cy + note_hh, nr, ng, nb, na);
                if !past {
                    let inner_h = (note_hh / 2).max(1);
                    blend_rect(pixels, w, h, x0 - note_hw + 1, cy - inner_h, x0 + note_hw - 1, cy + inner_h, 255, 255, 255, 235);
                }
            }
        }

        // Phigros Diamond Hit-Flash Bursts at Playhead!
        for f in &flashes {
            let age = now_inst.duration_since(f.born).as_secs_f32() / 0.24;
            if age >= 1.0 {
                continue;
            }
            let cy = note_top + (f.lane as i32) * lane_h + lane_h / 2;
            let rad = (sx(8.0) as f32 + age * sx(14.0) as f32) as i32;
            let alpha = ((1.0 - age).powi(2) * 210.0) as u8;
            let (fr, fg, fb) = match f.kind {
                0 => (255, 226, 105), // Perfect Gold
                1 => (90, 222, 255),  // Good Cyan
                _ => (200, 120, 255), // Bad Violet
            };
            blend_diamond(pixels, w, h, playhead_x, cy, rad, fr, fg, fb, alpha);
        }

        // High-precision nonlinear hit-error dots + EMA smooth trend curve
        let mut ema_y_opt: Option<f32> = None;
        for m in &marks {
            if m.time < vis_min || m.time > vis_max {
                continue;
            }
            let mx = time_to_x(m.time);
            if mx < left_pad || mx > plot_right {
                continue;
            }
            let (mr, mg, mb) = match m.kind {
                0 => (255, 224, 92),
                1 => (84, 218, 255),
                2 => (202, 126, 255),
                _ => (255, 82, 82),
            };
            if m.kind == 3 {
                let mw = (dot_r / 2).max(1);
                blend_rect(pixels, w, h, mx - mw, err_top + sy(3.0), mx + mw + 1, err_bot - sy(3.0), mr, mg, mb, 215);
            } else {
                let norm = ms_to_norm(m.diff_ms);
                let y = (err_mid as f32 + norm * err_half as f32).clamp((err_top + dot_r) as f32, (err_bot - dot_r) as f32);
                let ema_y = match ema_y_opt {
                    Some(prev) => prev * 0.74 + y * 0.26,
                    None => y,
                };
                ema_y_opt = Some(ema_y);
                ema_pts.push((mx as f32, ema_y));
                aa_circle(pixels, w, h, mx as f32, y, dot_r as f32 + 1.8, mr, mg, mb, 72);
                aa_circle(pixels, w, h, mx as f32, y, dot_r as f32, mr, mg, mb, 240);
                aa_circle(pixels, w, h, mx as f32, y, (dot_r as f32 * 0.42).max(1.2), 255, 255, 255, 245);
            }
        }

        // Smooth EMA anti-aliased trend curve (replaces noisy dot-to-dot zigzag)
        if ema_pts.len() >= 2 {
            let max_dx = sx(150.0) as f32;
            for win in ema_pts.windows(2) {
                if (win[1].0 - win[0].0).abs() <= max_dx {
                    aa_line(pixels, w, h, win[0].0, win[0].1, win[1].0, win[1].1, 165, 225, 255, 165);
                }
            }
        }

        // Horizontal edge feathering on both panels so notes/dots glide smoothly in & out
        let fade_w = sx(38.0);
        feather_panel_edges(pixels, &surf.bg_pixels, w, h, left_pad, plot_right, note_top + 1, note_bot - 1, fade_w, 122);
        feather_panel_edges(pixels, &surf.bg_pixels, w, h, left_pad, plot_right, err_top + 1, err_bot - 1, fade_w, 126);

        // Soft glowing Phigros playhead
        blend_rect(pixels, w, h, playhead_x - sx(3.0), note_top, playhead_x + sx(3.0) + px1, note_bot, 80, 200, 255, 42);
        blend_rect(pixels, w, h, playhead_x - px1, note_top, playhead_x + px1 * 2, note_bot, 145, 228, 255, 110);
        blend_rect(pixels, w, h, playhead_x, note_top, playhead_x + px1, note_bot, 255, 255, 255, 255);

        blend_rect(pixels, w, h, playhead_x - sx(3.0), err_top, playhead_x + sx(3.0) + px1, err_bot, 80, 200, 255, 38);
        blend_rect(pixels, w, h, playhead_x - px1, err_top, playhead_x + px1 * 2, err_bot, 145, 228, 255, 100);
        blend_rect(pixels, w, h, playhead_x, err_top, playhead_x + px1, err_bot, 255, 255, 255, 255);

        // Anti-aliased moving-average error needle on right edge of error graph
        let avg_y = (err_mid as f32 + ms_to_norm(avg_ms as f32) * err_half as f32).clamp((err_top + 4) as f32, (err_bot - 4) as f32);
        let rx = plot_right as f32;
        aa_poly(
            pixels,
            w,
            h,
            &[
                (rx + sx(1.0) as f32, avg_y),
                (rx + sx(7.0) as f32, avg_y - sy(4.5) as f32),
                (rx + sx(7.0) as f32, avg_y + sy(4.5) as f32),
            ],
            255,
            235,
            140,
            245,
        );

        // Anti-aliased playhead diamond cap
        let dm = sx(5.0) as f32;
        let px_f = playhead_x as f32;
        let nt_f = note_top as f32;
        aa_poly(
            pixels,
            w,
            h,
            &[
                (px_f, nt_f - dm),
                (px_f + dm, nt_f),
                (px_f, nt_f + dm),
                (px_f - dm, nt_f),
            ],
            255,
            255,
            255,
            255,
        );

        // Bottom hairline (blue progress bar removed)
        blend_rect(pixels, w, h, 0, h - px1, w, h, 255, 255, 255, 18);

        // Anti-aliased slanted Phigros parallelogram accent on left of header
        aa_poly(
            pixels,
            w,
            h,
            &[
                ((pad_x + skew) as f32, sy(6.0) as f32),
                ((pad_x + skew + bar_w) as f32, sy(6.0) as f32),
                ((pad_x + bar_w) as f32, (header_h - sy(6.0)) as f32),
                (pad_x as f32, (header_h - sy(6.0)) as f32),
            ],
            66,
            205,
            255,
            245,
        );

        // ===== AUTHENTIC PHIRA / PHIGROS TYPOGRAPHY (ZERO OVERLAP, REFINED HIERARCHY) =====
        let header_cy = header_h as f32 * 0.50;
        let val_px = sx(17.5) as f32;
        let lbl_px = sx(12.0) as f32;
        let sub_val_px = sx(13.0) as f32;

        // Compute Real-Time ACC & Precision Score (STD Score)
        let total_j = counts.iter().sum::<u32>();
        let acc = if total_j > 0 {
            (counts[0] as f64 + counts[1] as f64 * 0.65) / total_j as f64
        } else {
            1.0
        };
        let std_score = if total_j > 0 {
            let penalty = (-((std_ms / 80.0).powi(2)) * 0.15).exp();
            (1_000_000.0 * acc * penalty).round().clamp(0.0, 1_000_000.0) as u32
        } else {
            0
        };

        // 1. Render RIGHT DASHBOARD FIRST (right-to-left) with structured LABEL + tabular VALUE pairs
        //    so we know the exact `right_limit_x` and NEVER let the song title collide!
        let mut cursor_x = (w - pad_x) as f32;
        let pair_gap = sx(13.0) as f32;
        let inner_gap = sx(4.5) as f32;
        let draw_divider = |buf: &mut [u8], x: f32| {
            let ix = x.round() as i32;
            blend_rect(buf, w, h, ix, sy(9.0), ix + px1, header_h - sy(9.0), 255, 255, 255, 30);
        };

        // Helper: draw `[LABEL] [VALUE]` right-aligned ending at `rx`, returning new `rx`
        let draw_metric = |buf: &mut [u8],
                           rx: f32,
                           label: &str,
                           lbl_col: (u8, u8, u8, u8),
                           val: &str,
                           val_col: (u8, u8, u8, u8),
                           val_size: f32,
                           extra: Option<(&str, (u8, u8, u8, u8))>|
         -> f32 {
            let mut x = rx;
            if let Some((ext, ecol)) = extra {
                let ew = measure_text_px(FontRole::Phigros, sub_val_px, ext, true);
                x -= ew;
                draw_text_line(buf, w, h, FontRole::Phigros, sub_val_px, x, header_cy, ext, ecol, true, true);
                x -= inner_gap * 0.8;
            }
            let vw = measure_text_px(FontRole::Phigros, val_size, val, true);
            x -= vw;
            draw_text_line(buf, w, h, FontRole::Phigros, val_size, x, header_cy, val, val_col, true, true);
            x -= inner_gap;
            let lw = measure_text_px(FontRole::Bold, lbl_px, label, false);
            x -= lw;
            draw_text_line(buf, w, h, FontRole::Bold, lbl_px, x, header_cy, label, lbl_col, false, true);
            x
        };

        let muted_lbl = (148, 163, 184, 230);
        // SCR (Primary visual anchor — pure white, slightly larger)
        let scr_str = format!("{:07}", game_score);
        cursor_x = draw_metric(
            pixels,
            cursor_x,
            "SCR",
            muted_lbl,
            &scr_str,
            (255, 255, 255, 255),
            val_px * 1.06,
            None,
        ) - pair_gap;

        // PTS (Precision score — soft Phigros gold)
        let pts_str = format!("{:07}", std_score);
        cursor_x = draw_metric(
            pixels,
            cursor_x,
            "PTS",
            muted_lbl,
            &pts_str,
            (253, 230, 138, 245),
            val_px,
            None,
        ) - pair_gap * 0.85;
        draw_divider(pixels, cursor_x);
        cursor_x -= pair_gap * 0.85;

        // STD & AVG
        let std_val = format!("±{:.1}ms", std_ms);
        let avg_ext = format!("({:+.1})", avg_ms);
        cursor_x = draw_metric(
            pixels,
            cursor_x,
            "STD",
            muted_lbl,
            &std_val,
            (186, 230, 253, 245),
            val_px * 0.94,
            Some((&avg_ext, (148, 163, 184, 225))),
        ) - pair_gap;

        // ACC
        let acc_val = format!("{:.2}%", acc * 100.0);
        cursor_x = draw_metric(
            pixels,
            cursor_x,
            "ACC",
            muted_lbl,
            &acc_val,
            (248, 250, 255, 255),
            val_px,
            None,
        ) - pair_gap * 0.85;
        draw_divider(pixels, cursor_x);
        cursor_x -= pair_gap * 0.85;

        // M / B / G / P (quiet slate when 0 so non-zero counts pop cleanly!)
        let zero_col = (100, 116, 139, 210);
        let m_str = counts[3].to_string();
        let m_col = if counts[3] > 0 { (252, 140, 140, 250) } else { zero_col };
        cursor_x = draw_metric(pixels, cursor_x, "M", m_col, &m_str, m_col, val_px * 0.96, None) - pair_gap * 0.85;

        let b_str = counts[2].to_string();
        let b_col = if counts[2] > 0 { (196, 170, 255, 245) } else { zero_col };
        cursor_x = draw_metric(pixels, cursor_x, "B", b_col, &b_str, b_col, val_px * 0.96, None) - pair_gap * 0.85;

        let g_str = counts[1].to_string();
        let g_el = format!("(-{}/+{})", early_k[1], late_k[1]);
        let g_col = if counts[1] > 0 { (125, 211, 252, 250) } else { zero_col };
        let g_ext = if counts[1] > 0 {
            Some((g_el.as_str(), (148, 163, 184, 215)))
        } else {
            None
        };
        cursor_x = draw_metric(pixels, cursor_x, "G", g_col, &g_str, g_col, val_px * 0.96, g_ext) - pair_gap * 0.9;

        let p_str = counts[0].to_string();
        let p_el = format!("(-{}/+{})", early_k[0], late_k[0]);
        let p_col = (255, 224, 112, 255);
        cursor_x = draw_metric(
            pixels,
            cursor_x,
            "P",
            p_col,
            &p_str,
            p_col,
            val_px * 0.96,
            Some((&p_el, (156, 170, 192, 220))),
        );

        let right_limit_x = cursor_x - sx(22.0) as f32;

        // 2. Render LEFT IDENTITY BLOCK (clamped & ellipsized so it NEVER overlaps right_limit_x!)
        let mut lx = left_x as f32;
        if let Some(cid) = chart_id {
            let id_str = format!("#{cid}");
            let iw = draw_text_line(
                pixels,
                w,
                h,
                FontRole::Phigros,
                val_px * 0.88,
                lx,
                header_cy,
                &id_str,
                (152, 166, 188, 235),
                false,
                true,
            );
            lx += iw + sx(10.0) as f32;
        }

        let diff_str = if chart_level.trim().is_empty() {
            format!("{:.1}", chart_diff)
        } else {
            format!("{} ({:.1})", chart_level, chart_diff)
        };
        let prog_str = format!("{} / {}", fmt_mmss_2(now_t), fmt_mmss_2(track_len));
        let diff_w = measure_text_px(FontRole::Bold, val_px * 0.88, &diff_str, false);
        let prog_w = measure_text_px(FontRole::Phigros, val_px * 0.90, &prog_str, true);
        let meta_tail_w = diff_w + prog_w + sx(26.0) as f32;

        let max_title_w = (right_limit_x - lx - meta_tail_w).max(sx(60.0) as f32);
        let safe_title = ellipsize_text(FontRole::Bold, val_px, &chart_name, max_title_w, false);
        if !safe_title.is_empty() {
            let tw = draw_text_line(
                pixels,
                w,
                h,
                FontRole::Bold,
                val_px,
                lx,
                header_cy,
                &safe_title,
                (248, 250, 255, 255),
                false,
                true,
            );
            lx += tw + sx(12.0) as f32;
        }
        if lx + diff_w < right_limit_x {
            let dw = draw_text_line(
                pixels,
                w,
                h,
                FontRole::Bold,
                val_px * 0.88,
                lx,
                header_cy,
                &diff_str,
                (138, 214, 255, 245),
                false,
                true,
            );
            lx += dw + sx(13.0) as f32;
        }
        if lx + prog_w <= right_limit_x + sx(4.0) as f32 {
            draw_text_line(
                pixels,
                w,
                h,
                FontRole::Phigros,
                val_px * 0.90,
                lx,
                header_cy,
                &prog_str,
                (212, 224, 242, 240),
                true,
                true,
            );
        }

        // 3. Lane labels, nonlinear error axis, time ruler & NPS card in authentic Phigros font
        let sm_px = font_sm_h as f32;
        let lane_labels = ["TAP", "HOLD", "DRAG", "FLICK"];
        for i in 0..4 {
            let ly = note_top + i * lane_h;
            let lcy = ly as f32 + lane_h as f32 * 0.5;
            let (lr, lg, lb) = lane_rgb[i as usize];
            draw_text_line(
                pixels,
                w,
                h,
                FontRole::Phigros,
                sm_px * 0.92,
                (pad_x + sx(4.0)) as f32,
                lcy,
                lane_labels[i as usize],
                (lr, lg, lb, 240),
                false,
                true,
            );
        }

        let axis_rx = (left_pad - sx(8.0)) as f32;
        crate::companion_ui::draw_text_right(
            pixels,
            w,
            h,
            FontRole::Phigros,
            sm_px * 0.88,
            axis_rx,
            (err_top + sy(7.0)) as f32,
            "-160",
            (135, 206, 245, 225),
            true,
            true,
        );
        crate::companion_ui::draw_text_right(
            pixels,
            w,
            h,
            FontRole::Phigros,
            sm_px * 0.92,
            axis_rx,
            err_mid as f32,
            "0ms",
            (255, 224, 102, 240),
            true,
            true,
        );
        crate::companion_ui::draw_text_right(
            pixels,
            w,
            h,
            FontRole::Phigros,
            sm_px * 0.88,
            axis_rx,
            (err_bot - sy(7.0)) as f32,
            "+160",
            (252, 165, 145, 225),
            true,
            true,
        );

        // NPS value centered inside the right NPS card
        let nps_num = format!("{:.1}", nps_val);
        let hist_cx = (hist_x0 + hist_x1) as f32 * 0.5;
        let nps_cy = (note_top + note_bot) as f32 * 0.5;
        crate::companion_ui::draw_text_center(
            pixels,
            w,
            h,
            FontRole::Phigros,
            sm_px * 1.12,
            hist_cx,
            nps_cy - sm_px * 0.48,
            &nps_num,
            (246, 250, 255, 250),
            true,
            true,
        );
        crate::companion_ui::draw_text_center(
            pixels,
            w,
            h,
            FontRole::Phigros,
            sm_px * 0.78,
            hist_cx,
            nps_cy + sm_px * 0.56,
            "NPS",
            (148, 195, 232, 220),
            false,
            true,
        );

        let ruler_cy = note_bot as f32 + mid_bar_h as f32 * 0.5;
        for s in t_start_sec..=t_end_sec {
            let gx = time_to_x(s as f64);
            if gx > left_pad + sx(18.0) && gx < plot_right - sx(18.0) && s >= 0 {
                let mins = s / 60;
                let secs = s % 60;
                let ts = format!("{}:{:02}", mins, secs);
                crate::companion_ui::draw_text_center(
                    pixels,
                    w,
                    h,
                    FontRole::Phigros,
                    sm_px * 0.86,
                    gx as f32,
                    ruler_cy,
                    &ts,
                    (182, 198, 224, 215),
                    true,
                    true,
                );
            }
        }
    }

    thread_local! {
        static WIN_SURF: std::cell::RefCell<(SurfaceCache, SurfaceCache)> =
            std::cell::RefCell::new((SurfaceCache::default(), SurfaceCache::default()));
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_ERASEBKGND => 1,
            WM_NCHITTEST => HTCAPTION,
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                GetClientRect(hwnd, &mut rc);
                let w = rc.right - rc.left;
                let h = rc.bottom - rc.top;
                WIN_SURF.with(|s| {
                    let (hi_surf, out_surf) = &mut *s.borrow_mut();
                    if w > 20 && h > 20 {
                        render_into_surface(hi_surf, w * 2, h * 2);
                        GdiFlush();
                        out_surf.ensure(w, h);
                        if !hi_surf.bits.is_null() && !out_surf.bits.is_null() {
                            crate::companion_ui::downsample_2x_bgra(hi_surf.bits, out_surf.bits, w, h);
                            BitBlt(hdc, 0, 0, w, h, out_surf.mem_dc, 0, 0, SRCCOPY);
                        }
                    }
                });
                EndPaint(hwnd, &ps);
                0
            }
            WM_CLOSE => {
                WINDOW_OPEN.store(false, Ordering::SeqCst);
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                WINDOW_OPEN.store(false, Ordering::SeqCst);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    pub fn run_offscreen_worker() {
        let out_w: i32 = 3072;
        let out_h: i32 = 400;
        let hi_w: i32 = out_w * 2;
        let hi_h: i32 = out_h * 2;
        let out_bytes = (out_w * out_h * 4) as usize;
        let mut hi_surf = SurfaceCache::default();
        let mut seq: u64 = 0;

        loop {
            let tick = Instant::now();
            let is_active = state_lock().lock().map(|g| g.active).unwrap_or(false);
            let mut out_vec = vec![0u8; out_bytes];
            unsafe {
                render_into_surface(&mut hi_surf, hi_w, hi_h);
                if !hi_surf.bits.is_null() {
                    crate::companion_ui::downsample_2x_bgra(
                        hi_surf.bits,
                        out_vec.as_mut_ptr(),
                        out_w,
                        out_h,
                    );
                }
            }
            seq = seq.wrapping_add(1).max(1);
            let cell = LATEST_PLT_FRAME.get_or_init(|| Mutex::new(None));
            if let Ok(mut g) = cell.lock() {
                *g = Some((seq, std::sync::Arc::new(out_vec)));
            }
            let target_dt = if is_active {
                std::time::Duration::from_micros(16_667) // 60 FPS during active gameplay
            } else {
                std::time::Duration::from_millis(50) // 20 FPS breathing idle state
            };
            let elapsed = tick.elapsed();
            if elapsed < target_dt {
                std::thread::sleep(target_dt - elapsed);
            }
        }
    }

    pub fn run_tap_stream() {
        use std::io::Write;
        let w: i32 = 3072;
        let h: i32 = 400;
        let fps: u32 = 30;
        let ffmpeg_bin = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("ffmpeg.exe")))
            .filter(|p| p.exists())
            .unwrap_or_else(|| std::path::PathBuf::from("ffmpeg"));
        let size_arg = format!("{w}x{h}");
        let fps_arg = fps.to_string();
        let mut cmd = std::process::Command::new(&ffmpeg_bin);
        cmd.args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostats",
            "-fflags",
            "+nobuffer",
            "-flags",
            "+low_delay",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "bgra",
            "-s",
            &size_arg,
            "-r",
            &fps_arg,
            "-i",
            "-",
            "-c:v",
            "hevc_nvenc",
            "-preset",
            "p1",
            "-tune",
            "ull",
            "-bf",
            "0",
            "-g",
            &fps_arg,
            "-pix_fmt",
            "yuv420p",
            "-f",
            "mpegts",
            "-mpegts_flags",
            "+resend_headers",
            "udp://127.0.0.1:29491?pkt_size=1316",
        ]);
        cmd.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let Ok(mut child) = cmd.spawn() else {
            STREAM_ENABLED.store(false, Ordering::SeqCst);
            return;
        };
        let Some(mut stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            STREAM_ENABLED.store(false, Ordering::SeqCst);
            return;
        };

        let mut surf = SurfaceCache::default();
        let byte_len = (w * h * 4) as usize;
        let frame_dur = std::time::Duration::from_secs_f64(1.0 / fps as f64);

        while STREAM_ENABLED.load(Ordering::Relaxed) {
            let tick_start = std::time::Instant::now();
            unsafe {
                render_into_surface(&mut surf, w, h);
                if !surf.bits.is_null() {
                    let slice = std::slice::from_raw_parts(surf.bits, byte_len);
                    if stdin.write_all(slice).is_err() {
                        break;
                    }
                }
            }
            let elapsed = tick_start.elapsed();
            if elapsed < frame_dur {
                std::thread::sleep(frame_dur - elapsed);
            }
        }
        drop(surf);
        drop(stdin);
        let _ = child.kill();
        let _ = child.wait();
    }

    static LYRICIFY_WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

    unsafe extern "system" fn enum_lyricify_cb(hwnd: HWND, lparam: LPARAM) -> i32 {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut buf = [0u16; 256];
        let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if len > 0 {
            let title = String::from_utf16_lossy(&buf[..len as usize]);
            let lower = title.to_ascii_lowercase();
            if lower.contains("lyricify") {
                let found = &mut *(lparam as *mut Vec<usize>);
                found.push(hwnd as usize);
            }
        }
        1
    }

    /// Background watcher that detects any newly opened Lyricify Fusion AM window
    /// and silently resizes it to 384x864 (once per HWND, without stealing focus).
    pub fn ensure_lyricify_resizer() {
        if LYRICIFY_WATCHER_STARTED.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = std::thread::Builder::new()
            .name("phira-lyricify-resizer".to_string())
            .spawn(|| {
                let mut resized: std::collections::HashSet<usize> = std::collections::HashSet::new();
                loop {
                    let mut active_hwnds: Vec<usize> = Vec::new();
                    unsafe {
                        EnumWindows(enum_lyricify_cb, (&mut active_hwnds as *mut Vec<usize>) as LPARAM);
                    }
                    // Prune closed HWNDs so reopening Lyricify will trigger auto-resize again
                    resized.retain(|h| active_hwnds.contains(h));
                    for &h_raw in &active_hwnds {
                        if resized.contains(&h_raw) {
                            continue;
                        }
                        let hwnd = h_raw as HWND;
                        unsafe {
                            if IsIconic(hwnd) != 0 {
                                ShowWindow(hwnd, SW_RESTORE);
                            }
                            let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                            if GetWindowRect(hwnd, &mut rc) != 0 {
                                let cw = rc.right - rc.left;
                                let ch = rc.bottom - rc.top;
                                if cw != 768 || ch != 1728 {
                                    SetWindowPos(
                                        hwnd,
                                        null_mut(),
                                        0,
                                        0,
                                        768,
                                        1728,
                                        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                                    );
                                }
                            }
                        }
                        resized.insert(h_raw);
                    }
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
            });
    }

    pub fn run_window() {
        unsafe {
            let inst = GetModuleHandleW(null());
            let hicon = build_phira_hicon();
            let class_name = to_wide("PhiraLiveTapWindowClass");
            let wc = WNDCLASSW {
                style: 0,
                lpfn_wnd_proc: wnd_proc,
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: inst,
                h_icon: hicon,
                h_cursor: null_mut(),
                hbr_background: null_mut(),
                lpsz_menu_name: null(),
                lpsz_class_name: class_name.as_ptr(),
            };
            RegisterClassW(&wc);
            let title = to_wide("Phira Live Tap");
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP | WS_VISIBLE,
                100,
                100,
                3072,
                400,
                null_mut(),
                null_mut(),
                inst,
                null_mut(),
            );
            if hwnd.is_null() {
                if !hicon.is_null() {
                    DestroyIcon(hicon);
                }
                WINDOW_OPEN.store(false, Ordering::SeqCst);
                return;
            }
            if !hicon.is_null() {
                SendMessageW(hwnd, WM_SETICON, ICON_SMALL, hicon as isize);
                SendMessageW(hwnd, WM_SETICON, ICON_BIG, hicon as isize);
            }

            let mut msg: MSG = std::mem::zeroed();
            loop {
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    if msg.message == 0x0012 {
                        if !hicon.is_null() {
                            DestroyIcon(hicon);
                        }
                        WINDOW_OPEN.store(false, Ordering::SeqCst);
                        return;
                    }
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if !WINDOW_OPEN.load(Ordering::Relaxed) {
                    DestroyWindow(hwnd);
                    continue;
                }
                InvalidateRect(hwnd, null(), 0);
                UpdateWindow(hwnd);
                if DwmFlush() != 0 {
                    std::thread::sleep(std::time::Duration::from_millis(8));
                }
            }
        }
    }
}
