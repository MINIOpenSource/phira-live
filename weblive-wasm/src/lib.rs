//! Pure Rust WebAssembly (wasm32-unknown-unknown) 1x native renderer for Phira WebLive:
//! - `render_plt_wasm`: renders upper PLT 4-lane timeline, multi-note gold highlights,
//!   nonlinear ±80/±160ms hit-error graph, anti-aliased dots, EMA trend curve, NPS bar, 32-bin histogram.
//! - `render_prpr_wasm`: renders lower prpr core playfield (rotated judge lines, Tap/Hold/Drag/Flick notes,
//!   golden multi-note borders, hit-fx bursts, progress bar).

use std::alloc::{alloc as std_alloc, dealloc as std_dealloc, Layout};

static mut FB: Vec<u8> = Vec::new();

#[no_mangle]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return std::ptr::null_mut();
    }
    let layout = Layout::from_size_align(len, 8).unwrap();
    unsafe { std_alloc(layout) }
}

#[no_mangle]
pub extern "C" fn dealloc(ptr: *mut u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    let layout = Layout::from_size_align(len, 8).unwrap();
    unsafe { std_dealloc(ptr, layout) }
}

#[no_mangle]
pub extern "C" fn fb_ptr() -> *const u8 {
    unsafe { FB.as_ptr() }
}

fn ensure_fb(w: usize, h: usize) -> &'static mut [u8] {
    let needed = w.saturating_mul(h).saturating_mul(4);
    unsafe {
        if FB.len() != needed {
            FB.resize(needed, 0);
        } else {
            FB.fill(0);
        }
        &mut FB
    }
}

/// Premultiply-aware straight RGBA Porter-Duff `source-over` pixel blend.
#[inline(always)]
fn blend_px(buf: &mut [u8], w: i32, h: i32, x: i32, y: i32, r: u8, g: u8, b: u8, a: u8) {
    if a == 0 || x < 0 || y < 0 || x >= w || y >= h {
        return;
    }
    let idx = ((y * w + x) as usize) * 4;
    let sa = a as u32;
    let da = buf[idx + 3] as u32;
    if sa == 255 || da == 0 {
        buf[idx] = r;
        buf[idx + 1] = g;
        buf[idx + 2] = b;
        buf[idx + 3] = a;
        return;
    }
    let inv_sa = 255 - sa;
    let out_a = sa + (da * inv_sa) / 255;
    if out_a == 0 {
        return;
    }
    let sr = r as u32 * sa;
    let sg = g as u32 * sa;
    let sb = b as u32 * sa;
    let dr = (buf[idx] as u32 * da * inv_sa) / 255;
    let dg = (buf[idx + 1] as u32 * da * inv_sa) / 255;
    let db = (buf[idx + 2] as u32 * da * inv_sa) / 255;
    buf[idx] = ((sr + dr) / out_a).min(255) as u8;
    buf[idx + 1] = ((sg + dg) / out_a).min(255) as u8;
    buf[idx + 2] = ((sb + db) / out_a).min(255) as u8;
    buf[idx + 3] = out_a.min(255) as u8;
}

fn fill_rect(buf: &mut [u8], w: i32, h: i32, x0: i32, y0: i32, x1: i32, y1: i32, r: u8, g: u8, b: u8, a: u8) {
    if a == 0 {
        return;
    }
    let x0 = x0.max(0);
    let y0 = y0.max(0);
    let x1 = x1.min(w);
    let y1 = y1.min(h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for y in y0..y1 {
        for x in x0..x1 {
            blend_px(buf, w, h, x, y, r, g, b, a);
        }
    }
}

fn aa_circle(buf: &mut [u8], w: i32, h: i32, cx: f32, cy: f32, rad: f32, r: u8, g: u8, b: u8, a: u8) {
    let x0 = (cx - rad - 1.0).floor().max(0.0) as i32;
    let x1 = (cx + rad + 1.0).ceil().min((w - 1) as f32) as i32;
    let y0 = (cy - rad - 1.0).floor().max(0.0) as i32;
    let y1 = (cy + rad + 1.0).ceil().min((h - 1) as f32) as i32;
    for y in y0..=y1 {
        let dy = y as f32 + 0.5 - cy;
        for x in x0..=x1 {
            let dx = x as f32 + 0.5 - cx;
            let dist = (dx * dx + dy * dy).sqrt();
            let cov = (rad + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(buf, w, h, x, y, r, g, b, (a as f32 * cov) as u8);
            }
        }
    }
}

fn aa_line(buf: &mut [u8], w: i32, h: i32, mut x0: f32, mut y0: f32, mut x1: f32, mut y1: f32, r: u8, g: u8, b: u8, a: u8) {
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
    let ix0 = x0.floor() as i32;
    let ix1 = x1.ceil() as i32;
    for ix in ix0..=ix1 {
        let fy = y0 + (ix as f32 - x0) * grad;
        let iy = fy.floor() as i32;
        let frac = fy - iy as f32;
        let a0 = (a as f32 * (1.0 - frac)) as u8;
        let a1 = (a as f32 * frac) as u8;
        if steep {
            blend_px(buf, w, h, iy, ix, r, g, b, a0);
            blend_px(buf, w, h, iy + 1, ix, r, g, b, a1);
        } else {
            blend_px(buf, w, h, ix, iy, r, g, b, a0);
            blend_px(buf, w, h, ix, iy + 1, r, g, b, a1);
        }
    }
}

/// Draw an anti-aliased rotated rectangle centered at (cx, cy) with half-extents (hw, hh) and rotation `rot`.
fn fill_rot_rect(
    buf: &mut [u8],
    w: i32,
    h: i32,
    cx: f32,
    cy: f32,
    hw: f32,
    hh: f32,
    rot: f32,
    r: u8,
    g: u8,
    b: u8,
    a: u8,
    clip_x0: i32,
    clip_y0: i32,
    clip_x1: i32,
    clip_y1: i32,
) {
    if a == 0 || hw <= 0.1 || hh <= 0.1 {
        return;
    }
    let cos_r = rot.cos();
    let sin_r = rot.sin();
    let bx = hw * cos_r.abs() + hh * sin_r.abs() + 1.5;
    let by = hw * sin_r.abs() + hh * cos_r.abs() + 1.5;
    let x0 = (cx - bx).floor().max(clip_x0 as f32).max(0.0) as i32;
    let x1 = (cx + bx).ceil().min(clip_x1 as f32).min((w - 1) as f32) as i32;
    let y0 = (cy - by).floor().max(clip_y0 as f32).max(0.0) as i32;
    let y1 = (cy + by).ceil().min(clip_y1 as f32).min((h - 1) as f32) as i32;
    if x0 > x1 || y0 > y1 {
        return;
    }
    for y in y0..=y1 {
        let dy = y as f32 + 0.5 - cy;
        for x in x0..=x1 {
            let dx = x as f32 + 0.5 - cx;
            // Rotate point into rect local space
            let lx = dx * cos_r + dy * sin_r;
            let ly = -dx * sin_r + dy * cos_r;
            let ex = hw + 0.5 - lx.abs();
            let ey = hh + 0.5 - ly.abs();
            let cov = ex.min(ey).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(buf, w, h, x, y, r, g, b, (a as f32 * cov) as u8);
            }
        }
    }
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

/// Render upper PLT pane into linear RGBA buffer.
/// - `notes_ptr`: packed f32 quads `[t, et, kind, multi]` × `notes_count`
/// - `marks_ptr`: packed f32 triples `[t, kind, diff_ms]` × `marks_count`
/// - `hist_ptr`: 32 × u32 bins
#[no_mangle]
pub extern "C" fn render_plt_wasm(
    w: i32,
    h: i32,
    time: f32,
    length: f32,
    nps: f32,
    notes_ptr: *const f32,
    notes_count: usize,
    marks_ptr: *const f32,
    marks_count: usize,
    hist_ptr: *const u32,
) {
    if w <= 8 || h <= 8 {
        return;
    }
    let buf = ensure_fb(w as usize, h as usize);
    let header_h = ((h as f32 * 0.20).round() as i32).max(32);
    fill_rect(buf, w, h, 0, 0, w, header_h, 10, 14, 24, 145);
    fill_rect(buf, w, h, 0, header_h - 1, w, header_h, 255, 255, 255, 45);

    let left_pad = 62;
    let hist_w = 40;
    let hist_gap = 8;
    let right_pad = 14;
    let plot_right = (w - right_pad - hist_w - hist_gap).max(left_pad + 120);
    let plot_w = (plot_right - left_pad).max(1);
    let gap_y = 5;
    let mid_bar_h = 16;
    let bot_pad = 6;
    let avail_h = (h - header_h - gap_y * 2 - mid_bar_h - bot_pad).max(60);
    let note_top = header_h + gap_y;
    let note_h = (avail_h as f32 * 0.48).round() as i32;
    let note_bot = note_top + note_h;
    let err_top = note_bot + mid_bar_h;
    let err_bot = h - bot_pad;
    let err_h = (err_bot - err_top).max(36);
    let err_mid = err_top + err_h / 2;
    let err_half = err_h as f32 * 0.46;

    let total_sec = 7.0f32;
    let cruise_past = 4.48f32;
    let win_start = if length <= total_sec {
        0.0
    } else {
        (time - cruise_past).clamp(0.0, (length - total_sec).max(0.0))
    };
    let win_end = win_start + if length <= total_sec { total_sec.max(length) } else { total_sec };
    let win_span = (win_end - win_start).max(0.001);
    let time_to_x = |t: f32| -> i32 { left_pad + (((t - win_start) / win_span) * plot_w as f32).round() as i32 };
    let playhead_x = time_to_x(time).clamp(left_pad, plot_right);

    // Note timeline glass panel + lanes
    fill_rect(buf, w, h, left_pad, note_top, plot_right, note_bot, 10, 14, 24, 132);
    fill_rect(buf, w, h, left_pad, note_top, plot_right, note_top + 1, 255, 255, 255, 42);
    let lane_h = (note_h / 4).max(8);
    let lane_rgb: [(u8, u8, u8); 4] = [
        (58, 200, 255),
        (77, 166, 255),
        (255, 224, 85),
        (255, 77, 141),
    ];
    for i in 0..4 {
        let ly = note_top + i * lane_h;
        if i % 2 == 1 {
            fill_rect(buf, w, h, left_pad, ly, plot_right, (ly + lane_h).min(note_bot), 255, 255, 255, 10);
        }
        if i > 0 {
            fill_rect(buf, w, h, left_pad, ly, plot_right, ly + 1, 255, 255, 255, 22);
        }
        let (lr, lg, lb) = lane_rgb[i as usize];
        fill_rect(buf, w, h, 12, ly + 3, 15, (ly + lane_h - 3).max(ly + 4), lr, lg, lb, 240);
    }

    // Error graph glass panel + nonlinear zones
    fill_rect(buf, w, h, left_pad, err_top, plot_right, err_bot, 10, 14, 24, 138);
    fill_rect(buf, w, h, left_pad, err_top, plot_right, err_top + 1, 255, 255, 255, 42);
    let p_half = (err_half * 0.70) as i32;
    let e_half = err_half as i32;
    fill_rect(buf, w, h, left_pad, err_mid - e_half, plot_right, err_mid + e_half, 60, 175, 230, 20);
    fill_rect(buf, w, h, left_pad, err_mid - p_half, plot_right, err_mid + p_half, 255, 212, 72, 30);
    fill_rect(buf, w, h, left_pad, err_mid, plot_right, err_mid + 1, 255, 238, 165, 150);

    // Vertical 1s grid
    for s in (win_start.floor() as i32)..=(win_end.ceil() as i32) {
        let gx = time_to_x(s as f32);
        if gx > left_pad + 4 && gx < plot_right - 4 && s >= 0 {
            fill_rect(buf, w, h, gx, note_top, gx + 1, note_bot, 255, 255, 255, 25);
            fill_rect(buf, w, h, gx, err_top, gx + 1, err_bot, 255, 255, 255, 22);
        }
    }

    // Draw notes
    if !notes_ptr.is_null() && notes_count > 0 {
        let notes = unsafe { std::slice::from_raw_parts(notes_ptr, notes_count * 4) };
        let nhh = ((lane_h as f32 * 0.32).round() as i32).max(2);
        let hhh = ((lane_h as f32 * 0.20).round() as i32).max(2);
        for chunk in notes.chunks_exact(4) {
            let nt = chunk[0];
            let et = chunk[1];
            let kind = (chunk[2] as i32).clamp(0, 3);
            let multi = chunk[3] > 0.5;
            let x0 = time_to_x(nt).clamp(left_pad, plot_right);
            let x1 = time_to_x(et).clamp(left_pad, plot_right);
            let cy = note_top + kind * lane_h + lane_h / 2;
            let past = nt < time;
            let (nr, ng, nb) = lane_rgb[kind as usize];
            let na = if past { 115 } else { 248 };
            if kind == 1 && x1 > x0 + 4 {
                fill_rect(buf, w, h, x0, cy - hhh, x1, cy + hhh, nr, ng, nb, if past { 95 } else { 200 });
                if multi && !past {
                    fill_rect(buf, w, h, x0 - 4, cy - nhh - 1, x0 + 4, cy + nhh + 1, 255, 218, 72, 240);
                }
                fill_rect(buf, w, h, x0 - 3, cy - nhh, x0 + 3, cy + nhh, 235, 248, 255, na);
            } else {
                if multi {
                    fill_rect(buf, w, h, x0 - 6, cy - nhh - 2, x0 + 6, cy + nhh + 2, 255, 218, 72, if past { 120 } else { 245 });
                }
                fill_rect(buf, w, h, x0 - 4, cy - nhh, x0 + 4, cy + nhh, nr, ng, nb, na);
            }
        }
    }

    // Draw hit-error dots + EMA curve
    if !marks_ptr.is_null() && marks_count > 0 {
        let marks = unsafe { std::slice::from_raw_parts(marks_ptr, marks_count * 3) };
        let mut ema_y: Option<f32> = None;
        let mut prev_pt: Option<(f32, f32)> = None;
        for chunk in marks.chunks_exact(3) {
            let mt = chunk[0];
            let mk = chunk[1] as i32;
            let diff_ms = chunk[2];
            let mx = time_to_x(mt);
            if mx < left_pad || mx > plot_right {
                continue;
            }
            let (mr, mg, mb) = match mk {
                0 => (255, 224, 92),
                1 => (84, 218, 255),
                2 => (202, 126, 255),
                _ => (255, 82, 82),
            };
            if mk == 3 {
                fill_rect(buf, w, h, mx - 1, err_top + 3, mx + 2, err_bot - 3, mr, mg, mb, 215);
            } else {
                let y = (err_mid as f32 + ms_to_norm(diff_ms) * err_half)
                    .clamp((err_top + 4) as f32, (err_bot - 4) as f32);
                let ey = match ema_y {
                    Some(p) => p * 0.74 + y * 0.26,
                    None => y,
                };
                ema_y = Some(ey);
                if let Some((px, py)) = prev_pt {
                    if (mx as f32 - px).abs() <= 150.0 {
                        aa_line(buf, w, h, px, py, mx as f32, ey, 165, 225, 255, 170);
                    }
                }
                prev_pt = Some((mx as f32, ey));
                aa_circle(buf, w, h, mx as f32, y, 3.2, mr, mg, mb, 240);
                aa_circle(buf, w, h, mx as f32, y, 1.3, 255, 255, 255, 245);
            }
        }
    }

    // Playhead
    fill_rect(buf, w, h, playhead_x - 3, note_top, playhead_x + 4, note_bot, 90, 210, 255, 90);
    fill_rect(buf, w, h, playhead_x - 1, note_top, playhead_x + 1, note_bot, 255, 255, 255, 255);
    fill_rect(buf, w, h, playhead_x - 3, err_top, playhead_x + 4, err_bot, 90, 210, 255, 85);
    fill_rect(buf, w, h, playhead_x - 1, err_top, playhead_x + 1, err_bot, 255, 255, 255, 255);

    // Right NPS card & 32-bin histogram
    let hx0 = plot_right + hist_gap;
    let hx1 = w - right_pad;
    fill_rect(buf, w, h, hx0, note_top, hx1, note_bot, 10, 14, 24, 148);
    fill_rect(buf, w, h, hx0, err_top, hx1, err_bot, 10, 14, 24, 148);
    fill_rect(buf, w, h, hx0, err_mid, hx1, err_mid + 1, 255, 238, 165, 110);
    let nps_fill = (nps / 24.0).clamp(0.0, 1.0);
    let nps_bh = ((note_bot - note_top - 4) as f32 * nps_fill).round() as i32;
    if nps_bh > 0 {
        let (nr, ng, nb) = if nps >= 16.0 {
            (255, 110, 145)
        } else if nps >= 8.0 {
            (255, 214, 88)
        } else {
            (80, 212, 255)
        };
        fill_rect(buf, w, h, hx0 + 2, (note_bot - 2 - nps_bh).max(note_top + 2), hx1 - 2, note_bot - 2, nr, ng, nb, 92);
    }
    if !hist_ptr.is_null() {
        let hist = unsafe { std::slice::from_raw_parts(hist_ptr, 32) };
        let max_bin = hist.iter().copied().max().unwrap_or(0);
        if max_bin > 0 {
            let iw = (hx1 - hx0 - 4).max(4) as f32;
            for (bi, &cnt) in hist.iter().enumerate() {
                if cnt == 0 {
                    continue;
                }
                let n0 = (bi as f32 / 32.0) * 2.0 - 1.0;
                let n1 = ((bi + 1) as f32 / 32.0) * 2.0 - 1.0;
                let by0 = (err_mid as f32 + n0 * err_half).round() as i32;
                let by1 = ((err_mid as f32 + n1 * err_half).round() as i32).max(by0 + 1);
                let bw = ((cnt as f32 / max_bin as f32) * iw).round().max(2.0) as i32;
                let (hr, hg, hb) = if ((n0 + n1) * 0.5).abs() <= 0.70 {
                    (255, 220, 88)
                } else {
                    (84, 218, 255)
                };
                fill_rect(buf, w, h, hx0 + 2, by0.max(err_top + 1), (hx0 + 2 + bw).min(hx1 - 2), by1.min(err_bot - 1), hr, hg, hb, 225);
            }
        }
    }

    // Bottom progress bar
    let prog = (time / length.max(0.001)).clamp(0.0, 1.0);
    let pw = (w as f32 * prog).round() as i32;
    fill_rect(buf, w, h, 0, h - 2, w, h, 255, 255, 255, 32);
    fill_rect(buf, w, h, 0, h - 2, pw, h, 100, 220, 255, 235);
}

/// Render lower prpr core playfield into linear RGBA buffer at 1x native resolution.
/// - `lines_ptr`: packed f32 × 7 `[x, y, rot, alpha, r, g, b]` × `lines_count`
/// - `notes_ptr`: packed f32 × 7 `[x, y, rot, kind, multi, hold_len, alpha]` × `notes_count`
#[no_mangle]
pub extern "C" fn render_prpr_wasm(
    w: i32,
    h: i32,
    aspect: f32,
    bg_dim: f32,
    prog: f32,
    lines_ptr: *const f32,
    lines_count: usize,
    notes_ptr: *const f32,
    notes_count: usize,
) {
    if w <= 8 || h <= 8 {
        return;
    }
    let buf = ensure_fb(w as usize, h as usize);
    let dim_a = (bg_dim.clamp(0.25, 0.92) * 255.0) as u8;
    fill_rect(buf, w, h, 0, 0, w, h, 8, 12, 20, dim_a);

    let asp = if aspect > 0.1 { aspect } else { 16.0 / 9.0 };
    let mut cw = w as f32;
    let mut ch = cw / asp;
    if ch > h as f32 {
        ch = h as f32;
        cw = ch * asp;
    }
    let ox = (w as f32 - cw) * 0.5;
    let oy = (h as f32 - ch) * 0.5;
    let cx0 = ox.floor() as i32;
    let cy0 = oy.floor() as i32;
    let cx1 = (ox + cw).ceil() as i32;
    let cy1 = (oy + ch).ceil() as i32;
    let to_x = |wx: f32| -> f32 { ox + (wx + 1.0) * 0.5 * cw };
    let to_y = |wy: f32| -> f32 { oy + (0.5 - wy * asp * 0.5) * ch };
    let unit_x = cw * 0.5;
    let line_hh = (ch * 0.0022).max(1.2);
    let note_hw = cw * 0.044;
    let note_hh = (ch * 0.0075).max(3.0);

    // Judge lines
    if !lines_ptr.is_null() && lines_count > 0 {
        let lines = unsafe { std::slice::from_raw_parts(lines_ptr, lines_count * 7) };
        for c in lines.chunks_exact(7) {
            let alpha = c[3].clamp(0.0, 1.0);
            if alpha <= 0.01 {
                continue;
            }
            fill_rot_rect(
                buf,
                w,
                h,
                to_x(c[0]),
                to_y(c[1]),
                cw * 1.5,
                line_hh,
                -c[2],
                c[4] as u8,
                c[5] as u8,
                c[6] as u8,
                (alpha * 255.0) as u8,
                cx0,
                cy0,
                cx1,
                cy1,
            );
        }
    }

    // Notes
    let note_cols: [(u8, u8, u8); 4] = [
        (66, 200, 255),
        (88, 180, 255),
        (255, 228, 92),
        (255, 77, 141),
    ];
    if !notes_ptr.is_null() && notes_count > 0 {
        let notes = unsafe { std::slice::from_raw_parts(notes_ptr, notes_count * 7) };
        for c in notes.chunks_exact(7) {
            let alpha = c[6].clamp(0.0, 1.0);
            if alpha <= 0.01 {
                continue;
            }
            let nx = to_x(c[0]);
            let ny = to_y(c[1]);
            let rot = -c[2];
            let kind = (c[3] as usize).min(3);
            let multi = c[4] > 0.5;
            let hold_len = c[5];
            let a8 = (alpha * 255.0) as u8;
            let (nr, ng, nb) = note_cols[kind];

            if kind == 1 && hold_len > 0.001 {
                let hpx = (hold_len * unit_x).min(ch * 1.6);
                let sin_r = rot.sin();
                let cos_r = rot.cos();
                let bx = nx + sin_r * (hpx * 0.5);
                let by = ny - cos_r * (hpx * 0.5);
                fill_rot_rect(buf, w, h, bx, by, note_hw * 0.88, hpx * 0.5, rot, 88, 180, 255, (alpha * 185.0) as u8, cx0, cy0, cx1, cy1);
            }
            if multi {
                fill_rot_rect(buf, w, h, nx, ny, note_hw + 2.0, note_hh + 2.0, rot, 255, 223, 92, a8, cx0, cy0, cx1, cy1);
            }
            fill_rot_rect(buf, w, h, nx, ny, note_hw, note_hh, rot, nr, ng, nb, a8, cx0, cy0, cx1, cy1);
            fill_rot_rect(buf, w, h, nx, ny, note_hw * 0.88, (note_hh * 0.36).max(1.0), rot, 255, 255, 255, (alpha * 215.0) as u8, cx0, cy0, cx1, cy1);
        }
    }

    // Top song progress bar
    let pw = (cw * prog.clamp(0.0, 1.0)).round() as i32;
    let ph = ((ch * 0.005).round() as i32).max(2);
    fill_rect(buf, w, h, cx0, cy0, cx0 + pw, cy0 + ph, 255, 255, 255, 220);
}
