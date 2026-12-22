//! Shared visual design & typography engine for PC companion windows (PLT & PLM):
//! - Loads Phira's actual bundled fonts (`phigros.ttf`, `bold.ttf`, `font.ttf`) via `ab_glyph`
//! - Fast LRU glyph alpha-mask cache with subpixel positioning, tabular numerals, & ellipsis truncation
//! - Aspect-correct vibrant blurred chart artwork backdrop & Phigros frosted-glass primitives

use glyph_brush::ab_glyph::{point, Font, FontArc, PxScale, ScaleFont};
use lru::LruCache;
use once_cell::sync::OnceCell;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontRole {
    /// `phigros.ttf` with fallback to `bold.ttf` / `font.ttf` — geometric display numerals & uppercase
    Phigros,
    /// `bold.ttf` with fallback to `font.ttf` — section headers & song titles
    Bold,
    /// `font.ttf` — CJK / regular UI text
    Regular,
}

struct FontSet {
    pgr: Option<FontArc>,
    bold: Option<FontArc>,
    reg: Option<FontArc>,
    cjk_bold: Option<FontArc>,
    cjk_reg: Option<FontArc>,
}

/// Returns true for Chinese / CJK ideographs, radicals, kana, and fullwidth CJK punctuation
/// so Western characters stay in Phira's fonts (`phigros.ttf` / `bold.ttf` / `font.ttf`)
/// while CJK characters render in `Noto Sans SC`.
#[inline]
pub fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x2E80..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFEE
            | 0x20000..=0x2FA1F
    )
}

#[derive(Clone)]
struct RasterGlyph {
    dx: i32,
    dy: i32,
    w: u32,
    h: u32,
    alpha: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphKey {
    font_slot: u8,
    px_tenths: u32,
    ch: char,
    sub_x: u8, // 0..4 quarter-pixel subpixel bin
}

static FONTS: OnceCell<FontSet> = OnceCell::new();

fn load_asset_bytes(name: &str) -> Option<Vec<u8>> {
    crate::embedded_assets::read_asset(name)
}

fn fonts() -> &'static FontSet {
    FONTS.get_or_init(|| {
        let reg = load_asset_bytes("font.ttf").and_then(|b| FontArc::try_from_vec(b).ok());
        let bold = load_asset_bytes("bold.ttf")
            .and_then(|b| FontArc::try_from_vec(b).ok())
            .or_else(|| reg.clone());
        let pgr = load_asset_bytes("phigros.ttf")
            .and_then(|b| FontArc::try_from_vec(b).ok())
            .or_else(|| bold.clone());
        let cjk_reg = load_asset_bytes("noto_sc_regular.ttf")
            .and_then(|b| FontArc::try_from_vec(b).ok())
            .or_else(|| reg.clone());
        let cjk_bold = load_asset_bytes("noto_sc_bold.ttf")
            .and_then(|b| FontArc::try_from_vec(b).ok())
            .or_else(|| cjk_reg.clone());
        FontSet {
            pgr,
            bold,
            reg,
            cjk_bold,
            cjk_reg,
        }
    })
}

fn pick_font_for_char(fs: &'static FontSet, role: FontRole, ch: char) -> Option<(u8, &'static FontArc)> {
    if is_cjk_char(ch) {
        let preferred_cjk = match role {
            FontRole::Phigros | FontRole::Bold => [
                fs.cjk_bold.as_ref().map(|f| (3u8, f)),
                fs.cjk_reg.as_ref().map(|f| (4u8, f)),
                fs.reg.as_ref().map(|f| (2u8, f)),
            ],
            FontRole::Regular => [
                fs.cjk_reg.as_ref().map(|f| (4u8, f)),
                fs.cjk_bold.as_ref().map(|f| (3u8, f)),
                fs.reg.as_ref().map(|f| (2u8, f)),
            ],
        };
        for cand in preferred_cjk.into_iter().flatten() {
            if cand.1.glyph_id(ch).0 != 0 {
                return Some(cand);
            }
        }
    }

    let primary = match role {
        FontRole::Phigros => fs.pgr.as_ref().map(|f| (0u8, f)),
        FontRole::Bold => fs.bold.as_ref().map(|f| (1u8, f)),
        FontRole::Regular => fs.reg.as_ref().map(|f| (2u8, f)),
    };
    if let Some((slot, f)) = primary {
        if f.glyph_id(ch).0 != 0 {
            return Some((slot, f));
        }
    }
    if let Some(f) = fs.bold.as_ref() {
        if role == FontRole::Phigros && f.glyph_id(ch).0 != 0 {
            return Some((1u8, f));
        }
    }
    if let Some(f) = fs.reg.as_ref() {
        if f.glyph_id(ch).0 != 0 {
            return Some((2u8, f));
        }
    }
    if let Some(f) = fs.cjk_reg.as_ref() {
        if f.glyph_id(ch).0 != 0 {
            return Some((4u8, f));
        }
    }
    primary
}

thread_local! {
    static GLYPH_CACHE: std::cell::RefCell<LruCache<GlyphKey, Option<RasterGlyph>>> =
        std::cell::RefCell::new(LruCache::new(NonZeroUsize::new(4096).unwrap()));
}

fn get_raster_glyph(slot: u8, font: &FontArc, px: f32, ch: char, frac_x: f32) -> Option<RasterGlyph> {
    let px_tenths = (px * 10.0).round().max(10.0) as u32;
    let sub_x = ((frac_x.rem_euclid(1.0) * 4.0).floor() as u8).min(3);
    let key = GlyphKey {
        font_slot: slot,
        px_tenths,
        ch,
        sub_x,
    };
    GLYPH_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(hit) = cache.get(&key) {
            return hit.clone();
        }
        let scale = PxScale::from(px_tenths as f32 / 10.0);
        let gid = font.glyph_id(ch);
        let glyph = gid.with_scale_and_position(scale, point(sub_x as f32 * 0.25, 0.0));
        let raster = font.outline_glyph(glyph).map(|outlined| {
            let bb = outlined.px_bounds();
            let w = (bb.width().ceil() as u32).max(1);
            let h = (bb.height().ceil() as u32).max(1);
            let mut alpha = vec![0u8; (w * h) as usize];
            outlined.draw(|gx, gy, cov| {
                if gx < w && gy < h {
                    // Slight gamma lift (cov^0.88) keeps dark-background light text crisp and legible
                    let lifted = cov.clamp(0.0, 1.0).powf(0.90);
                    alpha[(gy * w + gx) as usize] = (lifted * 255.0).round() as u8;
                }
            });
            RasterGlyph {
                dx: bb.min.x.floor() as i32,
                dy: bb.min.y.floor() as i32,
                w,
                h,
                alpha,
            }
        });
        cache.put(key, raster.clone());
        raster
    })
}

#[inline]
fn char_advance(fs: &'static FontSet, role: FontRole, px: f32, ch: char, tabular_nums: bool) -> f32 {
    let measure_ch = if tabular_nums && ch.is_ascii_digit() { '0' } else { ch };
    let Some((_, font)) = pick_font_for_char(fs, role, measure_ch) else {
        return px * 0.5;
    };
    let sf = font.as_scaled(PxScale::from(px));
    sf.h_advance(font.glyph_id(measure_ch))
}

pub fn measure_text_px(role: FontRole, px: f32, text: &str, tabular_nums: bool) -> f32 {
    let fs = fonts();
    let mut w = 0.0f32;
    let mut prev: Option<(u8, char)> = None;
    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            continue;
        }
        if !tabular_nums {
            if let (Some((pslot, pch)), Some((cslot, font))) = (prev, pick_font_for_char(fs, role, ch)) {
                if pslot == cslot {
                    let sf = font.as_scaled(PxScale::from(px));
                    w += sf.kern(font.glyph_id(pch), font.glyph_id(ch));
                }
            }
        }
        let slot = pick_font_for_char(fs, role, ch).map(|(s, _)| s).unwrap_or(0);
        w += char_advance(fs, role, px, ch, tabular_nums);
        prev = Some((slot, ch));
    }
    w
}

pub fn ellipsize_text(role: FontRole, px: f32, text: &str, max_w: f32, tabular_nums: bool) -> String {
    if max_w <= 4.0 {
        return String::new();
    }
    if measure_text_px(role, px, text, tabular_nums) <= max_w {
        return text.to_string();
    }
    let dots = "…";
    let dots_w = measure_text_px(role, px, dots, false);
    if dots_w >= max_w {
        return String::new();
    }
    let budget = max_w - dots_w;
    let fs = fonts();
    let mut acc = 0.0f32;
    let mut out = String::new();
    for ch in text.chars() {
        let adv = char_advance(fs, role, px, ch, tabular_nums);
        if acc + adv > budget {
            break;
        }
        acc += adv;
        out.push(ch);
    }
    out.push('…');
    out
}

#[allow(clippy::too_many_arguments)]
fn blit_glyph(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    g: &RasterGlyph,
    ox: i32,
    oy: i32,
    cr: u8,
    cg: u8,
    cb: u8,
    ca: u8,
) {
    if ca == 0 {
        return;
    }
    let gw = g.w as i32;
    let gh = g.h as i32;
    let x0 = ox.max(0);
    let y0 = oy.max(0);
    let x1 = (ox + gw).min(bw);
    let y1 = (oy + gh).min(bh);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let stride = bw as usize * 4;
    let ca_u = ca as u32;
    for py in y0..y1 {
        let gy = (py - oy) as usize;
        let grow = gy * g.w as usize;
        let brow = py as usize * stride;
        for px in x0..x1 {
            let gx = (px - ox) as usize;
            let cov = g.alpha[grow + gx] as u32;
            if cov == 0 {
                continue;
            }
            let a = (cov * ca_u + 127) / 255;
            let ia = 255 - a;
            let di = brow + px as usize * 4;
            buf[di] = ((buf[di] as u32 * ia + cb as u32 * a) >> 8) as u8;
            buf[di + 1] = ((buf[di + 1] as u32 * ia + cg as u32 * a) >> 8) as u8;
            buf[di + 2] = ((buf[di + 2] as u32 * ia + cr as u32 * a) >> 8) as u8;
            buf[di + 3] = 255;
        }
    }
}

/// Renders anti-aliased text vertically centered around `cy`, starting at `x` (left-aligned),
/// with a subtle soft drop shadow (`shadow = true`) and optional tabular digit spacing.
/// Returns the horizontal advance width in pixels.
#[allow(clippy::too_many_arguments)]
pub fn draw_text_line(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    role: FontRole,
    px: f32,
    x: f32,
    cy: f32,
    text: &str,
    rgba: (u8, u8, u8, u8),
    tabular_nums: bool,
    shadow: bool,
) -> f32 {
    if text.is_empty() || rgba.3 == 0 {
        return 0.0;
    }
    let fs = fonts();
    let ref_font = match role {
        FontRole::Phigros => fs.pgr.as_ref().or(fs.bold.as_ref()).or(fs.reg.as_ref()),
        FontRole::Bold => fs.bold.as_ref().or(fs.reg.as_ref()),
        FontRole::Regular => fs.reg.as_ref(),
    };
    let Some(base_font) = ref_font else {
        return 0.0;
    };
    let base_sf = base_font.as_scaled(PxScale::from(px));
    // Visual vertical center: baseline sits below cy by half of (ascent + descent)
    let baseline_y = cy + (base_sf.ascent() + base_sf.descent()) * 0.46;

    let mut pen_x = x;
    let mut prev: Option<(u8, char)> = None;
    let shadow_off = (px * 0.045).round().clamp(1.0, 3.0) as i32;
    let shadow_a = ((rgba.3 as u32 * 135) / 255) as u8;

    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            continue;
        }
        let Some((slot, font)) = pick_font_for_char(fs, role, ch) else {
            pen_x += px * 0.4;
            continue;
        };
        let sf = font.as_scaled(PxScale::from(px));
        if !tabular_nums {
            if let Some((pslot, pch)) = prev {
                if pslot == slot {
                    pen_x += sf.kern(font.glyph_id(pch), font.glyph_id(ch));
                }
            }
        }
        let slot_adv = if tabular_nums && ch.is_ascii_digit() {
            sf.h_advance(font.glyph_id('0'))
        } else {
            sf.h_advance(font.glyph_id(ch))
        };
        let actual_adv = sf.h_advance(font.glyph_id(ch));
        let glyph_x = if tabular_nums && ch.is_ascii_digit() {
            pen_x + (slot_adv - actual_adv) * 0.5
        } else {
            pen_x
        };

        let ix = glyph_x.floor() as i32;
        let frac = glyph_x - ix as f32;
        let iy = baseline_y.round() as i32;

        if let Some(rg) = get_raster_glyph(slot, font, px, ch, frac) {
            if shadow {
                blit_glyph(
                    buf,
                    bw,
                    bh,
                    &rg,
                    ix + rg.dx + shadow_off,
                    iy + rg.dy + shadow_off,
                    4,
                    7,
                    14,
                    shadow_a,
                );
            }
            blit_glyph(buf, bw, bh, &rg, ix + rg.dx, iy + rg.dy, rgba.0, rgba.1, rgba.2, rgba.3);
        }

        pen_x += slot_adv;
        prev = Some((slot, ch));
    }
    pen_x - x
}

#[allow(clippy::too_many_arguments)]
pub fn draw_text_right(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    role: FontRole,
    px: f32,
    right_x: f32,
    cy: f32,
    text: &str,
    rgba: (u8, u8, u8, u8),
    tabular_nums: bool,
    shadow: bool,
) -> f32 {
    let w = measure_text_px(role, px, text, tabular_nums);
    draw_text_line(buf, bw, bh, role, px, right_x - w, cy, text, rgba, tabular_nums, shadow);
    w
}

#[allow(clippy::too_many_arguments)]
pub fn draw_text_center(
    buf: &mut [u8],
    bw: i32,
    bh: i32,
    role: FontRole,
    px: f32,
    cx: f32,
    cy: f32,
    text: &str,
    rgba: (u8, u8, u8, u8),
    tabular_nums: bool,
    shadow: bool,
) -> f32 {
    let w = measure_text_px(role, px, text, tabular_nums);
    draw_text_line(buf, bw, bh, role, px, cx - w * 0.5, cy, text, rgba, tabular_nums, shadow);
    w
}

// ==================== SHARED LIVE ARTWORK BACKDROP ====================

const CANVAS_BLUR_W: usize = 256; // Exact 64:45 (3072:2160) broadcast canvas ratio
const CANVAS_BLUR_H: usize = 180;

#[derive(Clone)]
struct CachedCanvasGrid {
    version: u64,
    rgb: Vec<u8>, // CANVAS_BLUR_W * CANVAS_BLUR_H * 3
    thumb: Option<(u32, u32, Vec<u8>)>,
}

struct SharedArtwork {
    chart_img: Option<image::DynamicImage>,
    preview_img: Option<image::DynamicImage>,
    idle_img: Option<image::DynamicImage>,
    active: bool,
    version: u64,
    cached_grid: Option<CachedCanvasGrid>,
}

static ARTWORK: OnceCell<Mutex<SharedArtwork>> = OnceCell::new();

fn artwork_lock() -> &'static Mutex<SharedArtwork> {
    ARTWORK.get_or_init(|| {
        let idle_img = crate::embedded_assets::read_asset("background.jpg")
            .and_then(|b| image::load_from_memory(&b).ok());
        Mutex::new(SharedArtwork {
            chart_img: None,
            preview_img: None,
            idle_img,
            active: false,
            version: 1,
            cached_grid: None,
        })
    })
}

pub fn notify_artwork_active(active: bool) {
    if let Ok(mut g) = artwork_lock().lock() {
        if g.active != active {
            g.active = active;
            g.version = g.version.wrapping_add(1).max(2);
            g.cached_grid = None;
        }
    }
}

pub fn is_artwork_active() -> bool {
    artwork_lock().lock().map(|g| g.active).unwrap_or(false)
}

pub fn update_shared_chart_cover(path: Option<&Path>) {
    let img = path.and_then(|p| image::open(p).ok());
    if let Ok(mut g) = artwork_lock().lock() {
        g.chart_img = img;
        g.version = g.version.wrapping_add(1).max(2);
        g.cached_grid = None;
    }
}

pub fn update_shared_preview_cover(path: Option<&Path>) {
    let img = path.and_then(|p| image::open(p).ok());
    if let Ok(mut g) = artwork_lock().lock() {
        g.preview_img = img;
        g.version = g.version.wrapping_add(1).max(2);
        g.cached_grid = None;
    }
}

pub fn shared_artwork_version() -> u64 {
    artwork_lock().lock().map(|g| g.version).unwrap_or(1)
}

fn ensure_shared_canvas_grid() -> CachedCanvasGrid {
    if let Ok(g) = artwork_lock().lock() {
        if let Some(ref c) = g.cached_grid {
            if c.version == g.version {
                return c.clone();
            }
        }
    }

    let (ver, img_opt) = if let Ok(g) = artwork_lock().lock() {
        let chosen = if g.active {
            g.chart_img
                .clone()
                .or_else(|| g.preview_img.clone())
                .or_else(|| g.idle_img.clone())
        } else {
            g.preview_img.clone().or_else(|| g.idle_img.clone())
        };
        (g.version, chosen)
    } else {
        (0, None)
    };

    let grid = if let Some(img) = img_opt {
        let iw = img.width().max(1);
        let ih = img.height().max(1);
        let target_aspect = CANVAS_BLUR_W as f32 / CANVAS_BLUR_H as f32; // 3072 / 2160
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

        let small = cropped
            .resize_exact(
                CANVAS_BLUR_W as u32,
                CANVAS_BLUR_H as u32,
                image::imageops::FilterType::Triangle,
            )
            .to_rgb8();
        let b1 = box_blur_rgb(small.as_raw(), CANVAS_BLUR_W, CANVAS_BLUR_H, 7);
        let b2 = box_blur_rgb(&b1, CANVAS_BLUR_W, CANVAS_BLUR_H, 7);
        let mut b3 = box_blur_rgb(&b2, CANVAS_BLUR_W, CANVAS_BLUR_H, 6);

        // Luminous Phira frosted-glass color curve (vibrant enough for clear PL idle stage,
        // while PLT & PLM apply their frosted dark-glass veil for crisp visual distinction)
        for px in b3.chunks_exact_mut(3) {
            let rf = px[0] as f32;
            let gf = px[1] as f32;
            let bf = px[2] as f32;
            let luma = 0.299 * rf + 0.587 * gf + 0.114 * bf;
            let sat = 1.26;
            let bright = 0.58;
            px[0] = ((luma + (rf - luma) * sat) * bright).clamp(0.0, 255.0) as u8;
            px[1] = ((luma + (gf - luma) * sat) * bright).clamp(0.0, 255.0) as u8;
            px[2] = ((luma + (bf - luma) * sat) * bright).clamp(0.0, 255.0) as u8;
        }

        let th = 148u32;
        let tw = ((th as f32 * (iw as f32 / ih as f32)).round() as u32).clamp(th, th * 2 + th / 2);
        let rgba = img
            .resize_exact(tw, th, image::imageops::FilterType::Lanczos3)
            .to_rgba8();
        let mut t_bgra = vec![0u8; (tw * th * 4) as usize];
        for (i, p) in rgba.chunks_exact(4).enumerate() {
            t_bgra[i * 4] = p[2];
            t_bgra[i * 4 + 1] = p[1];
            t_bgra[i * 4 + 2] = p[0];
            t_bgra[i * 4 + 3] = p[3];
        }

        CachedCanvasGrid {
            version: ver,
            rgb: b3,
            thumb: Some((tw, th, t_bgra)),
        }
    } else {
        let mut rgb = vec![0u8; CANVAS_BLUR_W * CANVAS_BLUR_H * 3];
        for px in rgb.chunks_exact_mut(3) {
            px[0] = 16;
            px[1] = 20;
            px[2] = 30;
        }
        CachedCanvasGrid {
            version: ver,
            rgb,
            thumb: None,
        }
    };

    if let Ok(mut g) = artwork_lock().lock() {
        if g.version == ver {
            g.cached_grid = Some(grid.clone());
        }
    }
    grid
}

/// Samples a normalized sub-rectangle `[u0..u1, v0..v1]` of the unified `3072x2160` blurred canvas
/// into a `w x h` BGRA buffer so adjacent regions (PLT, PL, PLM) align seamlessly with zero seam jump.
pub fn sample_shared_canvas_bgra(
    w: i32,
    h: i32,
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
) -> (u64, Vec<u8>, Option<(u32, u32, Vec<u8>)>) {
    let grid = ensure_shared_canvas_grid();
    let wu = w.max(1) as usize;
    let hu = h.max(1) as usize;
    let mut out_bgra = vec![0u8; wu * hu * 4];
    let bw = CANVAS_BLUR_W;
    let bh = CANVAS_BLUR_H;
    let max_fx = (bw - 1) as f32;
    let max_fy = (bh - 1) as f32;
    let du = u1 - u0;
    let dv = v1 - v0;

    for y in 0..hu {
        let v = (v0 + ((y as f32 + 0.5) / hu as f32) * dv).clamp(0.0, 1.0);
        let fy = (v * bw_to_coord(bh)).clamp(0.0, max_fy);
        let y0 = fy as usize;
        let y1i = (y0 + 1).min(bh - 1);
        let ty = ((fy - y0 as f32) * 256.0) as u32;
        let ity = 256 - ty;
        let row = y * wu * 4;
        for x in 0..wu {
            let u = (u0 + ((x as f32 + 0.5) / wu as f32) * du).clamp(0.0, 1.0);
            let fx = (u * bw_to_coord(bw)).clamp(0.0, max_fx);
            let x0 = fx as usize;
            let x1i = (x0 + 1).min(bw - 1);
            let tx = ((fx - x0 as f32) * 256.0) as u32;
            let itx = 256 - tx;

            let i00 = (y0 * bw + x0) * 3;
            let i10 = (y0 * bw + x1i) * 3;
            let i01 = (y1i * bw + x0) * 3;
            let i11 = (y1i * bw + x1i) * 3;

            let r = ((grid.rgb[i00] as u32 * itx + grid.rgb[i10] as u32 * tx) * ity
                + (grid.rgb[i01] as u32 * itx + grid.rgb[i11] as u32 * tx) * ty)
                >> 16;
            let g = ((grid.rgb[i00 + 1] as u32 * itx + grid.rgb[i10 + 1] as u32 * tx) * ity
                + (grid.rgb[i01 + 1] as u32 * itx + grid.rgb[i11 + 1] as u32 * tx) * ty)
                >> 16;
            let b = ((grid.rgb[i00 + 2] as u32 * itx + grid.rgb[i10 + 2] as u32 * tx) * ity
                + (grid.rgb[i01 + 2] as u32 * itx + grid.rgb[i11 + 2] as u32 * tx) * ty)
                >> 16;

            let di = row + x * 4;
            out_bgra[di] = b as u8;
            out_bgra[di + 1] = g as u8;
            out_bgra[di + 2] = r as u8;
            out_bgra[di + 3] = 255;
        }
    }
    (grid.version, out_bgra, grid.thumb)
}

/// Samples a normalized sub-rectangle `[u0..u1, v0..v1]` of the unified `3072x2160` blurred canvas
/// into an RGBA8 buffer ready for `Texture2D::from_rgba8`.
pub fn sample_shared_canvas_rgba(
    w: u32,
    h: u32,
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
) -> (u64, Vec<u8>) {
    let (ver, mut buf, _) = sample_shared_canvas_bgra(w as i32, h as i32, u0, v0, u1, v1);
    for px in buf.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    (ver, buf)
}

#[inline]
fn bw_to_coord(dim: usize) -> f32 {
    (dim.saturating_sub(1)) as f32
}

fn box_blur_rgb(src: &[u8], w: usize, h: usize, radius: usize) -> Vec<u8> {
    let mut tmp = vec![0u8; w * h * 3];
    let mut dst = vec![0u8; w * h * 3];
    for y in 0..h {
        for x in 0..w {
            let (mut r, mut g, mut b, mut cnt) = (0u32, 0u32, 0u32, 0u32);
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
            let (mut r, mut g, mut b, mut cnt) = (0u32, 0u32, 0u32, 0u32);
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

/// Renders an aspect-cropped, Gaussian-like blurred BGRA backdrop + optional uncut thumbnail `(tw, th, bgra)`
/// for ANY window dimensions `(w, h)` (both ultra-wide PLT and vertical PLM).
pub fn build_window_backdrop(w: i32, h: i32, thumb_h: u32) -> (u64, Vec<u8>, Option<(u32, u32, Vec<u8>)>) {
    let (ver, img_opt) = if let Ok(g) = artwork_lock().lock() {
        let chosen = if g.active {
            g.chart_img
                .clone()
                .or_else(|| g.preview_img.clone())
                .or_else(|| g.idle_img.clone())
        } else {
            g.preview_img.clone().or_else(|| g.idle_img.clone())
        };
        (g.version, chosen)
    } else {
        (0, None)
    };

    let wu = w.max(1) as usize;
    let hu = h.max(1) as usize;
    let mut bg_bgra = vec![0u8; wu * hu * 4];

    let Some(img) = img_opt else {
        for px in bg_bgra.chunks_exact_mut(4) {
            px[0] = 26;
            px[1] = 18;
            px[2] = 14;
            px[3] = 255;
        }
        return (ver, bg_bgra, None);
    };

    let iw = img.width().max(1);
    let ih = img.height().max(1);
    let target_aspect = (wu as f32 / hu as f32).clamp(0.15, 12.0);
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

    // Choose blur grid proportional to aspect ratio
    let (bw, bh) = if target_aspect >= 1.0 {
        (192usize, ((192.0 / target_aspect).round() as usize).clamp(28, 192))
    } else {
        (((160.0 * target_aspect).round() as usize).clamp(48, 160), 160usize)
    };
    let small = cropped
        .resize_exact(bw as u32, bh as u32, image::imageops::FilterType::Triangle)
        .to_rgb8();
    let b1 = box_blur_rgb(small.as_raw(), bw, bh, 6);
    let b2 = box_blur_rgb(&b1, bw, bh, 6);
    let mut b3 = box_blur_rgb(&b2, bw, bh, 5);

    // Phira frosted-glass color curve: gentle saturation lift + controlled luminance
    for px in b3.chunks_exact_mut(3) {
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

    // Bilinear upscale into target BGRA buffer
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

            let r = ((b3[i00] as u32 * itx + b3[i10] as u32 * tx) * ity
                + (b3[i01] as u32 * itx + b3[i11] as u32 * tx) * ty)
                >> 16;
            let g = ((b3[i00 + 1] as u32 * itx + b3[i10 + 1] as u32 * tx) * ity
                + (b3[i01 + 1] as u32 * itx + b3[i11 + 1] as u32 * tx) * ty)
                >> 16;
            let b = ((b3[i00 + 2] as u32 * itx + b3[i10 + 2] as u32 * tx) * ity
                + (b3[i01 + 2] as u32 * itx + b3[i11 + 2] as u32 * tx) * ty)
                >> 16;
            let out = row + x * 4;
            bg_bgra[out] = b as u8;
            bg_bgra[out + 1] = g as u8;
            bg_bgra[out + 2] = r as u8;
            bg_bgra[out + 3] = 255;
        }
    }

    let thumb = if thumb_h > 4 {
        let th = thumb_h;
        let tw = ((th as f32 * (iw as f32 / ih as f32)).round() as u32).clamp(th, th * 2 + th / 2);
        let rgba = img
            .resize_exact(tw, th, image::imageops::FilterType::Lanczos3)
            .to_rgba8();
        let mut t_bgra = vec![0u8; (tw * th * 4) as usize];
        for (i, p) in rgba.chunks_exact(4).enumerate() {
            t_bgra[i * 4] = p[2];
            t_bgra[i * 4 + 1] = p[1];
            t_bgra[i * 4 + 2] = p[0];
            t_bgra[i * 4 + 3] = p[3];
        }
        Some((tw, th, t_bgra))
    } else {
        None
    };

    (ver, bg_bgra, thumb)
}

// ==================== SHARED FROSTED-GLASS & GEOMETRIC PRIMITIVES ====================

#[allow(clippy::too_many_arguments)]
#[inline]
pub fn blend_rect(buf: &mut [u8], w: i32, h: i32, x0: i32, y0: i32, x1: i32, y1: i32, cr: u8, cg: u8, cb: u8, ca: u8) {
    if ca == 0 {
        return;
    }
    let sx = x0.max(0);
    let sy = y0.max(0);
    let ex = x1.min(w);
    let ey = y1.min(h);
    if sx >= ex || sy >= ey {
        return;
    }
    let stride = w as usize * 4;
    if ca == 255 {
        for y in sy..ey {
            let row = y as usize * stride;
            for x in sx..ex {
                let i = row + x as usize * 4;
                buf[i] = cb;
                buf[i + 1] = cg;
                buf[i + 2] = cr;
                buf[i + 3] = 255;
            }
        }
    } else {
        let a = ca as u32;
        let ia = 255 - a;
        for y in sy..ey {
            let row = y as usize * stride;
            for x in sx..ex {
                let i = row + x as usize * 4;
                buf[i] = ((buf[i] as u32 * ia + cb as u32 * a) >> 8) as u8;
                buf[i + 1] = ((buf[i + 1] as u32 * ia + cg as u32 * a) >> 8) as u8;
                buf[i + 2] = ((buf[i + 2] as u32 * ia + cr as u32 * a) >> 8) as u8;
                buf[i + 3] = 255;
            }
        }
    }
}

#[inline]
fn blend_px(buf: &mut [u8], w: i32, h: i32, x: i32, y: i32, cr: u8, cg: u8, cb: u8, ca: u8) {
    if x < 0 || y < 0 || x >= w || y >= h || ca == 0 {
        return;
    }
    let i = (y as usize * w as usize + x as usize) * 4;
    let a = ca as u32;
    let ia = 255 - a;
    buf[i] = ((buf[i] as u32 * ia + cb as u32 * a) >> 8) as u8;
    buf[i + 1] = ((buf[i + 1] as u32 * ia + cg as u32 * a) >> 8) as u8;
    buf[i + 2] = ((buf[i + 2] as u32 * ia + cr as u32 * a) >> 8) as u8;
    buf[i + 3] = 255;
}

/// 4x4 supersampled convex polygon fill (used for Phigros slanted `/` parallelogram accents & indicators).
#[allow(clippy::too_many_arguments)]
pub fn aa_poly(buf: &mut [u8], w: i32, h: i32, pts: &[(f32, f32)], cr: u8, cg: u8, cb: u8, alpha: u8) {
    if pts.len() < 3 || alpha == 0 {
        return;
    }
    let (mut min_x, mut min_y) = (f32::MAX, f32::MAX);
    let (mut max_x, mut max_y) = (f32::MIN, f32::MIN);
    for &(px, py) in pts {
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
    }
    let x0 = (min_x.floor() as i32).max(0);
    let y0 = (min_y.floor() as i32).max(0);
    let x1 = (max_x.ceil() as i32).min(w - 1);
    let y1 = (max_y.ceil() as i32).min(h - 1);
    const SUB: [f32; 4] = [0.125, 0.375, 0.625, 0.875];
    for y in y0..=y1 {
        for x in x0..=x1 {
            let mut hits = 0u32;
            for &oy in &SUB {
                let sy = y as f32 + oy;
                for &ox in &SUB {
                    let sx = x as f32 + ox;
                    let (mut pos, mut neg) = (0u32, 0u32);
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

#[allow(clippy::too_many_arguments)]
pub fn aa_circle(buf: &mut [u8], w: i32, h: i32, cx: f32, cy: f32, r: f32, cr: u8, cg: u8, cb: u8, alpha: u8) {
    if r <= 0.0 || alpha == 0 {
        return;
    }
    let x0 = ((cx - r - 1.0).floor() as i32).max(0);
    let y0 = ((cy - r - 1.0).floor() as i32).max(0);
    let x1 = ((cx + r + 1.0).ceil() as i32).min(w - 1);
    let y1 = ((cy + r + 1.0).ceil() as i32).min(h - 1);
    for y in y0..=y1 {
        let dy = (y as f32 + 0.5) - cy;
        for x in x0..=x1 {
            let dx = (x as f32 + 0.5) - cx;
            let dist = (dx * dx + dy * dy).sqrt();
            let cov = (r + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(buf, w, h, x, y, cr, cg, cb, (cov * alpha as f32) as u8);
            }
        }
    }
}

/// Draws Phigros's signature slanted parallelogram accent bar (`/`).
#[allow(clippy::too_many_arguments)]
pub fn draw_slanted_bar(
    buf: &mut [u8],
    w: i32,
    h: i32,
    x: f32,
    top_y: f32,
    bot_y: f32,
    bar_w: f32,
    skew: f32,
    rgba: (u8, u8, u8, u8),
) {
    aa_poly(
        buf,
        w,
        h,
        &[
            (x + skew, top_y),
            (x + skew + bar_w, top_y),
            (x + bar_w, bot_y),
            (x, bot_y),
        ],
        rgba.0,
        rgba.1,
        rgba.2,
        rgba.3,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn blit_bgra_scaled(
    dst: &mut [u8],
    dw_buf: i32,
    dh_buf: i32,
    dx: i32,
    dy: i32,
    dw: i32,
    dh: i32,
    src: &[u8],
    sw: u32,
    sh: u32,
) {
    if dw <= 2 || dh <= 2 || sw == 0 || sh == 0 {
        return;
    }
    let stride = dw_buf as usize * 4;
    let sw_u = sw as usize;
    let sh_u = sh as usize;
    let max_sx = (sw_u - 1) as f32;
    let max_sy = (sh_u - 1) as f32;
    let inv_dw = 1.0 / (dw - 1).max(1) as f32;
    let inv_dh = 1.0 / (dh - 1).max(1) as f32;

    for y in 0..dh {
        let py = dy + y;
        if py < 0 || py >= dh_buf {
            continue;
        }
        let fy = (y as f32 * inv_dh) * max_sy;
        let y0 = (fy as usize).min(sh_u - 1);
        let y1 = (y0 + 1).min(sh_u - 1);
        let ty = ((fy - y0 as f32) * 256.0) as u32;
        let ity = 256 - ty;

        for x in 0..dw {
            let px = dx + x;
            if px < 0 || px >= dw_buf {
                continue;
            }
            let fx = (x as f32 * inv_dw) * max_sx;
            let x0 = (fx as usize).min(sw_u - 1);
            let x1 = (x0 + 1).min(sw_u - 1);
            let tx = ((fx - x0 as f32) * 256.0) as u32;
            let itx = 256 - tx;

            let i00 = (y0 * sw_u + x0) * 4;
            let i10 = (y0 * sw_u + x1) * 4;
            let i01 = (y1 * sw_u + x0) * 4;
            let i11 = (y1 * sw_u + x1) * 4;

            let di = py as usize * stride + px as usize * 4;
            for c in 0..3 {
                let v = ((src[i00 + c] as u32 * itx + src[i10 + c] as u32 * tx) * ity
                    + (src[i01 + c] as u32 * itx + src[i11 + c] as u32 * tx) * ty)
                    >> 16;
                dst[di + c] = v as u8;
            }
            dst[di + 3] = 255;
        }
    }
}

/// 2x2 box-filter downsample from `(w*2) x (h*2)` BGRA into `w x h` BGRA (2x SSAA).
///
/// # Safety
/// `src` must point to at least `(w * 2) * (h * 2) * 4` valid bytes and `dst` to `w * h * 4` writable bytes.
pub unsafe fn downsample_2x_bgra(src: *const u8, dst: *mut u8, w: i32, h: i32) {
    let w_us = w.max(0) as usize;
    let h_us = h.max(0) as usize;
    let sw_us = w_us * 2;
    let src_stride = sw_us * 4;
    let dst_stride = w_us * 4;
    for y in 0..h_us {
        let r0 = src.add((y * 2) * src_stride);
        let r1 = src.add((y * 2 + 1) * src_stride);
        let drow = dst.add(y * dst_stride);
        for x in 0..w_us {
            let sx = x * 8;
            let dx = x * 4;
            for c in 0..4 {
                let sum = *r0.add(sx + c) as u32
                    + *r0.add(sx + 4 + c) as u32
                    + *r1.add(sx + c) as u32
                    + *r1.add(sx + 4 + c) as u32;
                *drow.add(dx + c) = ((sum + 2) >> 2) as u8;
            }
        }
    }
}
