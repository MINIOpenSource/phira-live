//! Independent borderless Windows companion window ("Phira Live Metadata" / PLM):
//! - Fixed 724x1760 vertical glass companion sitting between PL (2348x1760) and Right Lyrics/Handcam (768x2160)
//! - Authentic Phira / Phigros editorial aesthetic: bundled `phigros.ttf` / `bold.ttf` / `font.ttf`,
//!   live blurred chart illustration backdrop shared with PL & PLT, 2x SSAA (1448x3520 -> 724x1760)
//! - Dual-mode adaptive layout:
//!   * Normal Mode: Current & Queued Songs (`曲目排队`) / Chat (`弹幕`) / Room Activity (`直播动态`)
//!   * Tournament Mode: Adaptive Live Players (`A..N`) / Cumulative Standings (`# | <> | SC`) / Adaptive Feed

use once_cell::sync::OnceCell;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

const PLM_W: i32 = 768;
const PLM_H: i32 = 1760;

fn default_one_u32() -> u32 {
    1
}

fn default_guard_captain() -> u8 {
    3
}

/// Structured live-room event payload for external integrations (`POST /api/live/event`).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LiveEvent {
    #[serde(alias = "chat")]
    Danmaku {
        user: String,
        text: String,
        /// 0 = normal, 1 = 总督, 2 = 提督, 3 = 舰长
        #[serde(default)]
        guard_level: u8,
        #[serde(default)]
        medal_name: Option<String>,
        #[serde(default)]
        medal_level: u8,
    },
    #[serde(alias = "sc", alias = "superchat")]
    SuperChat {
        user: String,
        text: String,
        price: f32,
        #[serde(default)]
        guard_level: u8,
        #[serde(default)]
        medal_name: Option<String>,
        #[serde(default)]
        medal_level: u8,
    },
    Gift {
        user: String,
        gift_name: String,
        #[serde(default = "default_one_u32")]
        count: u32,
        #[serde(default)]
        price: Option<f32>,
    },
    #[serde(alias = "captain")]
    Guard {
        user: String,
        /// 1 = 总督, 2 = 提督, 3 = 舰长
        #[serde(default = "default_guard_captain")]
        level: u8,
        #[serde(default = "default_one_u32")]
        count: u32,
    },
    Enter {
        user: String,
        #[serde(default)]
        guard_level: u8,
    },
    Like {
        user: String,
        #[serde(default = "default_one_u32")]
        count: u32,
    },
    Follow {
        user: String,
    },
}

#[derive(Clone, Debug)]
pub struct DanmakuEntry {
    pub user: String,
    pub text: String,
    pub guard_level: u8,
    pub medal_name: Option<String>,
    pub medal_level: u8,
    pub sc_price: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActivityKind {
    Gift,
    Guard(u8),
    Enter,
    Like,
    Follow,
    System,
}

#[derive(Clone, Debug)]
pub struct ActivityEntry {
    pub user: String,
    pub kind: ActivityKind,
    pub detail: String,
    pub highlight: Option<String>,
}

#[derive(Default)]
struct MetaFeedState {
    queue: Vec<(String, String)>, // (tag e.g. "#12345", title)
    danmaku: VecDeque<DanmakuEntry>,
    events: VecDeque<ActivityEntry>,
}

static META_STATE: OnceCell<Mutex<MetaFeedState>> = OnceCell::new();
static FEED_REVISION: AtomicU64 = AtomicU64::new(1);
static WINDOW_OPEN: AtomicBool = AtomicBool::new(false);
static OFFSCREEN_WORKER_STARTED: AtomicBool = AtomicBool::new(false);
static LATEST_PLM_FRAME: OnceCell<Mutex<Option<(u64, std::sync::Arc<Vec<u8>>)>>> = OnceCell::new();

pub fn latest_offscreen_bgra() -> Option<(u64, std::sync::Arc<Vec<u8>>)> {
    LATEST_PLM_FRAME
        .get()
        .and_then(|c| c.lock().ok().and_then(|g| g.clone()))
}

#[cfg(not(windows))]
pub fn start_offscreen_worker() {}

#[cfg(windows)]
pub fn start_offscreen_worker() {
    if OFFSCREEN_WORKER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("phira-plm-offscreen".to_string())
        .spawn(win_impl::run_offscreen_worker);
}

#[cfg(not(windows))]
pub fn hit_test_tournament_y(_y_1x: i32) -> Option<(u8, String)> {
    None
}

#[cfg(windows)]
pub fn hit_test_tournament_y(y_1x: i32) -> Option<(u8, String)> {
    win_impl::hit_test_y(y_1x)
}

fn state() -> &'static Mutex<MetaFeedState> {
    META_STATE.get_or_init(|| Mutex::new(MetaFeedState::default()))
}

pub fn push_queue_item(tag: String, title: String) {
    if let Ok(mut g) = state().lock() {
        g.queue.push((tag, title));
        FEED_REVISION.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn list_queue_items() -> Vec<(String, String)> {
    state()
        .lock()
        .map(|g| g.queue.clone())
        .unwrap_or_default()
}

pub fn remove_queue_item(index: usize) -> bool {
    if let Ok(mut g) = state().lock() {
        if index < g.queue.len() {
            g.queue.remove(index);
            FEED_REVISION.fetch_add(1, Ordering::Relaxed);
            return true;
        }
    }
    false
}

pub fn move_queue_item(index: usize, delta: isize) -> bool {
    if let Ok(mut g) = state().lock() {
        let len = g.queue.len();
        if index < len {
            let target = index as isize + delta;
            if target >= 0 && (target as usize) < len && target as usize != index {
                g.queue.swap(index, target as usize);
                FEED_REVISION.fetch_add(1, Ordering::Relaxed);
                return true;
            }
        }
    }
    false
}

pub fn pop_front_queue_item() -> Option<(String, String)> {
    if let Ok(mut g) = state().lock() {
        if !g.queue.is_empty() {
            let item = g.queue.remove(0);
            FEED_REVISION.fetch_add(1, Ordering::Relaxed);
            return Some(item);
        }
    }
    None
}

pub fn clear_queue() {
    if let Ok(mut g) = state().lock() {
        g.queue.clear();
        FEED_REVISION.fetch_add(1, Ordering::Relaxed);
    }
}

/// Parses `@PLR` song request syntax from danmaku/SC text:
/// - `@PLR12345` -> `("#12345", "")`
/// - `@PLR这是标题` -> `("", "这是标题")`
/// - `@PLR12345+这是标题` -> `("#12345", "这是标题")`
pub fn parse_plr_request(text: &str) -> Option<(String, String)> {
    let trimmed = text.trim();
    let mut rest_opt: Option<&str> = None;
    for (idx, ch) in trimmed.char_indices() {
        if ch == '@' || ch == '＠' {
            let after_at = &trimmed[idx + ch.len_utf8()..];
            if after_at.len() >= 3
                && after_at.is_char_boundary(3)
                && after_at[..3].eq_ignore_ascii_case("plr")
            {
                let candidate = after_at[3..].trim();
                if !candidate.is_empty() {
                    rest_opt = Some(candidate);
                    break;
                }
            }
        }
    }
    let rest = rest_opt?;
    if let Some((left, right)) = rest.split_once('+') {
        let l = left.trim();
        let r = right.trim();
        if !l.is_empty() && l.chars().all(|c| c.is_ascii_digit()) && !r.is_empty() {
            return Some((format!("#{l}"), r.to_string()));
        }
        return Some((String::new(), rest.to_string()));
    }
    if rest.chars().all(|c| c.is_ascii_digit()) {
        return Some((format!("#{rest}"), String::new()));
    }
    Some((String::new(), rest.to_string()))
}

fn guard_level_name(level: u8) -> &'static str {
    match level {
        1 => "总督",
        2 => "提督",
        3 => "舰长",
        _ => "舰队",
    }
}

/// Automatically removes the first queue entry matching the currently playing chart
/// (by exact chart ID first, then case-insensitive title match).
pub fn remove_matching_queue_item(chart_id: Option<i32>, chart_name: &str) -> bool {
    let norm_name = chart_name.trim().to_ascii_lowercase();
    let id_str = chart_id.map(|id| id.to_string());
    if let Ok(mut g) = state().lock() {
        let pos = if let Some(ref cid) = id_str {
            g.queue.iter().position(|(tag, _)| {
                let clean_tag = tag.trim().trim_start_matches('#');
                !clean_tag.is_empty() && clean_tag == cid
            })
        } else {
            None
        }
        .or_else(|| {
            if norm_name.is_empty() {
                return None;
            }
            g.queue.iter().position(|(_, title)| {
                let qt = title.trim().to_ascii_lowercase();
                if qt.is_empty() {
                    return false;
                }
                qt == norm_name
                    || (qt.chars().count() >= 2 && (norm_name.contains(&qt) || qt.contains(&norm_name)))
            })
        });
        if let Some(idx) = pos {
            g.queue.remove(idx);
            FEED_REVISION.fetch_add(1, Ordering::Relaxed);
            return true;
        }
    }
    false
}

/// Ingests a structured `LiveEvent` into PLM's danmaku/activity feeds and automatically
/// enqueues `@PLR...` requests found in Danmaku / SuperChat messages.
/// Returns `true` if a song request was added to the queue.
pub fn ingest_live_event(ev: LiveEvent) -> bool {
    let mut queued = false;
    let mut queued_label: Option<String> = None;

    if let Ok(mut g) = state().lock() {
        match ev {
            LiveEvent::Danmaku {
                user,
                text,
                guard_level,
                medal_name,
                medal_level,
            } => {
                if let Some((tag, title)) = parse_plr_request(&text) {
                    let exists = g.queue.iter().any(|(t, n)| {
                        (!tag.is_empty() && t == &tag)
                            || (!title.is_empty() && n.eq_ignore_ascii_case(&title))
                    });
                    if !exists {
                        queued_label = Some(if title.is_empty() {
                            tag.clone()
                        } else if tag.is_empty() {
                            title.clone()
                        } else {
                            format!("{tag} {title}")
                        });
                        g.queue.push((tag, title));
                        queued = true;
                    }
                }
                g.danmaku.push_back(DanmakuEntry {
                    user,
                    text,
                    guard_level,
                    medal_name: medal_name.filter(|m| !m.trim().is_empty()),
                    medal_level,
                    sc_price: None,
                });
                while g.danmaku.len() > 64 {
                    g.danmaku.pop_front();
                }
            }
            LiveEvent::SuperChat {
                user,
                text,
                price,
                guard_level,
                medal_name,
                medal_level,
            } => {
                if let Some((tag, title)) = parse_plr_request(&text) {
                    let exists = g.queue.iter().any(|(t, n)| {
                        (!tag.is_empty() && t == &tag)
                            || (!title.is_empty() && n.eq_ignore_ascii_case(&title))
                    });
                    if !exists {
                        queued_label = Some(if title.is_empty() {
                            tag.clone()
                        } else if tag.is_empty() {
                            title.clone()
                        } else {
                            format!("{tag} {title}")
                        });
                        g.queue.push((tag, title));
                        queued = true;
                    }
                }
                g.danmaku.push_back(DanmakuEntry {
                    user,
                    text,
                    guard_level,
                    medal_name: medal_name.filter(|m| !m.trim().is_empty()),
                    medal_level,
                    sc_price: Some(price.max(1.0)),
                });
                while g.danmaku.len() > 64 {
                    g.danmaku.pop_front();
                }
            }
            LiveEvent::Gift {
                user,
                gift_name,
                count,
                price,
            } => {
                let cnt = count.max(1);
                let detail = format!("送出 {gift_name} ×{cnt}");
                let highlight = price
                    .filter(|&p| p >= 1.0)
                    .map(|p| format!("¥{:.0}", p));
                g.events.push_back(ActivityEntry {
                    user,
                    kind: ActivityKind::Gift,
                    detail,
                    highlight,
                });
                while g.events.len() > 32 {
                    g.events.pop_front();
                }
            }
            LiveEvent::Guard { user, level, count } => {
                let lvl_name = guard_level_name(level);
                let detail = if count > 1 {
                    format!("开通了 {lvl_name} ×{count}")
                } else {
                    format!("开通了 {lvl_name}")
                };
                g.events.push_back(ActivityEntry {
                    user,
                    kind: ActivityKind::Guard(level),
                    detail,
                    highlight: Some(lvl_name.to_string()),
                });
                while g.events.len() > 32 {
                    g.events.pop_front();
                }
            }
            LiveEvent::Enter { user, guard_level } => {
                let highlight = if guard_level > 0 {
                    Some(guard_level_name(guard_level).to_string())
                } else {
                    None
                };
                g.events.push_back(ActivityEntry {
                    user,
                    kind: ActivityKind::Enter,
                    detail: "进入直播间".to_string(),
                    highlight,
                });
                while g.events.len() > 32 {
                    g.events.pop_front();
                }
            }
            LiveEvent::Like { user, count } => {
                let detail = if count > 1 {
                    format!("点赞了直播间 ×{count}")
                } else {
                    "点赞了直播间".to_string()
                };
                g.events.push_back(ActivityEntry {
                    user,
                    kind: ActivityKind::Like,
                    detail,
                    highlight: None,
                });
                while g.events.len() > 32 {
                    g.events.pop_front();
                }
            }
            LiveEvent::Follow { user } => {
                g.events.push_back(ActivityEntry {
                    user,
                    kind: ActivityKind::Follow,
                    detail: "关注了主播".to_string(),
                    highlight: None,
                });
                while g.events.len() > 32 {
                    g.events.pop_front();
                }
            }
        }
        FEED_REVISION.fetch_add(1, Ordering::Relaxed);
    }

    if let Some(label) = queued_label {
        crate::mirror::push_director_toast(format!("弹幕点歌入队: {label}"), crate::mirror::ToastKind::Ok);
    }
    queued
}

pub fn push_danmaku(user: String, text: String) {
    let _ = ingest_live_event(LiveEvent::Danmaku {
        user,
        text,
        guard_level: 0,
        medal_name: None,
        medal_level: 0,
    });
}

pub fn push_event_feed(text: String) {
    if let Ok(mut g) = state().lock() {
        g.events.push_back(ActivityEntry {
            user: String::new(),
            kind: ActivityKind::System,
            detail: text,
            highlight: None,
        });
        while g.events.len() > 32 {
            g.events.pop_front();
        }
        FEED_REVISION.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn is_open() -> bool {
    WINDOW_OPEN.load(Ordering::Relaxed)
}

#[cfg(not(windows))]
pub fn open_window() {}

#[cfg(windows)]
pub fn open_window() {
    if WINDOW_OPEN.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::Builder::new()
        .name("phira-live-metadata".to_string())
        .spawn(|| {
            win_impl::run_window();
        })
        .ok();
}

#[cfg(windows)]
pub fn close_window() {
    WINDOW_OPEN.store(false, Ordering::SeqCst);
}

#[cfg(not(windows))]
pub fn close_window() {}

#[cfg(windows)]
mod win_impl {
    use super::*;
    use crate::companion_ui::{
        aa_circle, aa_poly, blend_rect, blit_bgra_scaled, downsample_2x_bgra, draw_slanted_bar,
        draw_text_center, draw_text_line, draw_text_right, ellipsize_text, is_artwork_active,
        measure_text_px, sample_shared_canvas_bgra, shared_artwork_version, FontRole,
    };
    use std::ffi::c_void;
    use std::hash::{Hash, Hasher};
    use std::ptr::{null, null_mut};

    type HWND = *mut c_void;
    type HDC = *mut c_void;
    type HGDIOBJ = *mut c_void;
    type HBITMAP = *mut c_void;
    type HINSTANCE = *mut c_void;
    type HICON = *mut c_void;
    type HCURSOR = *mut c_void;
    type HBRUSH = *mut c_void;
    type LRESULT = isize;
    type WPARAM = usize;
    type LPARAM = isize;

    const WS_POPUP: u32 = 0x80000000;
    const WS_VISIBLE: u32 = 0x10000000;
    const WM_DESTROY: u32 = 0x0002;
    const WM_PAINT: u32 = 0x000F;
    const WM_CLOSE: u32 = 0x0010;
    const WM_ERASEBKGND: u32 = 0x0014;
    const WM_SETICON: u32 = 0x0080;
    const WM_NCLBUTTONDOWN: u32 = 0x00A1;
    const WM_LBUTTONDOWN: u32 = 0x0201;
    const HTCAPTION: WPARAM = 2;
    const ICON_SMALL: usize = 0;
    const ICON_BIG: usize = 1;
    const PM_REMOVE: u32 = 0x0001;
    const SRCCOPY: u32 = 0x00CC0020;

    #[repr(C)]
    struct POINT {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct RECT {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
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
    struct WNDCLASSW {
        style: u32,
        lpfn_wnd_proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: HINSTANCE,
        h_icon: HICON,
        h_cursor: HCURSOR,
        hbr_background: HBRUSH,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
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
        fn DefWindowProcW(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT;
        fn PeekMessageW(msg: *mut MSG, hwnd: HWND, min: u32, max: u32, remove: u32) -> i32;
        fn TranslateMessage(msg: *const MSG) -> i32;
        fn DispatchMessageW(msg: *const MSG) -> LRESULT;
        fn PostQuitMessage(code: i32);
        fn DestroyWindow(hwnd: HWND) -> i32;
        fn InvalidateRect(hwnd: HWND, rect: *const RECT, erase: i32) -> i32;
        fn UpdateWindow(hwnd: HWND) -> i32;
        fn BeginPaint(hwnd: HWND, ps: *mut PAINTSTRUCT) -> HDC;
        fn EndPaint(hwnd: HWND, ps: *const PAINTSTRUCT) -> i32;
        fn ReleaseCapture() -> i32;
        fn SendMessageW(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT;
        fn CreateIconIndirect(info: *const ICONINFO) -> HICON;
        fn DestroyIcon(icon: HICON) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(hdc: HDC) -> HDC;
        fn DeleteDC(hdc: HDC) -> i32;
        fn SelectObject(hdc: HDC, obj: HGDIOBJ) -> HGDIOBJ;
        fn DeleteObject(obj: HGDIOBJ) -> i32;
        fn GdiFlush() -> i32;
        fn CreateBitmap(w: i32, h: i32, planes: u32, bpp: u32, bits: *const c_void) -> HBITMAP;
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
        fn CreateDIBSection(
            hdc: HDC,
            bmi: *const BITMAPINFOHEADER,
            usage: u32,
            bits: *mut *mut c_void,
            section: *mut c_void,
            offset: u32,
        ) -> HBITMAP;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> HINSTANCE;
    }

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmFlush() -> i32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn build_phira_hicon() -> HICON {
        let Some((rgba, w, h)) = crate::track_window::get_window_icon_rgba() else {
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

    struct HitRow {
        y0: i32, // 1x logical window coordinates
        y1: i32,
        slot: u8,
        peer_ip: String,
    }

    static CLICK_ROWS: OnceCell<Mutex<Vec<HitRow>>> = OnceCell::new();

    fn click_rows() -> &'static Mutex<Vec<HitRow>> {
        CLICK_ROWS.get_or_init(|| Mutex::new(Vec::new()))
    }

    struct PlmSurface {
        out_dc: HDC,
        out_dib: HBITMAP,
        out_old: HGDIOBJ,
        out_bits: *mut u8,
        hi_buf: Vec<u8>,
        bg_ver: u64,
        bg_pixels: Vec<u8>,
        thumb: Option<(u32, u32, Vec<u8>)>,
        last_digest: u64,
    }

    impl PlmSurface {
        unsafe fn new() -> Self {
            let out_dc = CreateCompatibleDC(null_mut());
            let bmi = BITMAPINFOHEADER {
                bi_size: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                bi_width: PLM_W,
                bi_height: -PLM_H,
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: 0,
                bi_size_image: 0,
                bi_x_pels_per_meter: 0,
                bi_y_pels_per_meter: 0,
                bi_clr_used: 0,
                bi_clr_important: 0,
            };
            let mut out_bits: *mut c_void = null_mut();
            let out_dib = CreateDIBSection(out_dc, &bmi, 0, &mut out_bits, null_mut(), 0);
            let out_old = SelectObject(out_dc, out_dib);
            let hw = (PLM_W * 2) as usize;
            let hh = (PLM_H * 2) as usize;
            Self {
                out_dc,
                out_dib,
                out_old,
                out_bits: out_bits as *mut u8,
                hi_buf: vec![0u8; hw * hh * 4],
                bg_ver: u64::MAX,
                bg_pixels: Vec::new(),
                thumb: None,
                last_digest: 0,
            }
        }
    }

    impl Drop for PlmSurface {
        fn drop(&mut self) {
            unsafe {
                if !self.out_dib.is_null() {
                    SelectObject(self.out_dc, self.out_old);
                    DeleteObject(self.out_dib);
                    DeleteDC(self.out_dc);
                }
            }
        }
    }

    thread_local! {
        static SURF: std::cell::RefCell<Option<PlmSurface>> = const { std::cell::RefCell::new(None) };
    }

    /// Computes a fast 64-bit state digest so we only re-rasterize the 1448x3520 2x SSAA canvas
    /// when artwork, live scores, connection state, song selection, or chat/feed actually change.
    fn compute_state_digest() -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        shared_artwork_version().hash(&mut h);
        is_artwork_active().hash(&mut h);
        FEED_REVISION.load(Ordering::Relaxed).hash(&mut h);
        let t_mode = crate::mirror::host_tournament_mode();
        t_mode.hash(&mut h);
        if t_mode {
            crate::mirror::get_active_hub_slot().hash(&mut h);
            crate::mirror::get_host_tournament_chart_name().hash(&mut h);
            let msum = crate::tournament::get_match_summary();
            (msum.format as u8).hash(&mut h);
            msum.red_wins.hash(&mut h);
            msum.blue_wins.hash(&mut h);
            msum.red_name.hash(&mut h);
            msum.blue_name.hash(&mut h);
            (msum.view_mode as u8).hash(&mut h);
            msum.dual_left.hash(&mut h);
            msum.dual_right.hash(&mut h);
            for c in crate::mirror::list_hub_clients() {
                c.slot.hash(&mut h);
                c.online.hash(&mut h);
                c.team.hash(&mut h);
                c.peer_ip.hash(&mut h);
                c.player_name.hash(&mut h);
                c.chart_ready.hash(&mut h);
                c.live_score.hash(&mut h);
                c.total_score.hash(&mut h);
                c.combo.hash(&mut h);
                ((c.live_acc * 100.0).round() as i32).hash(&mut h);
            }
        } else {
            crate::mirror::get_connected_peer().hash(&mut h);
            crate::mirror::get_peer_status().hash(&mut h);
            crate::mirror::get_peer_status_tag().hash(&mut h);
            if let Some((cid, cname, clvl, cdiff)) = crate::track_window::current_chart_brief() {
                true.hash(&mut h);
                cid.hash(&mut h);
                cname.hash(&mut h);
                clvl.hash(&mut h);
                ((cdiff * 10.0).round() as i32).hash(&mut h);
            } else {
                false.hash(&mut h);
            }
        }
        h.finish().max(1)
    }

    fn sc_tier_accent(price: f32) -> (u8, u8, u8) {
        if price >= 1000.0 {
            (218, 54, 86) // Crimson
        } else if price >= 500.0 {
            (226, 102, 42) // Orange
        } else if price >= 100.0 {
            (224, 162, 38) // Amber / Gold
        } else if price >= 50.0 {
            (32, 168, 188) // Cyan / Teal
        } else {
            (46, 122, 214) // Royal Blue
        }
    }

    fn guard_badge_color(level: u8) -> (u8, u8, u8) {
        match level {
            1 => (224, 72, 92),  // 总督 Crimson-Gold
            2 => (154, 92, 232), // 提督 Violet
            _ => (46, 152, 228), // 舰长 Cyan-Blue
        }
    }

    fn medal_badge_color(level: u8) -> (u8, u8, u8) {
        if level >= 21 {
            (196, 134, 42)
        } else if level >= 11 {
            (114, 92, 198)
        } else {
            (44, 132, 156)
        }
    }

    fn user_name_color(guard_level: u8) -> (u8, u8, u8, u8) {
        match guard_level {
            1 => (255, 216, 118, 255),
            2 => (220, 186, 255, 255),
            3 => (116, 224, 255, 255),
            _ => (134, 214, 255, 248),
        }
    }

    fn activity_accent_color(kind: &ActivityKind) -> (u8, u8, u8, u8) {
        match kind {
            ActivityKind::Gift => (255, 226, 138, 250),
            ActivityKind::Guard(_) => (232, 206, 255, 255),
            ActivityKind::Follow => (126, 242, 192, 246),
            ActivityKind::Like => (255, 168, 198, 246),
            ActivityKind::Enter => (182, 208, 236, 228),
            ActivityKind::System => (244, 234, 204, 242),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_inline_pill(
        buf: &mut [u8],
        w: i32,
        h: i32,
        x: f32,
        cy: f32,
        font_px: f32,
        label: &str,
        bg: (u8, u8, u8, u8),
        fg: (u8, u8, u8, u8),
        s: f32,
    ) -> f32 {
        let tw = measure_text_px(FontRole::Bold, font_px, label, false);
        let pad_x = 7.0 * s;
        let pw = tw + pad_x * 2.0;
        let ph = font_px + 8.0 * s;
        let x0 = x.round() as i32;
        let x1 = (x + pw).round() as i32;
        let y0 = (cy - ph * 0.5).round() as i32;
        let y1 = (cy + ph * 0.5).round() as i32;
        blend_rect(buf, w, h, x0, y0, x1, y1, bg.0, bg.1, bg.2, bg.3);
        let px1 = (s.round() as i32).max(1);
        blend_rect(buf, w, h, x0, y0, x1, y0 + px1, 255, 255, 255, 52);
        draw_text_line(buf, w, h, FontRole::Bold, font_px, x + pad_x, cy, label, fg, false, true);
        pw
    }

    /// Draws a recessed frosted Phigros glass panel (sharp rectangular corners matching PLT).
    #[allow(clippy::too_many_arguments)]
    fn draw_glass_panel(buf: &mut [u8], w: i32, h: i32, x0: i32, y0: i32, x1: i32, y1: i32, alpha: u8, px1: i32) {
        blend_rect(buf, w, h, x0, y0, x1, y1, 7, 10, 18, alpha);
        blend_rect(buf, w, h, x0, y0, x1, y0 + px1, 255, 255, 255, 22);
        blend_rect(buf, w, h, x0, y1 - px1, x1, y1, 255, 255, 255, 16);
        blend_rect(buf, w, h, x0, y0, x0 + px1, y1, 255, 255, 255, 14);
        blend_rect(buf, w, h, x1 - px1, y0, x1, y1, 255, 255, 255, 14);
    }

    /// Draws a crisp horizontal section divider across PLM.
    fn draw_section_divider(buf: &mut [u8], w: i32, h: i32, y: i32, px1: i32) {
        blend_rect(buf, w, h, 0, y, w, y + px1, 255, 255, 255, 26);
        blend_rect(buf, w, h, 0, y + px1, w, y + px1 * 2, 0, 0, 0, 68);
    }

    /// Draws Phigros's slanted 3-bar queue emblem (`≡`) matching the user's Normal Mode sketch.
    #[allow(clippy::too_many_arguments)]
    fn draw_slanted_list_icon(buf: &mut [u8], w: i32, h: i32, x: f32, cy: f32, s: f32, rgba: (u8, u8, u8, u8)) {
        let bar_h = 3.8 * s;
        let gap = 9.0 * s;
        let skew = 3.2 * s;
        let widths = [28.0 * s, 23.0 * s, 18.0 * s];
        for (i, &bw) in widths.iter().enumerate() {
            let row_cy = cy + (i as f32 - 1.0) * gap;
            let top = row_cy - bar_h * 0.5;
            let bot = row_cy + bar_h * 0.5;
            let ox = x + (2.0 - i as f32) * (skew * 0.55);
            aa_poly(
                buf,
                w,
                h,
                &[
                    (ox + skew, top),
                    (ox + skew + bw, top),
                    (ox + bw, bot),
                    (ox, bot),
                ],
                rgba.0,
                rgba.1,
                rgba.2,
                rgba.3,
            );
        }
    }

    /// Renders a Phigros editorial section header: slanted `/` bar + Bold title + right micro-tag.
    #[allow(clippy::too_many_arguments)]
    fn draw_section_header(
        buf: &mut [u8],
        w: i32,
        h: i32,
        pad_x: i32,
        cy: f32,
        s: f32,
        accent: (u8, u8, u8, u8),
        list_emblem: bool,
        title: &str,
        right_tag: &str,
        right_col: (u8, u8, u8, u8),
    ) {
        let title_px = 34.0 * s;
        let tag_px = 20.0 * s;
        let text_x = if list_emblem {
            draw_slanted_list_icon(buf, w, h, pad_x as f32, cy, s, accent);
            pad_x as f32 + 44.0 * s
        } else {
            let bar_w = 6.0 * s;
            let skew = 9.0 * s;
            draw_slanted_bar(
                buf,
                w,
                h,
                pad_x as f32,
                cy - 15.5 * s,
                cy + 15.5 * s,
                bar_w,
                skew,
                accent,
            );
            pad_x as f32 + skew + bar_w + 14.0 * s
        };
        draw_text_line(
            buf,
            w,
            h,
            FontRole::Bold,
            title_px,
            text_x,
            cy,
            title,
            (246, 250, 255, 255),
            false,
            true,
        );
        if !right_tag.is_empty() {
            draw_text_right(
                buf,
                w,
                h,
                FontRole::Phigros,
                tag_px,
                (w - pad_x) as f32,
                cy,
                right_tag,
                right_col,
                false,
                true,
            );
        }
    }

    fn render_plm_2x(surf: &mut PlmSurface) {
        let w = PLM_W * 2;
        let h = PLM_H * 2;
        let s = 2.0f32;
        let si = |v: i32| -> i32 { v * 2 };
        let sf = |v: f32| -> f32 { v * s };
        let px1 = 2; // 1 physical pixel after 2x2 SSAA downsample

        let art_ver = shared_artwork_version();
        if surf.bg_ver != art_ver || surf.bg_pixels.len() != (w * h * 4) as usize {
            // Sample PLM's exact bottom-left slice [0..768, 400..2160] from the shared 3072x2160 canvas!
            let (ver, bg, thumb) = sample_shared_canvas_bgra(
                w,
                h,
                0.0,
                400.0 / 2160.0,
                768.0 / 3072.0,
                1.0,
            );
            surf.bg_ver = ver;
            surf.bg_pixels = bg;
            surf.thumb = thumb;
        }

        let pixels = &mut surf.hi_buf;
        pixels.copy_from_slice(&surf.bg_pixels);

        // Non-gameplay: original frosted dark glass veil (alpha 146) for clear distinction from PL's shared background.
        // Gameplay: matches PLT's base veil (alpha 96) with no top seam border so PLT + PLM merge into 1 unbroken backdrop!
        let in_game = is_artwork_active();
        let base_veil_a = if in_game { 96 } else { 146 };
        blend_rect(pixels, w, h, 0, 0, w, h, 8, 12, 20, base_veil_a);
        blend_rect(pixels, w, h, 0, h - px1, w, h, 255, 255, 255, 22);
        blend_rect(pixels, w, h, 0, 0, px1, h, 255, 255, 255, 22);
        blend_rect(pixels, w, h, w - px1, 0, w, h, 255, 255, 255, 26); // Right vertical border separating PLM & PL

        let (queue_items, danmaku_items, event_items) = if let Ok(g) = state().lock() {
            (
                g.queue.clone(),
                g.danmaku.iter().cloned().collect::<Vec<_>>(),
                g.events.iter().cloned().collect::<Vec<_>>(),
            )
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };

        let pad_x = si(20);
        let panel_x0 = si(18);
        let panel_x1 = w - si(18);
        let muted_tag = (148, 163, 184, 210);
        let empty_caption = (148, 163, 184, 152);

        if crate::mirror::host_tournament_mode() {
            // ==================== TOURNAMENT MODE (ADAPTIVE 3-ZONE LAYOUT) ====================
            let clients = crate::mirror::list_hub_clients_delayed();
            let active_slot = crate::mirror::get_active_hub_slot();
            let (_view_mode, view_slots) = crate::mirror::resolve_tournament_view_slots();
            let match_sum = crate::tournament::get_match_summary();
            let n = clients.len();
            let n_clamped = n.clamp(1, 12);

            // Adaptive row heights (in 1x logical pixels) sized for crisp 1080p downsampling
            let player_row_1x: i32 = match n_clamped {
                0..=4 => 112,
                5 => 96,
                6..=8 => 78,
                _ => 62,
            };
            let lb_row_1x: i32 = match n_clamped {
                0..=4 => 74,
                5 => 64,
                6..=8 => 54,
                _ => 44,
            };
            let row_gap_1x = 6;

            // --- Section 1: Live Players (A, B, C, D, E...) ---
            let mut y_1x = 16;
            let series_tag = if match_sum.format.is_bo() {
                format!(
                    "{}  ·  {} : {}",
                    match_sum.format.label(),
                    match_sum.red_wins,
                    match_sum.blue_wins
                )
            } else {
                String::new()
            };
            draw_section_header(
                pixels,
                w,
                h,
                pad_x,
                sf((y_1x + 26) as f32),
                s,
                (66, 205, 255, 245),
                false,
                "选手",
                &series_tag,
                (250, 218, 118, 245),
            );
            y_1x += 62;

            let mut new_hit_rows = Vec::new();
            if clients.is_empty() {
                let card_y0 = si(y_1x);
                let card_y1 = si(y_1x + player_row_1x - row_gap_1x);
                draw_glass_panel(pixels, w, h, panel_x0, card_y0, panel_x1, card_y1, 134, px1);
                draw_text_center(
                    pixels,
                    w,
                    h,
                    FontRole::Regular,
                    sf(24.0),
                    w as f32 * 0.5,
                    (card_y0 + card_y1) as f32 * 0.5,
                    "等待设备连接",
                    empty_caption,
                    false,
                    true,
                );
                y_1x += player_row_1x;
            } else {
                let letter_px = if n_clamped <= 5 { sf(44.0) } else { sf(34.0) };
                let score_px = if n_clamped <= 5 { sf(38.0) } else { sf(30.0) };
                let acc_px = if n_clamped <= 5 { sf(28.0) } else { sf(23.0) };
                let name_px = if n_clamped <= 5 { sf(23.0) } else { sf(19.0) };
                let sub_px = if n_clamped <= 5 { sf(18.5) } else { sf(16.0) };

                for client in clients.iter().take(12) {
                    let is_active = client.slot == active_slot;
                    let is_on_air = is_active || view_slots.contains(&client.slot);
                    let letter = ((b'A' + (client.slot % 26)) as char).to_string();
                    let row_top_1x = y_1x;
                    let row_bot_1x = y_1x + player_row_1x - row_gap_1x;
                    let cy0 = si(row_top_1x);
                    let cy1 = si(row_bot_1x);
                    let mid_y = (cy0 + cy1) as f32 * 0.5;

                    let bar_col = match client.team {
                        1 => (255, 92, 114, 250),
                        2 => (78, 186, 255, 250),
                        _ => (74, 214, 255, 250),
                    };

                    if is_active {
                        let (br, bg_c, bb) = match client.team {
                            1 => (128, 32, 48),
                            2 => (24, 92, 148),
                            _ => (24, 92, 146),
                        };
                        blend_rect(pixels, w, h, panel_x0, cy0, panel_x1, cy1, br, bg_c, bb, 98);
                        blend_rect(pixels, w, h, panel_x0, cy0, panel_x1, cy0 + px1, bar_col.0, bar_col.1, bar_col.2, 92);
                        blend_rect(pixels, w, h, panel_x0, cy1 - px1, panel_x1, cy1, bar_col.0, bar_col.1, bar_col.2, 58);
                        blend_rect(pixels, w, h, panel_x0, cy0, panel_x0 + px1, cy1, bar_col.0, bar_col.1, bar_col.2, 52);
                        blend_rect(pixels, w, h, panel_x1 - px1, cy0, panel_x1, cy1, bar_col.0, bar_col.1, bar_col.2, 52);
                        draw_slanted_bar(
                            pixels,
                            w,
                            h,
                            (panel_x0 + si(8)) as f32,
                            (cy0 + si(10)) as f32,
                            (cy1 - si(10)) as f32,
                            sf(5.5),
                            sf(7.0),
                            bar_col,
                        );
                    } else if is_on_air {
                        blend_rect(pixels, w, h, panel_x0, cy0, panel_x1, cy1, 18, 52, 86, 86);
                        blend_rect(pixels, w, h, panel_x0, cy0, panel_x1, cy0 + px1, bar_col.0, bar_col.1, bar_col.2, 64);
                        blend_rect(pixels, w, h, panel_x0, cy1 - px1, panel_x1, cy1, bar_col.0, bar_col.1, bar_col.2, 38);
                        draw_slanted_bar(
                            pixels,
                            w,
                            h,
                            (panel_x0 + si(8)) as f32,
                            (cy0 + si(12)) as f32,
                            (cy1 - si(12)) as f32,
                            sf(4.0),
                            sf(6.0),
                            (bar_col.0, bar_col.1, bar_col.2, 200),
                        );
                    } else {
                        draw_glass_panel(pixels, w, h, panel_x0, cy0, panel_x1, cy1, 136, px1);
                        if client.team == 1 || client.team == 2 {
                            blend_rect(
                                pixels,
                                w,
                                h,
                                panel_x0,
                                cy0 + si(8),
                                panel_x0 + si(4),
                                cy1 - si(8),
                                bar_col.0,
                                bar_col.1,
                                bar_col.2,
                                210,
                            );
                        }
                    }

                    // Seat Letter (A, B, C...)
                    let letter_col = if is_on_air {
                        (bar_col.0, bar_col.1, bar_col.2, 255)
                    } else {
                        (244, 248, 255, 250)
                    };
                    draw_text_line(
                        pixels,
                        w,
                        h,
                        FontRole::Phigros,
                        letter_px,
                        sf(40.0),
                        mid_y,
                        &letter,
                        letter_col,
                        false,
                        true,
                    );

                    // Player bound name + live status/combo stacked cleanly
                    let (dot_col, badge_str, badge_col) = if !client.online {
                        (
                            (255, 112, 124, 245),
                            "重连中".to_string(),
                            (255, 148, 156, 230),
                        )
                    } else if client.combo > 1 {
                        (
                            (96, 220, 255, 245),
                            format!("{}x", client.combo),
                            (162, 224, 255, 225),
                        )
                    } else if client.chart_ready {
                        (
                            (96, 240, 162, 245),
                            "就绪".to_string(),
                            (118, 238, 174, 220),
                        )
                    } else if client.live_score > 0 {
                        (
                            (96, 220, 255, 245),
                            "演奏中".to_string(),
                            (148, 214, 248, 215),
                        )
                    } else {
                        ((245, 206, 98, 215), "待命".to_string(), (140, 156, 180, 195))
                    };
                    let pname = client.display_label();
                    let safe_pname = ellipsize_text(FontRole::Bold, name_px, &pname, sf(228.0), false);
                    let top_line_y = mid_y - sf(12.0);
                    let bot_line_y = mid_y + sf(14.0);
                    draw_text_line(
                        pixels,
                        w,
                        h,
                        FontRole::Bold,
                        name_px,
                        sf(96.0),
                        top_line_y,
                        &safe_pname,
                        (242, 247, 255, 248),
                        false,
                        true,
                    );
                    aa_circle(
                        pixels,
                        w,
                        h,
                        sf(102.0),
                        bot_line_y,
                        sf(4.5),
                        dot_col.0,
                        dot_col.1,
                        dot_col.2,
                        dot_col.3,
                    );
                    let team_prefix = match client.team {
                        1 => "红 · ",
                        2 => "蓝 · ",
                        _ => "",
                    };
                    let full_sub = format!("{team_prefix}{badge_str}");
                    draw_text_line(
                        pixels,
                        w,
                        h,
                        FontRole::Regular,
                        sub_px,
                        sf(115.0),
                        bot_line_y,
                        &full_sub,
                        badge_col,
                        false,
                        true,
                    );

                    // Accuracy (e.g. 99.20%) — tabular Phigros numerals
                    let acc_str = format!("{:.2}%", client.live_acc);
                    let acc_col = if client.live_score == 0 && !client.chart_ready {
                        (148, 163, 184, 205)
                    } else if client.live_acc >= 99.0 {
                        (253, 230, 138, 250)
                    } else {
                        (236, 244, 255, 245)
                    };
                    draw_text_right(
                        pixels,
                        w,
                        h,
                        FontRole::Phigros,
                        acc_px,
                        sf(474.0),
                        mid_y,
                        &acc_str,
                        acc_col,
                        true,
                        true,
                    );

                    // 7-digit zero-padded Live Score (e.g. 0438526) — far right anchor
                    let score_str = format!("{:07}", client.live_score);
                    let score_col = if client.live_score > 0 || is_active {
                        (255, 255, 255, 255)
                    } else {
                        (172, 186, 208, 220)
                    };
                    draw_text_right(
                        pixels,
                        w,
                        h,
                        FontRole::Phigros,
                        score_px,
                        (panel_x1 - si(18)) as f32,
                        mid_y,
                        &score_str,
                        score_col,
                        true,
                        true,
                    );

                    new_hit_rows.push(HitRow {
                        y0: row_top_1x,
                        y1: row_bot_1x,
                        slot: client.slot,
                        peer_ip: client.peer_ip.clone(),
                    });
                    y_1x += player_row_1x;
                }
            }
            if let Ok(mut g) = click_rows().lock() {
                *g = new_hit_rows;
            }

            // --- Section 2: Cumulative Standings (# | <> | SC) ---
            y_1x += 10;
            draw_section_divider(pixels, w, h, si(y_1x), px1);
            y_1x += 14;

            // Table header strip (#   <>   SC)
            let th_y0 = si(y_1x);
            let th_y1 = si(y_1x + 46);
            let th_cy = (th_y0 + th_y1) as f32 * 0.5;
            blend_rect(pixels, w, h, panel_x0, th_y0, panel_x1, th_y1, 7, 10, 18, 152);
            blend_rect(pixels, w, h, panel_x0, th_y0, panel_x1, th_y0 + px1, 255, 255, 255, 20);
            blend_rect(pixels, w, h, panel_x0, th_y1 - px1, panel_x1, th_y1, 255, 255, 255, 18);

            let col_rank_x = sf(44.0);
            let col_seat_x = sf(102.0);
            let col_sc_rx = (panel_x1 - si(18)) as f32;
            let hdr_col = (148, 163, 184, 228);
            draw_text_line(pixels, w, h, FontRole::Phigros, sf(22.0), col_rank_x, th_cy, "#", hdr_col, false, true);
            draw_text_line(pixels, w, h, FontRole::Bold, sf(20.0), col_seat_x, th_cy, "选手", hdr_col, false, true);
            draw_text_right(pixels, w, h, FontRole::Phigros, sf(22.0), col_sc_rx, th_cy, "SC", hdr_col, false, true);
            y_1x += 52;

            let mut ranked = clients;
            ranked.sort_by(|a, b| {
                b.total_score
                    .cmp(&a.total_score)
                    .then_with(|| b.live_score.cmp(&a.live_score))
                    .then_with(|| a.slot.cmp(&b.slot))
            });

            if ranked.is_empty() {
                let ry0 = si(y_1x);
                let ry1 = si(y_1x + lb_row_1x - 4);
                draw_glass_panel(pixels, w, h, panel_x0, ry0, panel_x1, ry1, 124, px1);
                draw_text_center(
                    pixels,
                    w,
                    h,
                    FontRole::Regular,
                    sf(24.0),
                    w as f32 * 0.5,
                    (ry0 + ry1) as f32 * 0.5,
                    "暂无积分",
                    empty_caption,
                    false,
                    true,
                );
                y_1x += lb_row_1x;
            } else {
                let rank_px = if n_clamped <= 5 { sf(29.0) } else { sf(24.0) };
                let total_px = if n_clamped <= 5 { sf(34.0) } else { sf(28.0) };
                let leader_total = ranked.first().map(|c| c.total_score).unwrap_or(0);

                for (idx, client) in ranked.iter().take(12).enumerate() {
                    let ry0 = si(y_1x);
                    let ry1 = si(y_1x + lb_row_1x - 5);
                    let rcy = (ry0 + ry1) as f32 * 0.5;
                    let is_top1 = idx == 0 && client.total_score > 0;
                    if is_top1 {
                        blend_rect(pixels, w, h, panel_x0, ry0, panel_x1, ry1, 42, 34, 16, 108);
                        blend_rect(pixels, w, h, panel_x0, ry0, panel_x1, ry0 + px1, 255, 224, 112, 58);
                        blend_rect(pixels, w, h, panel_x0, ry1 - px1, panel_x1, ry1, 255, 224, 112, 36);
                    } else {
                        let bg_a = if idx % 2 == 0 { 132 } else { 112 };
                        blend_rect(pixels, w, h, panel_x0, ry0, panel_x1, ry1, 7, 10, 18, bg_a);
                        blend_rect(pixels, w, h, panel_x0, ry1 - px1, panel_x1, ry1, 255, 255, 255, 14);
                    }

                    let rank_col = match idx {
                        0 => (255, 224, 112, 255),
                        1 => (226, 232, 240, 250),
                        2 => (242, 178, 122, 245),
                        _ => (148, 163, 184, 225),
                    };
                    let rank_str = (idx + 1).to_string();
                    let letter = ((b'A' + (client.slot % 26)) as char).to_string();
                    let seat_col = match client.team {
                        1 => (255, 118, 134, 255),
                        2 => (108, 206, 255, 255),
                        _ if client.slot == active_slot => (112, 226, 255, 255),
                        _ => (244, 248, 255, 248),
                    };

                    draw_text_line(pixels, w, h, FontRole::Phigros, rank_px, col_rank_x, rcy, &rank_str, rank_col, true, true);
                    let seat_and_name = format!("{letter} · {}", client.display_label());
                    let safe_sn = ellipsize_text(FontRole::Bold, rank_px * 0.86, &seat_and_name, sf(254.0), false);
                    draw_text_line(pixels, w, h, FontRole::Bold, rank_px * 0.86, col_seat_x, rcy, &safe_sn, seat_col, false, true);

                    // Optional subtle gap-to-leader badge when trailing
                    if idx > 0 && leader_total > client.total_score && client.total_score > 0 {
                        let diff = leader_total - client.total_score;
                        let gap_str = format!("-{diff}");
                        draw_text_right(
                            pixels,
                            w,
                            h,
                            FontRole::Phigros,
                            sf(20.0),
                            sf(466.0),
                            rcy,
                            &gap_str,
                            (148, 163, 184, 195),
                            true,
                            true,
                        );
                    }

                    let sc_str = format!("{:07}", client.total_score);
                    let sc_col = if client.total_score > 0 {
                        (252, 254, 255, 255)
                    } else {
                        (128, 144, 168, 200)
                    };
                    draw_text_right(pixels, w, h, FontRole::Phigros, total_px, col_sc_rx, rcy, &sc_str, sc_col, true, true);

                    y_1x += lb_row_1x;
                }
            }

            // --- Section 3: Adaptive Combined Feed (fills remaining height to 1760) ---
            y_1x += 10;
            draw_section_divider(pixels, w, h, si(y_1x), px1);
            y_1x += 14;

            draw_section_header(
                pixels,
                w,
                h,
                pad_x,
                sf((y_1x + 26) as f32),
                s,
                (104, 232, 168, 240),
                false,
                "弹幕",
                "",
                muted_tag,
            );
            y_1x += 60;

            let feed_y0 = si(y_1x);
            let feed_y1 = (h - si(18)).max(feed_y0 + si(56));
            draw_glass_panel(pixels, w, h, panel_x0, feed_y0, panel_x1, feed_y1, 128, px1);

            let mut combined: Vec<(Option<DanmakuEntry>, Option<ActivityEntry>)> = Vec::new();
            for dm in &danmaku_items {
                combined.push((Some(dm.clone()), None));
            }
            for ev in &event_items {
                combined.push((None, Some(ev.clone())));
            }

            if combined.is_empty() {
                draw_text_center(
                    pixels,
                    w,
                    h,
                    FontRole::Regular,
                    sf(24.0),
                    w as f32 * 0.5,
                    (feed_y0 + feed_y1) as f32 * 0.5,
                    "暂无消息",
                    empty_caption,
                    false,
                    true,
                );
            } else {
                let line_h = si(52);
                let inner_h = (feed_y1 - feed_y0 - si(18)).max(line_h);
                let max_lines = (inner_h / line_h).max(1) as usize;
                let start = combined.len().saturating_sub(max_lines);
                let mut ly = feed_y0 + si(9) + line_h / 2;
                let max_w = (panel_x1 - panel_x0 - si(36)) as f32;
                for (dm_opt, ev_opt) in &combined[start..] {
                    let mut lx = (panel_x0 + si(18)) as f32;
                    if let Some(dm) = dm_opt {
                        if let Some(price) = dm.sc_price {
                            let (ar, ag, ab) = sc_tier_accent(price);
                            blend_rect(pixels, w, h, panel_x0 + px1, ly - line_h / 2 + px1, panel_x1 - px1, ly + line_h / 2 - px1, ar, ag, ab, 48);
                            blend_rect(pixels, w, h, panel_x0 + px1, ly - line_h / 2 + px1, panel_x0 + si(6), ly + line_h / 2 - px1, ar, ag, ab, 240);
                            let sc_tag = format!("SC ¥{:.0}  ", price);
                            let sw = draw_text_line(pixels, w, h, FontRole::Phigros, sf(21.0), lx, ly as f32, &sc_tag, (255, 232, 148, 255), true, true);
                            lx += sw;
                        } else if dm.guard_level > 0 {
                            let g_lbl = guard_level_name(dm.guard_level);
                            let (gr, gg, gb) = guard_badge_color(dm.guard_level);
                            let pw = draw_inline_pill(pixels, w, h, lx, ly as f32, sf(18.0), g_lbl, (gr, gg, gb, 210), (255, 255, 255, 255), s);
                            lx += pw + sf(8.0);
                        }
                        let u_col = user_name_color(dm.guard_level);
                        let u_label = format!("{}  ", dm.user);
                        let uw = draw_text_line(pixels, w, h, FontRole::Bold, sf(24.0), lx, ly as f32, &u_label, u_col, false, true);
                        let rem = ((panel_x1 - si(18)) as f32 - (lx + uw)).max(0.0);
                        let safe_msg = ellipsize_text(FontRole::Regular, sf(24.0), &dm.text, rem, false);
                        draw_text_line(pixels, w, h, FontRole::Regular, sf(24.0), lx + uw, ly as f32, &safe_msg, (238, 244, 252, 248), false, true);
                    } else if let Some(ev) = ev_opt {
                        let txt = if ev.user.is_empty() {
                            ev.detail.clone()
                        } else {
                            format!("{} {}", ev.user, ev.detail)
                        };
                        let safe_ev = ellipsize_text(FontRole::Regular, sf(23.5), &txt, max_w, false);
                        draw_text_line(pixels, w, h, FontRole::Regular, sf(23.5), lx, ly as f32, &safe_ev, activity_accent_color(&ev.kind), false, true);
                    }
                    ly += line_h;
                }
            }
        } else {
            // ==================== NORMAL MODE (SONG QUEUE / CHAT / ACTIVITY) ====================
            if let Ok(mut g) = click_rows().lock() {
                g.clear();
            }

            let q_div_1x = 468;
            let dm_div_1x = 1368;

            // --- Section 1: 曲目排队 (0 .. 468) ---
            let q_tag = if queue_items.is_empty() {
                String::new()
            } else {
                queue_items.len().to_string()
            };
            draw_section_header(
                pixels,
                w,
                h,
                pad_x,
                sf(42.0),
                s,
                (66, 205, 255, 245),
                true,
                "曲目排队",
                &q_tag,
                muted_tag,
            );

            let mut qy_1x = 82;
            // Check active playing chart from PLT first, falling back to tablet selection preview status
            let active_brief = crate::track_window::current_chart_brief();
            let peer_status = crate::mirror::get_peer_status().filter(|st| !st.trim().is_empty());
            let peer_tag = crate::mirror::get_peer_status_tag().unwrap_or_default();

            if active_brief.is_some() || peer_status.is_some() {
                let card_y0 = si(qy_1x);
                let card_y1 = si(qy_1x + 136);
                draw_glass_panel(pixels, w, h, panel_x0, card_y0, panel_x1, card_y1, 148, px1);
                draw_slanted_bar(
                    pixels,
                    w,
                    h,
                    (panel_x0 + si(8)) as f32,
                    (card_y0 + si(12)) as f32,
                    (card_y1 - si(12)) as f32,
                    sf(5.5),
                    sf(7.5),
                    (72, 212, 255, 250),
                );

                let mut text_x = (panel_x0 + si(28)) as f32;
                if let Some((tw, th, ref t_bgra)) = surf.thumb {
                    let dst_h = si(108);
                    let dst_w = ((dst_h as f32 * (tw as f32 / th.max(1) as f32)).round() as i32)
                        .clamp(dst_h, (dst_h * 17) / 10);
                    let tx = panel_x0 + si(24);
                    let ty = (card_y0 + card_y1 - dst_h) / 2;
                    blit_bgra_scaled(pixels, w, h, tx, ty, dst_w, dst_h, t_bgra, tw, th);
                    blend_rect(pixels, w, h, tx, ty, tx + dst_w, ty + px1, 255, 255, 255, 58);
                    blend_rect(pixels, w, h, tx, ty + dst_h - px1, tx + dst_w, ty + dst_h, 255, 255, 255, 40);
                    blend_rect(pixels, w, h, tx, ty, tx + px1, ty + dst_h, 255, 255, 255, 48);
                    blend_rect(pixels, w, h, tx + dst_w - px1, ty, tx + dst_w, ty + dst_h, 255, 255, 255, 48);
                    text_x = (tx + dst_w + si(18)) as f32;
                }

                let right_x = (panel_x1 - si(18)) as f32;
                let top_row_cy = card_y0 as f32 + sf(34.0);
                let mid_row_cy = card_y0 as f32 + sf(74.0);
                let bot_row_cy = card_y0 as f32 + sf(108.0);

                if let Some((cid_opt, cname, clvl, cdiff)) = active_brief {
                    let mut meta_x = text_x;
                    if let Some(cid) = cid_opt {
                        let id_s = format!("#{cid}");
                        let iw = draw_text_line(
                            pixels,
                            w,
                            h,
                            FontRole::Phigros,
                            sf(22.0),
                            meta_x,
                            top_row_cy,
                            &id_s,
                            (168, 184, 208, 240),
                            false,
                            true,
                        );
                        meta_x += iw + sf(12.0);
                    }
                    draw_text_line(
                        pixels,
                        w,
                        h,
                        FontRole::Bold,
                        sf(19.0),
                        meta_x,
                        top_row_cy,
                        "当前播放",
                        (98, 224, 255, 240),
                        false,
                        true,
                    );
                    let safe_title = ellipsize_text(FontRole::Bold, sf(30.0), &cname, (right_x - text_x).max(0.0), false);
                    draw_text_line(
                        pixels,
                        w,
                        h,
                        FontRole::Bold,
                        sf(30.0),
                        text_x,
                        mid_row_cy,
                        &safe_title,
                        (248, 250, 255, 255),
                        false,
                        true,
                    );
                    let lvl_str = if clvl.trim().is_empty() {
                        format!("Lv.{:.1}", cdiff)
                    } else {
                        format!("{clvl} ({:.1})", cdiff)
                    };
                    draw_text_line(
                        pixels,
                        w,
                        h,
                        FontRole::Bold,
                        sf(21.5),
                        text_x,
                        bot_row_cy,
                        &lvl_str,
                        (142, 214, 255, 248),
                        false,
                        true,
                    );
                } else if let Some(st) = peer_status {
                    let mut meta_x = text_x;
                    if !peer_tag.is_empty() {
                        let iw = draw_text_line(
                            pixels,
                            w,
                            h,
                            FontRole::Phigros,
                            sf(22.0),
                            meta_x,
                            top_row_cy,
                            &peer_tag,
                            (168, 184, 208, 240),
                            false,
                            true,
                        );
                        meta_x += iw + sf(12.0);
                    }
                    draw_text_line(
                        pixels,
                        w,
                        h,
                        FontRole::Bold,
                        sf(19.0),
                        meta_x,
                        top_row_cy,
                        "当前选择",
                        (108, 238, 172, 238),
                        false,
                        true,
                    );
                    let clean_st = st.trim_start_matches("当前选择").trim();
                    let safe_st = ellipsize_text(
                        FontRole::Bold,
                        sf(28.5),
                        if clean_st.is_empty() { &st } else { clean_st },
                        (right_x - text_x).max(0.0),
                        false,
                    );
                    draw_text_line(
                        pixels,
                        w,
                        h,
                        FontRole::Bold,
                        sf(28.5),
                        text_x,
                        (mid_row_cy + bot_row_cy) * 0.5 - sf(4.0),
                        &safe_st,
                        (246, 250, 255, 252),
                        false,
                        true,
                    );
                }
                qy_1x += 148;
            }

            let q_box_y0 = si(qy_1x);
            let q_box_y1 = si(q_div_1x - 18);
            draw_glass_panel(pixels, w, h, panel_x0, q_box_y0, panel_x1, q_box_y1, 126, px1);

            if queue_items.is_empty() {
                draw_text_center(
                    pixels,
                    w,
                    h,
                    FontRole::Regular,
                    sf(24.0),
                    w as f32 * 0.5,
                    (q_box_y0 + q_box_y1) as f32 * 0.5,
                    "暂无排队曲目",
                    empty_caption,
                    false,
                    true,
                );
            } else {
                let row_h = si(58);
                let max_rows = ((q_box_y1 - q_box_y0 - si(14)) / row_h).max(1) as usize;
                let mut ry = q_box_y0 + si(7) + row_h / 2;
                let right_x = (panel_x1 - si(18)) as f32;
                for (i, (tag, title)) in queue_items.iter().take(max_rows).enumerate() {
                    let mut lx = (panel_x0 + si(18)) as f32;
                    let idx_s = format!("{:02}", i + 1);
                    let iw = draw_text_line(
                        pixels,
                        w,
                        h,
                        FontRole::Phigros,
                        sf(22.0),
                        lx,
                        ry as f32,
                        &idx_s,
                        (108, 212, 255, 235),
                        true,
                        true,
                    );
                    lx += iw + sf(14.0);
                    if !tag.is_empty() && !title.is_empty() {
                        let tw = draw_text_line(
                            pixels,
                            w,
                            h,
                            FontRole::Phigros,
                            sf(22.0),
                            lx,
                            ry as f32,
                            tag,
                            (162, 178, 202, 232),
                            false,
                            true,
                        );
                        lx += tw + sf(12.0);
                    }
                    let display_title = if title.is_empty() { tag.as_str() } else { title.as_str() };
                    let title_role = if title.is_empty() { FontRole::Phigros } else { FontRole::Regular };
                    let safe_t = ellipsize_text(title_role, sf(26.0), display_title, (right_x - lx).max(0.0), false);
                    draw_text_line(
                        pixels,
                        w,
                        h,
                        title_role,
                        sf(26.0),
                        lx,
                        ry as f32,
                        &safe_t,
                        (238, 244, 252, 248),
                        false,
                        true,
                    );
                    ry += row_h;
                }
            }

            draw_section_divider(pixels, w, h, si(q_div_1x), px1);

            // --- Section 2: 弹幕 (468 .. 1368) ---
            draw_section_header(
                pixels,
                w,
                h,
                pad_x,
                sf((q_div_1x + 40) as f32),
                s,
                (66, 205, 255, 245),
                false,
                "弹幕",
                "",
                muted_tag,
            );

            let dm_y0 = si(q_div_1x + 76);
            let dm_y1 = si(dm_div_1x - 18);
            draw_glass_panel(pixels, w, h, panel_x0, dm_y0, panel_x1, dm_y1, 126, px1);

            if danmaku_items.is_empty() {
                draw_text_center(
                    pixels,
                    w,
                    h,
                    FontRole::Regular,
                    sf(24.0),
                    w as f32 * 0.5,
                    (dm_y0 + dm_y1) as f32 * 0.5,
                    "暂无消息",
                    empty_caption,
                    false,
                    true,
                );
            } else {
                // Bottom-up variable-height layout so SuperChat cards & rich guard/fan danmaku stack cleanly.
                let pad_top = dm_y0 + si(10);
                let mut cur_bottom = dm_y1 - si(10);
                let mut visible: Vec<(&DanmakuEntry, i32, i32)> = Vec::new();
                for dm in danmaku_items.iter().rev() {
                    let row_h = if dm.sc_price.is_some() { si(112) } else { si(56) };
                    let gap = if dm.sc_price.is_some() { si(8) } else { si(2) };
                    let y0 = cur_bottom - row_h;
                    if y0 < pad_top {
                        break;
                    }
                    visible.push((dm, y0, cur_bottom));
                    cur_bottom = y0 - gap;
                }
                visible.reverse();

                for (i, (dm, y0, y1)) in visible.into_iter().enumerate() {
                    if let Some(price) = dm.sc_price {
                        // SuperChat rich card (price-tiered header + tinted body + bright left accent bar)
                        let (ar, ag, ab) = sc_tier_accent(price);
                        let card_x0 = panel_x0 + si(10);
                        let card_x1 = panel_x1 - si(10);
                        let hdr_h = si(44);
                        // Header bar
                        blend_rect(pixels, w, h, card_x0, y0, card_x1, y0 + hdr_h, ar, ag, ab, 178);
                        // Body
                        blend_rect(pixels, w, h, card_x0, y0 + hdr_h, card_x1, y1, ar / 3, ag / 3, ab / 3, 188);
                        // Left accent stripe + subtle border
                        blend_rect(pixels, w, h, card_x0, y0, card_x0 + si(6), y1, ar, ag, ab, 255);
                        blend_rect(pixels, w, h, card_x0, y0, card_x1, y0 + px1, 255, 255, 255, 58);
                        blend_rect(pixels, w, h, card_x0, y1 - px1, card_x1, y1, ar, ag, ab, 110);

                        let hdr_cy = (y0 + y0 + hdr_h) as f32 * 0.5;
                        let mut hx = (card_x0 + si(16)) as f32;
                        if dm.guard_level > 0 {
                            let (gr, gg, gb) = guard_badge_color(dm.guard_level);
                            let pw = draw_inline_pill(pixels, w, h, hx, hdr_cy, sf(17.5), guard_level_name(dm.guard_level), (gr, gg, gb, 235), (255, 255, 255, 255), s);
                            hx += pw + sf(8.0);
                        }
                        if let Some(ref medal) = dm.medal_name {
                            let mlbl = if dm.medal_level > 0 {
                                format!("{medal} {}", dm.medal_level)
                            } else {
                                medal.clone()
                            };
                            let pw = draw_inline_pill(pixels, w, h, hx, hdr_cy, sf(16.5), &mlbl, (20, 28, 44, 175), (255, 240, 196, 245), s);
                            hx += pw + sf(8.0);
                        }
                        let price_str = format!("SC  ¥{:.0}", price);
                        let price_rx = (card_x1 - si(14)) as f32;
                        let price_w = draw_text_right(pixels, w, h, FontRole::Phigros, sf(22.0), price_rx, hdr_cy, &price_str, (255, 248, 224, 255), true, true);
                        let max_u_w = (price_rx - price_w - sf(12.0) - hx).max(0.0);
                        let safe_u = ellipsize_text(FontRole::Bold, sf(23.0), &dm.user, max_u_w, false);
                        draw_text_line(pixels, w, h, FontRole::Bold, sf(23.0), hx, hdr_cy, &safe_u, (255, 255, 255, 255), false, true);

                        let body_cy = (y0 + hdr_h + y1) as f32 * 0.5;
                        let body_x = (card_x0 + si(18)) as f32;
                        let body_max_w = (card_x1 - card_x0 - si(34)) as f32;
                        let safe_body = ellipsize_text(FontRole::Regular, sf(25.5), &dm.text, body_max_w, false);
                        draw_text_line(pixels, w, h, FontRole::Regular, sf(25.5), body_x, body_cy, &safe_body, (252, 254, 255, 255), false, true);
                    } else {
                        let dy = (y0 + y1) / 2;
                        if dm.guard_level > 0 {
                            let (gr, gg, gb) = guard_badge_color(dm.guard_level);
                            blend_rect(pixels, w, h, panel_x0 + px1, y0, panel_x1 - px1, y1, gr, gg, gb, 28);
                            blend_rect(pixels, w, h, panel_x0 + px1, y0 + si(6), panel_x0 + si(5), y1 - si(6), gr, gg, gb, 220);
                        } else if i % 2 == 1 {
                            blend_rect(pixels, w, h, panel_x0 + px1, y0, panel_x1 - px1, y1, 255, 255, 255, 6);
                        }
                        let mut lx = (panel_x0 + si(16)) as f32;
                        if dm.guard_level > 0 {
                            let (gr, gg, gb) = guard_badge_color(dm.guard_level);
                            let pw = draw_inline_pill(pixels, w, h, lx, dy as f32, sf(18.0), guard_level_name(dm.guard_level), (gr, gg, gb, 215), (255, 255, 255, 255), s);
                            lx += pw + sf(8.0);
                        }
                        if let Some(ref medal) = dm.medal_name {
                            let mlbl = if dm.medal_level > 0 {
                                format!("{medal} {}", dm.medal_level)
                            } else {
                                medal.clone()
                            };
                            let (mr, mg, mb) = medal_badge_color(dm.medal_level);
                            let pw = draw_inline_pill(pixels, w, h, lx, dy as f32, sf(17.5), &mlbl, (mr, mg, mb, 165), (245, 250, 255, 248), s);
                            lx += pw + sf(8.0);
                        }
                        let u_str = format!("{}  ", dm.user);
                        let uw = draw_text_line(
                            pixels,
                            w,
                            h,
                            FontRole::Bold,
                            sf(25.5),
                            lx,
                            dy as f32,
                            &u_str,
                            user_name_color(dm.guard_level),
                            false,
                            true,
                        );
                        let rem_w = ((panel_x1 - si(18)) as f32 - (lx + uw)).max(0.0);
                        let safe_txt = ellipsize_text(FontRole::Regular, sf(25.5), &dm.text, rem_w, false);
                        draw_text_line(
                            pixels,
                            w,
                            h,
                            FontRole::Regular,
                            sf(25.5),
                            lx + uw,
                            dy as f32,
                            &safe_txt,
                            (238, 244, 252, 248),
                            false,
                            true,
                        );
                    }
                }
            }

            draw_section_divider(pixels, w, h, si(dm_div_1x), px1);

            // --- Section 3: 动态 (1368 .. 1760) ---
            draw_section_header(
                pixels,
                w,
                h,
                pad_x,
                sf((dm_div_1x + 40) as f32),
                s,
                (253, 224, 118, 242),
                false,
                "动态",
                "",
                muted_tag,
            );

            let ev_y0 = si(dm_div_1x + 76);
            let ev_y1 = h - si(18);
            draw_glass_panel(pixels, w, h, panel_x0, ev_y0, panel_x1, ev_y1, 126, px1);

            if event_items.is_empty() {
                draw_text_center(
                    pixels,
                    w,
                    h,
                    FontRole::Regular,
                    sf(24.0),
                    w as f32 * 0.5,
                    (ev_y0 + ev_y1) as f32 * 0.5,
                    "暂无动态",
                    empty_caption,
                    false,
                    true,
                );
            } else {
                let line_h = si(56);
                let max_ev = ((ev_y1 - ev_y0 - si(16)) / line_h).max(1) as usize;
                let start = event_items.len().saturating_sub(max_ev);
                let mut ey = ev_y0 + si(8) + line_h / 2;
                let right_x = (panel_x1 - si(16)) as f32;
                for ev in &event_items[start..] {
                    let row_y0 = ey - line_h / 2 + si(2);
                    let row_y1 = ey + line_h / 2 - si(2);
                    let (tag_lbl, bg_col, pill_bg, text_col) = match ev.kind {
                        ActivityKind::Gift => (
                            "送礼",
                            Some((245, 178, 56, 36)),
                            (235, 162, 42, 225),
                            (255, 238, 192, 252),
                        ),
                        ActivityKind::Guard(lvl) => {
                            let (gr, gg, gb) = guard_badge_color(lvl);
                            (
                                guard_level_name(lvl),
                                Some((gr, gg, gb, 54)),
                                (gr, gg, gb, 235),
                                (255, 246, 214, 255),
                            )
                        }
                        ActivityKind::Follow => (
                            "关注",
                            Some((46, 204, 140, 28)),
                            (38, 184, 124, 215),
                            (212, 252, 234, 248),
                        ),
                        ActivityKind::Like => (
                            "点赞",
                            Some((242, 98, 146, 24)),
                            (228, 86, 134, 210),
                            (254, 220, 232, 246),
                        ),
                        ActivityKind::Enter => (
                            "进场",
                            None,
                            (64, 118, 168, 175),
                            (204, 222, 242, 230),
                        ),
                        ActivityKind::System => (
                            "动态",
                            None,
                            (100, 116, 139, 170),
                            (232, 238, 246, 240),
                        ),
                    };

                    if let Some((br, bg, bb, ba)) = bg_col {
                        blend_rect(pixels, w, h, panel_x0 + si(8), row_y0, panel_x1 - si(8), row_y1, br, bg, bb, ba);
                        blend_rect(pixels, w, h, panel_x0 + si(8), row_y0, panel_x0 + si(12), row_y1, pill_bg.0, pill_bg.1, pill_bg.2, 240);
                    }

                    let mut lx = (panel_x0 + si(20)) as f32;
                    let pw = draw_inline_pill(pixels, w, h, lx, ey as f32, sf(18.0), tag_lbl, pill_bg, (255, 255, 255, 255), s);
                    lx += pw + sf(10.0);

                    let mut right_budget = right_x;
                    if let Some(ref hl) = ev.highlight {
                        if matches!(ev.kind, ActivityKind::Gift) {
                            let hw = draw_text_right(pixels, w, h, FontRole::Phigros, sf(21.0), right_x, ey as f32, hl, (255, 224, 118, 252), true, true);
                            right_budget -= hw + sf(10.0);
                        }
                    }

                    if !ev.user.is_empty() {
                        let u_str = format!("{} ", ev.user);
                        let uw = draw_text_line(pixels, w, h, FontRole::Bold, sf(23.5), lx, ey as f32, &u_str, (248, 251, 255, 255), false, true);
                        lx += uw;
                    }
                    let rem = (right_budget - lx).max(0.0);
                    let safe_detail = ellipsize_text(FontRole::Regular, sf(23.5), &ev.detail, rem, false);
                    draw_text_line(pixels, w, h, FontRole::Regular, sf(23.5), lx, ey as f32, &safe_detail, text_col, false, true);
                    ey += line_h;
                }
            }
        }
    }

    unsafe fn paint_frame(hwnd: HWND) {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc.is_null() {
            return;
        }

        SURF.with(|cell| {
            let mut guard = cell.borrow_mut();
            if guard.is_none() {
                *guard = Some(PlmSurface::new());
            }
            let Some(surf) = guard.as_mut() else {
                return;
            };
            if surf.out_bits.is_null() {
                return;
            }
            let digest = compute_state_digest();
            if surf.last_digest != digest {
                render_plm_2x(surf);
                downsample_2x_bgra(surf.hi_buf.as_ptr(), surf.out_bits, PLM_W, PLM_H);
                GdiFlush();
                surf.last_digest = digest;
            }
            BitBlt(hdc, 0, 0, PLM_W, PLM_H, surf.out_dc, 0, 0, SRCCOPY);
        });

        EndPaint(hwnd, &ps);
    }

    unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                paint_frame(hwnd);
                0
            }
            WM_LBUTTONDOWN => {
                let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
                let mut hit_slot: Option<(u8, String)> = None;
                if let Ok(rows) = click_rows().lock() {
                    for r in rows.iter() {
                        if y >= r.y0 && y <= r.y1 {
                            hit_slot = Some((r.slot, r.peer_ip.clone()));
                            break;
                        }
                    }
                }
                if let Some((slot, peer_ip)) = hit_slot {
                    let letter = (b'A' + (slot % 26)) as char;
                    crate::mirror::set_active_hub_slot(slot);
                    crate::mirror::push_toast(
                        format!("PLM 切屏: 当前展示 {letter} ({peer_ip})"),
                        crate::mirror::ToastKind::Info,
                    );
                    InvalidateRect(hwnd, null(), 0);
                } else {
                    ReleaseCapture();
                    SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION, 0);
                }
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

    pub fn hit_test_y(y: i32) -> Option<(u8, String)> {
        let rows = click_rows().lock().ok()?;
        for r in rows.iter() {
            if y >= r.y0 && y <= r.y1 {
                return Some((r.slot, r.peer_ip.clone()));
            }
        }
        None
    }

    pub fn run_offscreen_worker() {
        unsafe {
            let mut surf = PlmSurface::new();
            let out_bytes = (PLM_W * PLM_H * 4) as usize;
            let mut seq: u64 = 0;
            loop {
                let digest = compute_state_digest();
                if surf.last_digest != digest {
                    render_plm_2x(&mut surf);
                    let mut out_vec = vec![0u8; out_bytes];
                    downsample_2x_bgra(
                        surf.hi_buf.as_ptr(),
                        out_vec.as_mut_ptr(),
                        PLM_W,
                        PLM_H,
                    );
                    surf.last_digest = digest;
                    seq = seq.wrapping_add(1).max(1);
                    let cell = LATEST_PLM_FRAME.get_or_init(|| Mutex::new(None));
                    if let Ok(mut g) = cell.lock() {
                        *g = Some((seq, std::sync::Arc::new(out_vec)));
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
    }

    pub fn run_window() {
        unsafe {
            let inst = GetModuleHandleW(null());
            let mut hicon = build_phira_hicon();
            let class_name = to_wide("PhiraLiveMetadataWindowClass");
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
            let title = to_wide("Phira Live Metadata");
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP | WS_VISIBLE,
                180,
                120,
                PLM_W,
                PLM_H,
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
            let mut last_seen_digest = 0u64;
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
                // Late-bind window icon if `track_window::set_window_icon` arrived slightly after open_window()
                if hicon.is_null() {
                    hicon = build_phira_hicon();
                    if !hicon.is_null() {
                        SendMessageW(hwnd, WM_SETICON, ICON_SMALL, hicon as isize);
                        SendMessageW(hwnd, WM_SETICON, ICON_BIG, hicon as isize);
                    }
                }
                let cur_digest = compute_state_digest();
                if cur_digest != last_seen_digest {
                    last_seen_digest = cur_digest;
                    InvalidateRect(hwnd, null(), 0);
                    UpdateWindow(hwnd);
                }
                if DwmFlush() != 0 {
                    std::thread::sleep(std::time::Duration::from_millis(16));
                }
            }
        }
    }
}
