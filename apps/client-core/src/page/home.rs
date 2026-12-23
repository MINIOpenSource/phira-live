prpr_l10n::tl_file!("home");

use super::{LibraryPage, NextPage, Page, ResPackPage, SFader, SettingsPage, SharedState};
use crate::{dir, get_data, icons::Icons, threed::ThreeD};
use ::rand::{random, thread_rng, Rng};
use anyhow::Result;
use image::DynamicImage;
use inputbox::InputBox;
use macroquad::prelude::*;
use prpr::{
    config::JudgeMode,
    core::{BOLD_FONT, PGR_FONT},
    ext::{poll_future, semi_black, semi_white, LocalTask, RectExt, SafeTexture, ScaleType},
    fs,
    info::ChartInfo,
    scene::{request_input, return_input, show_error, show_message, take_input, GameMode, LoadingScene, NextScene},
    task::Task,
    ui::{button_hit, button_hit_large, clip_rounded_rect, DRectButton, Dialog, RectButton, Ui},
};
use std::{
    borrow::Cow,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use tap::Tap;
use tracing::warn;

const BOARD_SWITCH_TIME: f32 = 4.;
const BOARD_TRANSIT_TIME: f32 = 1.2;
const TOURNAMENT_TAP_COUNT: u8 = 9;
const TOURNAMENT_TAP_WINDOW: f32 = 2.5;

pub struct HomePage {
    icons: Arc<Icons>,

    btn_play: DRectButton,
    btn_respack: DRectButton,
    btn_settings: DRectButton,

    next_page: Option<NextPage>,

    need_back: bool,
    sf: SFader,

    board_task: Option<Task<Result<Option<DynamicImage>>>>,
    board_last_time: f32,
    board_last: Option<String>,
    board_tex_last: Option<SafeTexture>,
    board_tex: Option<SafeTexture>,
    board_dir: bool,

    btn_play_3d: ThreeD,
    btn_other_3d: ThreeD,

    tournament_tap_count: u8,
    tournament_last_tap_t: f32,
    tournament_exit_confirmed: Arc<AtomicBool>,
    tournament_load_task: LocalTask<Result<LoadingScene>>,
    normal_left_hold: Option<(u64, Vec2, f32)>,
    bp_selected_key: Option<String>,
    bp_card_rects: Vec<(String, Rect)>,
    bp_cover_texs: std::collections::HashMap<String, SafeTexture>,
    bp_confirm_rect: Rect,
    bp_page: usize,
    bp_prev_btn: RectButton,
    bp_next_btn: RectButton,
    tm_title_hold: Option<(u64, Vec2, f32)>,
}

impl HomePage {
    pub async fn new(icons: Arc<Icons>) -> Result<Self> {
        Ok(Self {
            icons,

            btn_play: DRectButton::new().with_delta(-0.01).no_sound(),
            btn_respack: DRectButton::new().with_elevation(0.002).no_sound(),
            btn_settings: DRectButton::new().with_radius(0.008).with_delta(-0.003).with_elevation(0.002),

            next_page: None,

            need_back: false,
            sf: SFader::new(),

            board_task: None,
            board_last_time: f32::NEG_INFINITY,
            board_last: None,
            board_tex_last: None,
            board_tex: None,
            board_dir: false,

            btn_play_3d: ThreeD::new(),
            btn_other_3d: ThreeD::new().tap_mut(|it| {
                it.anchor = vec2(0.2, -0.2);
                it.angle = 0.14;
                it.sync();
            }),

            tournament_tap_count: 0,
            tournament_last_tap_t: -100.0,
            tournament_exit_confirmed: Arc::new(AtomicBool::new(false)),
            tournament_load_task: None,
            normal_left_hold: None,
            bp_selected_key: None,
            bp_card_rects: Vec::new(),
            bp_cover_texs: std::collections::HashMap::new(),
            bp_confirm_rect: Rect::default(),
            bp_page: 0,
            bp_prev_btn: RectButton::new(),
            bp_next_btn: RectButton::new(),
            tm_title_hold: None,
        })
    }

    fn render_hero(&self, ui: &mut Ui, s: &mut SharedState) {
        s.render_fader(ui, |ui| {
            let cx = -0.50;
            let cy = -0.02;

            // App icon
            let icon_sz = 0.22;
            let ir = Rect::new(cx - icon_sz / 2., cy - 0.26, icon_sz, icon_sz);
            ui.fill_path(&ir.rounded(0.028), (*self.icons.icon, ir));

            // "/ Phira Live" title
            let title_y = ir.bottom() + 0.085;
            let title_r = ui
                .text("Phira Live")
                .pos(cx + 0.025, title_y)
                .anchor(0.5, 0.5)
                .no_baseline()
                .size(0.95)
                .color(WHITE)
                .draw_using(&BOLD_FONT);
            ui.text("/")
                .pos(title_r.x - 0.025, title_y)
                .anchor(1., 0.5)
                .no_baseline()
                .size(0.95)
                .color(Color::from_rgba(110, 210, 255, 255))
                .draw_using(&BOLD_FONT);

            // Version line
            let ver_y = title_r.bottom() + 0.045;
            ui.text(env!("VERSION_STRING"))
                .pos(cx, ver_y)
                .anchor(0.5, 0.)
                .size(0.36)
                .color(semi_white(0.72))
                .draw();

            // Active judge mode badge
            let judge_label = match get_data().config.judge_mode {
                JudgeMode::Default => "判定模式 · 默认",
                JudgeMode::Phigros => "判定模式 · Phigros",
                JudgeMode::Challenge => "判定模式 · 课题模式",
            };
            let badge_y = ver_y + 0.062;
            let mut jt = ui
                .text(judge_label)
                .pos(cx, badge_y)
                .anchor(0.5, 0.)
                .size(0.36)
                .color(Color::from_rgba(140, 215, 255, 235));
            let jr = jt.measure().nonuniform_feather(0.028, 0.012);
            jt.ui.fill_path(&jr.rounded(0.008), semi_black(0.38));
            jt.draw();
        });
    }

    fn render_tournament_ready(&mut self, ui: &mut Ui, s: &mut SharedState) {
        let sync_opt = prpr::tournament::get_client_sync_state();
        let has_pool = sync_opt.as_ref().is_some_and(|st| !st.pool.is_empty());

        if !has_pool {
            self.bp_card_rects.clear();
            self.bp_confirm_rect = Rect::default();
            s.render_fader(ui, |ui| {
                ui.text("Phira Live 赛事模式")
                    .pos(0.0, -0.10)
                    .anchor(0.5, 0.5)
                    .no_baseline()
                    .size(0.86)
                    .color(WHITE)
                    .draw_using(&BOLD_FONT);

                let (sub_text, sub_color) = if let Some(peer) = prpr::mirror::get_connected_peer() {
                    (format!("已连接 {peer}"), Color::from_rgba(105, 245, 155, 255))
                } else if let Some(target) = prpr::mirror::tablet_tournament_host() {
                    (format!("正在连接 {target}"), Color::from_rgba(255, 214, 105, 255))
                } else {
                    ("正在搜索主机".to_string(), Color::from_rgba(255, 214, 105, 255))
                };

                ui.text(sub_text)
                    .pos(0.0, 0.03)
                    .anchor(0.5, 0.5)
                    .no_baseline()
                    .size(0.46)
                    .color(sub_color)
                    .draw();

                if let Some(ref st) = sync_opt {
                    if prpr::mirror::get_connected_peer().is_some() {
                        let seat = (b'A' + (st.my_slot % 26)) as char;
                        let name_part = if st.my_name.trim().is_empty() {
                            format!("席位 {seat}")
                        } else {
                            format!("席位 {seat}  ·  {}", st.my_name)
                        };
                        let id_str = if st.my_team > 0 {
                            format!("{name_part}  ·  {}", prpr::tournament::team_label(st.my_team))
                        } else {
                            name_part
                        };
                        let id_col = match st.my_team {
                            1 => Color::from_rgba(255, 148, 162, 248),
                            2 => Color::from_rgba(136, 206, 255, 248),
                            _ => Color::from_rgba(168, 224, 255, 240),
                        };
                        ui.text(id_str)
                            .pos(0.0, 0.14)
                            .anchor(0.5, 0.5)
                            .no_baseline()
                            .size(0.42)
                            .color(id_col)
                            .draw_using(&BOLD_FONT);
                    }
                }

                if let Some(status) = prpr::mirror::tablet_tournament_status() {
                    let is_warn = status.starts_with("主机");
                    ui.text(status)
                        .pos(0.0, 0.25)
                        .anchor(0.5, 0.5)
                        .no_baseline()
                        .size(if is_warn { 0.42 } else { 0.36 })
                        .max_width(1.75)
                        .color(if is_warn {
                            Color::from_rgba(255, 162, 112, 252)
                        } else {
                            Color::from_rgba(140, 215, 255, 235)
                        })
                        .draw();
                }
            });
            return;
        }

        // ==================== COLLABORATIVE CLIENT BAN / PICK CONSOLE ====================
        let st = sync_opt.unwrap();
        let top = ui.top;
        let my_turn = st.is_my_turn();

        // Decode newly synced cover thumbnails once into GPU textures
        for item in &st.pool {
            if !item.cover_jpeg_b64.is_empty() && !self.bp_cover_texs.contains_key(&item.chart_key) {
                use base64::Engine as _;
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&item.cover_jpeg_b64) {
                    if let Ok(img) = image::load_from_memory(&bytes) {
                        let rgba = img.to_rgba8();
                        let tex = Texture2D::from_rgba8(
                            rgba.width() as u16,
                            rgba.height() as u16,
                            rgba.as_raw(),
                        );
                        tex.set_filter(FilterMode::Linear);
                        self.bp_cover_texs.insert(item.chart_key.clone(), SafeTexture::from(tex));
                    }
                }
            }
        }

        // Background dim for crisp readability over home background
        ui.fill_rect(ui.screen_rect(), Color::from_rgba(6, 10, 18, 212));

        // Top Bar: Title (left 9-tap exit / long-press IP) | Series Scoreboard (center) | My Identity (right)
        let top_y = -top + 0.068;
        ui.text("/ Phira Live")
            .pos(-0.92, top_y)
            .anchor(0.0, 0.5)
            .no_baseline()
            .size(0.52)
            .color(WHITE)
            .draw_using(&BOLD_FONT);

        if st.is_bo {
            let score_txt = format!(
                "{}   {}  {} : {}  {}",
                st.format_label, st.red_name, st.red_wins, st.blue_wins, st.blue_name
            );
            ui.text(score_txt)
                .pos(0.0, top_y)
                .anchor(0.5, 0.5)
                .no_baseline()
                .size(0.44)
                .color(Color::from_rgba(255, 234, 156, 250))
                .draw_using(&BOLD_FONT);
        } else {
            ui.text(&st.format_label)
                .pos(0.0, top_y)
                .anchor(0.5, 0.5)
                .no_baseline()
                .size(0.42)
                .color(Color::from_rgba(162, 218, 255, 245))
                .draw_using(&BOLD_FONT);
        }

        let seat = (b'A' + (st.my_slot % 26)) as char;
        let me_lbl = match (st.my_name.trim().is_empty(), st.my_team) {
            (true, 0) => format!("席位 {seat}"),
            (true, tm) => format!("席位 {seat} · {}", prpr::tournament::team_label(tm)),
            (false, 0) => format!("{seat} · {}", st.my_name),
            (false, tm) => format!("{seat} · {} · {}", st.my_name, prpr::tournament::team_label(tm)),
        };
        let me_col = match st.my_team {
            1 => Color::from_rgba(255, 138, 152, 250),
            2 => Color::from_rgba(122, 204, 255, 250),
            _ => Color::from_rgba(182, 224, 255, 245),
        };
        ui.text(me_lbl)
            .pos(0.92, top_y)
            .anchor(1.0, 0.5)
            .no_baseline()
            .max_width(0.55)
            .size(0.36)
            .color(me_col)
            .draw_using(&BOLD_FONT);

        // Turn Status Banner
        let banner_r = Rect::new(-0.92, -top + 0.122, 1.84, 0.074);
        let (banner_txt, banner_col, banner_bg) = if let Some(status) = prpr::mirror::tablet_tournament_status()
            .filter(|s| s.starts_with("接收") || s.starts_with("主机"))
        {
            (status, Color::from_rgba(255, 212, 108, 252), Color::from_rgba(44, 34, 14, 220))
        } else if my_turn {
            if st.turn_is_pick {
                (
                    "当前回合：选图".to_string(),
                    Color::from_rgba(92, 242, 174, 255),
                    Color::from_rgba(16, 62, 48, 225),
                )
            } else {
                (
                    "当前回合：禁图".to_string(),
                    Color::from_rgba(255, 118, 134, 255),
                    Color::from_rgba(68, 20, 30, 225),
                )
            }
        } else if st.turn_active {
            let who = if let Some(sl) = st.turn_slot {
                format!("席位 {}", (b'A' + (sl % 26)) as char)
            } else if st.turn_team == 1 {
                st.red_name.clone()
            } else if st.turn_team == 2 {
                st.blue_name.clone()
            } else {
                "选手".to_string()
            };
            let act = if st.turn_is_pick { "选图" } else { "禁图" };
            (
                format!("等待 {who} {act}"),
                Color::from_rgba(176, 204, 236, 235),
                Color::from_rgba(14, 22, 36, 205),
            )
        } else if let Some(ref pk) = st.picked_key {
            let p_name = st
                .pool
                .iter()
                .find(|p| &p.chart_key == pk)
                .map(|p| format!("[{}] {}", p.tag, p.title))
                .unwrap_or_default();
            (
                format!("已选定 {p_name}"),
                Color::from_rgba(104, 228, 255, 248),
                Color::from_rgba(14, 34, 52, 215),
            )
        } else {
            (
                "等待开始选图".to_string(),
                Color::from_rgba(156, 176, 204, 225),
                Color::from_rgba(12, 18, 30, 198),
            )
        };
        ui.fill_rect(banner_r, banner_bg);
        ui.fill_rect(Rect::new(banner_r.x, banner_r.y, 0.008, banner_r.h), banner_col);
        ui.text(banner_txt)
            .pos(banner_r.x + 0.026, banner_r.center().y)
            .anchor(0.0, 0.5)
            .no_baseline()
            .max_width(1.78)
            .size(0.36)
            .color(banner_col)
            .draw_using(&BOLD_FONT);

        // Paginated 3x3 Map Pool Grid with Cover Art & Metadata
        let per_page = 9usize;
        let total_pages = st.pool.len().div_ceil(per_page).max(1);
        if self.bp_page >= total_pages {
            self.bp_page = total_pages - 1;
        }
        let start_idx = self.bp_page * per_page;
        let page_slice = &st.pool[start_idx..(start_idx + per_page).min(st.pool.len())];

        let grid_top = banner_r.bottom() + 0.020;
        let foot_h = 0.115;
        let grid_bot = top - foot_h - 0.018;
        let cols = 3usize;
        let rows = 3usize;
        let gap_x = 0.020;
        let gap_y = 0.018;
        let card_w = (1.84 - gap_x * (cols as f32 - 1.0)) / cols as f32;
        let card_h = ((grid_bot - grid_top - gap_y * (rows as f32 - 1.0)) / rows as f32).max(0.14);

        if self
            .bp_selected_key
            .as_ref()
            .is_some_and(|k| !st.pool.iter().any(|p| &p.chart_key == k))
        {
            self.bp_selected_key = None;
        }

        self.bp_card_rects.clear();
        for (i, item) in page_slice.iter().enumerate() {
            let c = i % cols;
            let r = i / cols;
            let cx = -0.92 + c as f32 * (card_w + gap_x);
            let cy = grid_top + r as f32 * (card_h + gap_y);
            let cr = Rect::new(cx, cy, card_w, card_h);
            self.bp_card_rects.push((item.chart_key.clone(), cr));

            let is_sel = self.bp_selected_key.as_deref() == Some(item.chart_key.as_str());
            let is_dim = item.status_code == 1 || item.status_code == 3;
            let (veil_col, rim_col, status_opt) = match item.status_code {
                1 => (
                    Color::from_rgba(18, 10, 14, 214),
                    Color::from_rgba(238, 86, 104, 215),
                    Some((format!("BAN · {}", item.status_by), Color::from_rgba(255, 118, 134, 250))),
                ),
                2 => (
                    Color::from_rgba(10, 26, 38, 162),
                    Color::from_rgba(88, 236, 176, 255),
                    Some((format!("PICK · {}", item.status_by), Color::from_rgba(98, 248, 184, 255))),
                ),
                3 => (
                    Color::from_rgba(8, 12, 18, 214),
                    Color::from_rgba(116, 132, 158, 130),
                    Some(("完赛".to_string(), Color::from_rgba(164, 182, 208, 225))),
                ),
                _ if is_sel => (
                    Color::from_rgba(12, 34, 56, 142),
                    Color::from_rgba(112, 228, 255, 255),
                    Some(("已选".to_string(), Color::from_rgba(128, 236, 255, 255))),
                ),
                _ => (
                    Color::from_rgba(8, 14, 24, 168),
                    Color::from_rgba(78, 192, 255, 118),
                    None,
                ),
            };

            // Full-bleed cover artwork + dark readable veil
            ui.fill_rect(cr, Color::from_rgba(12, 18, 30, 235));
            if let Some(tex) = self.bp_cover_texs.get(&item.chart_key) {
                let tint = if is_dim {
                    Color::from_rgba(145, 145, 155, 255)
                } else {
                    WHITE
                };
                ui.fill_rect(cr, (**tex, cr, ScaleType::CropCenter, tint));
            }
            ui.fill_rect(cr, veil_col);

            // Selection / status border
            ui.fill_rect(Rect::new(cr.x, cr.y, if is_sel { 0.011 } else { 0.006 }, cr.h), rim_col);
            if is_sel || item.status_code == 2 {
                let b = if is_sel { 0.0045 } else { 0.003 };
                ui.fill_rect(Rect::new(cr.x, cr.y, cr.w, b), rim_col);
                ui.fill_rect(Rect::new(cr.x, cr.bottom() - b, cr.w, b), rim_col);
                ui.fill_rect(Rect::new(cr.right() - b, cr.y, b, cr.h), rim_col);
            }

            let tag_col = if item.tag.starts_with("AT") {
                Color::from_rgba(232, 92, 128, 245)
            } else if item.tag.starts_with("IN") {
                Color::from_rgba(228, 126, 62, 245)
            } else if item.tag.starts_with("HD") {
                Color::from_rgba(66, 158, 232, 245)
            } else if item.tag.eq_ignore_ascii_case("TB") {
                Color::from_rgba(218, 168, 42, 252)
            } else {
                Color::from_rgba(72, 188, 146, 245)
            };
            let tag_r = Rect::new(cr.x + 0.020, cr.y + 0.015, 0.090, 0.040);
            ui.fill_rect(tag_r, tag_col);
            ui.text(&item.tag)
                .pos(tag_r.center().x, tag_r.center().y)
                .anchor(0.5, 0.5)
                .no_baseline()
                .size(0.25)
                .color(WHITE)
                .draw_using(&PGR_FONT);

            ui.text(format!("{} ({:.1})", item.level, item.difficulty))
                .pos(tag_r.right() + 0.012, tag_r.center().y)
                .anchor(0.0, 0.5)
                .no_baseline()
                .size(0.24)
                .color(Color::from_rgba(218, 232, 250, if is_dim { 155 } else { 242 }))
                .draw_using(&PGR_FONT);

            if let Some((st_lbl, st_col)) = status_opt {
                ui.text(st_lbl)
                    .pos(cr.right() - 0.016, tag_r.center().y)
                    .anchor(1.0, 0.5)
                    .no_baseline()
                    .max_width(card_w * 0.44)
                    .size(0.23)
                    .color(st_col)
                    .draw_using(&BOLD_FONT);
            }

            ui.text(&item.title)
                .pos(cr.x + 0.020, cr.y + cr.h * 0.48)
                .anchor(0.0, 0.5)
                .no_baseline()
                .max_width(card_w - 0.036)
                .size(0.35)
                .color(if is_dim {
                    Color::from_rgba(168, 178, 196, 200)
                } else {
                    WHITE
                })
                .draw_using(&BOLD_FONT);

            let author_line = if !item.charter.trim().is_empty() {
                format!("{}  /  {}", item.composer, item.charter)
            } else {
                item.composer.clone()
            };
            ui.text(author_line)
                .pos(cr.x + 0.020, cr.y + cr.h * 0.69)
                .anchor(0.0, 0.5)
                .no_baseline()
                .max_width(card_w - 0.036)
                .size(0.22)
                .color(Color::from_rgba(196, 212, 234, if is_dim { 140 } else { 225 }))
                .draw();

            let meta_line = if item.total_notes > 0 || item.track_length > 1.0 {
                let secs = item.track_length.round() as u32;
                let dur = format!("{}:{:02}", secs / 60, secs % 60);
                if item.total_notes > 0 {
                    format!(
                        "{} Notes · {} · {:.1}/{} NPS",
                        item.total_notes, dur, item.avg_nps, item.peak_nps
                    )
                } else {
                    dur
                }
            } else {
                String::new()
            };
            if !meta_line.is_empty() {
                ui.text(meta_line)
                    .pos(cr.x + 0.020, cr.bottom() - 0.022)
                    .anchor(0.0, 0.5)
                    .no_baseline()
                    .max_width(card_w - 0.036)
                    .size(0.21)
                    .color(Color::from_rgba(142, 212, 250, if is_dim { 130 } else { 225 }))
                    .draw_using(&PGR_FONT);
            }
        }

        // Bottom Bar: Pagination (left) + Selected Info / Confirm Button (right)
        let foot_y = top - foot_h + 0.012;
        if total_pages > 1 {
            let prev_r = Rect::new(-0.92, foot_y, 0.16, 0.086);
            let next_r = Rect::new(-0.56, foot_y, 0.16, 0.086);
            self.bp_prev_btn.set(ui, prev_r);
            self.bp_next_btn.set(ui, next_r);
            ui.fill_rect(prev_r, Color::from_rgba(22, 32, 48, 225));
            ui.fill_rect(next_r, Color::from_rgba(22, 32, 48, 225));
            ui.text("上一页")
                .pos(prev_r.center().x, prev_r.center().y)
                .anchor(0.5, 0.5)
                .no_baseline()
                .size(0.29)
                .color(WHITE)
                .draw_using(&BOLD_FONT);
            ui.text(format!("{}/{}", self.bp_page + 1, total_pages))
                .pos(-0.66, prev_r.center().y)
                .anchor(0.5, 0.5)
                .no_baseline()
                .size(0.31)
                .color(Color::from_rgba(182, 206, 236, 240))
                .draw_using(&PGR_FONT);
            ui.text("下一页")
                .pos(next_r.center().x, next_r.center().y)
                .anchor(0.5, 0.5)
                .no_baseline()
                .size(0.29)
                .color(WHITE)
                .draw_using(&BOLD_FONT);
        } else {
            self.bp_prev_btn.set(ui, Rect::default());
            self.bp_next_btn.set(ui, Rect::default());
        }

        let confirm_r = Rect::new(0.18, foot_y, 0.74, 0.086);
        let sel_item = self
            .bp_selected_key
            .as_deref()
            .and_then(|k| st.pool.iter().find(|p| p.chart_key == k));
        let can_submit = my_turn
            && sel_item.is_some_and(|p| p.status_code == 0 && (st.turn_is_pick || !p.tag.eq_ignore_ascii_case("TB")));
        if can_submit {
            let p = sel_item.unwrap();
            self.bp_confirm_rect = confirm_r;
            let (btn_bg, btn_txt) = if st.turn_is_pick {
                (
                    Color::from_rgba(32, 168, 118, 245),
                    format!("确认选图  [{}] {}", p.tag, p.title),
                )
            } else {
                (
                    Color::from_rgba(208, 58, 78, 245),
                    format!("确认禁用  [{}] {}", p.tag, p.title),
                )
            };
            ui.fill_rect(confirm_r, btn_bg);
            ui.text(btn_txt)
                .pos(confirm_r.center().x, confirm_r.center().y)
                .anchor(0.5, 0.5)
                .no_baseline()
                .max_width(confirm_r.w - 0.032)
                .size(0.33)
                .color(WHITE)
                .draw_using(&BOLD_FONT);
        } else {
            self.bp_confirm_rect = Rect::default();
            if my_turn {
                ui.fill_rect(confirm_r, Color::from_rgba(20, 28, 42, 190));
                ui.text(if st.turn_is_pick { "请选择谱面" } else { "请选择禁用谱面" })
                    .pos(confirm_r.center().x, confirm_r.center().y)
                    .anchor(0.5, 0.5)
                    .no_baseline()
                    .size(0.31)
                    .color(Color::from_rgba(148, 168, 196, 215))
                    .draw_using(&BOLD_FONT);
            }
        }
    }

    fn render_buttons(&mut self, ui: &mut Ui, s: &mut SharedState) {
        let t = s.t;

        let pad = 0.04;
        // play button
        let r = Rect::new(0., -0.33, 0.83, 0.45);
        let mat = self.btn_play_3d.now(ui, r, t);
        let top = ui.with_gl(mat, |ui| {
            s.render_fader(ui, |ui| {
                let top = r.bottom() + 0.02;
                let rad = self.btn_play.config.radius;
                self.btn_play.render_shadow(ui, r, t, |ui, path| {
                    ui.fill_path(&path, semi_black(0.4));
                    if let Some(cur) = &self.board_tex {
                        let p = (t - self.board_last_time) / BOARD_TRANSIT_TIME;
                        if p > 1. {
                            self.board_tex_last = None;
                            ui.fill_path(&path, (**cur, r));
                        } else if let Some(last) = &self.board_tex_last {
                            let (cur, last) = if self.board_dir { (last, cur) } else { (cur, last) };
                            let p = 1. - (1. - p).powi(3);
                            let p = if self.board_dir { 1. - p } else { p };
                            clip_rounded_rect(ui, r, rad, |ui| {
                                let mut nr = r;
                                nr.h = r.h * (1. - p);
                                ui.fill_rect(nr, (**last, nr));

                                nr.h = r.h * p;
                                nr.y = r.bottom() - nr.h;
                                ui.fill_rect(nr, (**cur, nr));
                            });
                        } else {
                            ui.fill_path(&path, (**cur, r, ScaleType::CropCenter, semi_white(p)));
                        }
                    }
                    ui.fill_path(&path, (semi_black(0.7), (r.x, r.y), Color::default(), (r.x + 0.6, r.y)));
                    ui.text(tl!("play")).pos(r.x + pad, r.y + pad).draw();
                    let r = Rect::new(r.x + 0.02, r.bottom() - 0.18, 0.17, 0.17);
                    ui.fill_rect(r, (*self.icons.play, r, ScaleType::Fit, semi_white(0.6)));
                });
                top + 0.03
            })
        });

        let text_and_icon = |s: &mut SharedState, ui: &mut Ui, r: Rect, btn: &mut DRectButton, text, icon| {
            let ow = r.w;
            s.render_fader(ui, |ui| {
                btn.render_shadow(ui, r, t, |ui, path| {
                    ui.fill_path(&path, semi_black(0.4));
                    let ir = Rect::new(r.x + 0.02, r.bottom() - 0.08, 0.14, 0.14);
                    ui.text(text).pos(r.x + 0.026, r.y + 0.026).size(0.7 * r.w / ow).draw();
                    ui.fill_rect(
                        {
                            let mut ir = ir;
                            ir.h = ir.h.min(r.bottom() - ir.y);
                            ir
                        },
                        (icon, ir, ScaleType::Fit, semi_white(0.4)),
                    );
                });
            });
        };

        let mat = self.btn_other_3d.now(ui, Rect::new(0., top - 0.4, 0.83, 0.23), t);
        ui.with_gl(mat, |ui| {
            let r = Rect::new(0., top, 0.405, 0.23);
            text_and_icon(s, ui, r, &mut self.btn_respack, tl!("respack"), *self.icons.respack);

            let r = Rect::new(r.right() + 0.02, top, 0.405, 0.23);
            text_and_icon(s, ui, r, &mut self.btn_settings, "设置".into(), *self.icons.settings);
        });
    }
}

impl Page for HomePage {
    fn label(&self) -> Cow<'static, str> {
        "".into()
    }

    fn enter(&mut self, s: &mut SharedState) -> Result<()> {
        prpr::mirror::send_status("");
        if self.need_back {
            self.sf.enter(s.t);
            self.need_back = false;
        }
        Ok(())
    }

    fn touch(&mut self, touch: &Touch, s: &mut SharedState) -> Result<bool> {
        if self.sf.transiting() || self.tournament_load_task.is_some() {
            return Ok(true);
        }
        let t = s.t;
        if prpr::mirror::tablet_tournament_mode() {
            let sync_opt = prpr::tournament::get_client_sync_state();
            let has_pool = sync_opt.as_ref().is_some_and(|st| !st.pool.is_empty());

            // Interactive Ban/Pick touches when Map Pool is active
            if has_pool {
                let st = sync_opt.unwrap();
                if self.bp_prev_btn.touch(touch) && self.bp_page > 0 {
                    self.bp_page -= 1;
                    return Ok(true);
                }
                let total_pages = st.pool.len().div_ceil(9).max(1);
                if self.bp_next_btn.touch(touch) && self.bp_page + 1 < total_pages {
                    self.bp_page += 1;
                    return Ok(true);
                }
                if touch.phase == TouchPhase::Started {
                    if self.bp_confirm_rect.w > 0.0 && self.bp_confirm_rect.contains(touch.position) && st.is_my_turn() {
                        if let Some(key) = self.bp_selected_key.take() {
                            button_hit();
                            prpr::mirror::send_client_bp_select(key, st.turn_is_pick);
                            show_message(if st.turn_is_pick { "已提交选图" } else { "已提交禁用" }).ok();
                        }
                        return Ok(true);
                    }
                    for (key, rect) in &self.bp_card_rects {
                        if rect.contains(touch.position) {
                            button_hit();
                            if let Some(item) = st.pool.iter().find(|p| &p.chart_key == key) {
                                if st.is_my_turn() && !st.turn_is_pick && item.tag.eq_ignore_ascii_case("TB") {
                                    show_message("TB 不可禁用").warn();
                                } else {
                                    self.bp_selected_key = Some(key.clone());
                                }
                            }
                            return Ok(true);
                        }
                    }
                }
            }

            // 9-tap exit gesture + hidden 0.75s long-press on title area for manual IP
            let in_title_zone = if !has_pool {
                (-0.75..=0.75).contains(&touch.position.x) && (-0.25..=0.06).contains(&touch.position.y)
            } else {
                touch.position.x < -0.35 && touch.position.y < -0.36
            };
            let in_exit_zone = !has_pool || in_title_zone;
            match touch.phase {
                TouchPhase::Started => {
                    if in_title_zone {
                        self.tm_title_hold = Some((touch.id, touch.position, t));
                    }
                    if in_exit_zone {
                        if t - self.tournament_last_tap_t > TOURNAMENT_TAP_WINDOW {
                            self.tournament_tap_count = 0;
                        }
                        self.tournament_tap_count += 1;
                        self.tournament_last_tap_t = t;
                        if self.tournament_tap_count >= TOURNAMENT_TAP_COUNT {
                            self.tournament_tap_count = 0;
                            self.tm_title_hold = None;
                            let confirmed = Arc::clone(&self.tournament_exit_confirmed);
                            Dialog::plain("退出赛事模式", "确认退出赛事模式？")
                                .buttons(vec!["取消".to_string(), "确认退出".to_string()])
                                .listener(move |_dialog, id| {
                                    if id == 1 {
                                        confirmed.store(true, Ordering::SeqCst);
                                    }
                                    false
                                })
                                .show();
                        }
                    }
                }
                TouchPhase::Moved => {
                    if let Some((hid, start_pos, _)) = self.tm_title_hold {
                        if hid == touch.id && (touch.position - start_pos).length() > 0.06 {
                            self.tm_title_hold = None;
                        }
                    }
                }
                TouchPhase::Ended | TouchPhase::Cancelled => {
                    if self.tm_title_hold.is_some_and(|(hid, _, _)| hid == touch.id) {
                        self.tm_title_hold = None;
                    }
                }
                _ => {}
            }
            return Ok(true);
        }

        // Normal mode:
        // - Long-press (>= 0.75s) on the left area opens hidden Manual Server IP input
        // - 9 rapid taps on the left area enters Tournament Mode
        match touch.phase {
            TouchPhase::Started if touch.position.x < -0.05 => {
                self.normal_left_hold = Some((touch.id, touch.position, t));
                if t - self.tournament_last_tap_t > TOURNAMENT_TAP_WINDOW {
                    self.tournament_tap_count = 0;
                }
                self.tournament_tap_count += 1;
                self.tournament_last_tap_t = t;
                if self.tournament_tap_count >= TOURNAMENT_TAP_COUNT {
                    self.tournament_tap_count = 0;
                    self.normal_left_hold = None;
                    let saved_ip = prpr::mirror::tablet_tournament_host().unwrap_or_default();
                    prpr::mirror::enter_tablet_tournament_mode(saved_ip);
                    show_message("已进入赛事模式").ok();
                    return Ok(true);
                }
            }
            TouchPhase::Moved => {
                if let Some((hid, start_pos, _)) = self.normal_left_hold {
                    if hid == touch.id && (touch.position - start_pos).length() > 0.06 {
                        self.normal_left_hold = None;
                    }
                }
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                if self.normal_left_hold.is_some_and(|(hid, _, _)| hid == touch.id) {
                    self.normal_left_hold = None;
                }
            }
            _ => {}
        }

        self.btn_play_3d.touch(touch, t);
        if self.btn_play.touch(touch, t) {
            button_hit_large();
            self.next_page = Some(NextPage::Overlay(Box::new(LibraryPage::new(Arc::clone(&self.icons), s.icons.clone())?)));
            return Ok(true);
        }
        if self.btn_respack.touch(touch, t) {
            button_hit_large();
            self.next_page = Some(NextPage::Overlay(Box::new(ResPackPage::new(Arc::clone(&self.icons))?)));
            return Ok(true);
        }
        if self.btn_settings.touch(touch, t) {
            button_hit_large();
            self.next_page = Some(NextPage::Overlay(Box::new(SettingsPage::new(self.icons.icon.clone(), self.icons.lang.clone()))));
            return Ok(true);
        }
        Ok(false)
    }

    fn update(&mut self, s: &mut SharedState) -> Result<()> {
        let t = s.t;
        if self.tournament_exit_confirmed.swap(false, Ordering::SeqCst) {
            prpr::mirror::exit_tablet_tournament_mode();
            show_message("已退出赛事模式").ok();
        }
        if prpr::mirror::tablet_tournament_mode() {
            if let Some((_, _, start_t)) = self.tm_title_hold {
                if t - start_t >= 0.75 {
                    self.tm_title_hold = None;
                    self.tournament_tap_count = 0;
                    let def_ip = prpr::mirror::tablet_tournament_host().unwrap_or_default();
                    request_input(
                        "tournament_ip",
                        InputBox::new()
                            .title("赛事主机 IP")
                            .prompt("留空自动发现")
                            .default_text(&def_ip),
                    );
                }
            }
        } else if let Some((_, _, start_t)) = self.normal_left_hold {
            if t - start_t >= 0.75 {
                self.normal_left_hold = None;
                self.tournament_tap_count = 0;
                let cur = prpr::mirror::get_normal_manual_host().unwrap_or_default();
                request_input(
                    "normal_manual_ip",
                    InputBox::new()
                        .title("主机 IP")
                        .prompt("留空自动发现")
                        .default_text(&cur),
                );
            }
        }
        if let Some((id, text)) = take_input() {
            if id == "tournament_ip" {
                let ip = text.trim().to_string();
                if let Ok(root) = dir::root() {
                    let save_p = std::path::Path::new(&root).join("tournament_manual_ip.txt");
                    if ip.is_empty() {
                        let _ = std::fs::remove_file(&save_p);
                    } else {
                        let _ = std::fs::write(&save_p, &ip);
                    }
                }
                prpr::mirror::enter_tablet_tournament_mode(ip.clone());
                if ip.is_empty() {
                    show_message("已恢复自动发现").ok();
                } else {
                    show_message(format!("主机 IP: {ip}")).ok();
                }
            } else if id == "normal_manual_ip" {
                let ip = text.trim().to_string();
                if let Ok(root) = dir::root() {
                    let save_p = std::path::Path::new(&root).join("normal_manual_ip.txt");
                    if ip.is_empty() {
                        let _ = std::fs::remove_file(&save_p);
                    } else {
                        let _ = std::fs::write(&save_p, &ip);
                    }
                }
                if ip.is_empty() {
                    prpr::mirror::set_normal_manual_host(None);
                    show_message("已恢复自动发现").ok();
                } else {
                    prpr::mirror::set_normal_manual_host(Some(ip.clone()));
                    show_message(format!("主机 IP: {ip}")).ok();
                }
            } else {
                return_input(id, text);
            }
        }

        if prpr::mirror::tablet_tournament_mode() {
            if self.tournament_load_task.is_none() {
                if let Some((chart_dir, info)) = prpr::mirror::take_tablet_tournament_launch() {
                    let mut config = get_data().config.clone();
                    config.judge_mode = prpr::mirror::tablet_tournament_judge_mode();
                    match fs::fs_from_file(&chart_dir) {
                        Ok(chart_fs) => {
                            self.tournament_load_task = Some(Box::pin(LoadingScene::new(
                                GameMode::Normal,
                                info,
                                config,
                                chart_fs,
                                None,
                                None,
                                None,
                                None,
                                None,
                            )));
                        }
                        Err(err) => {
                            show_error(err.context("加载赛事谱面失败"));
                        }
                    }
                }
            }
            if let Some(task) = &mut self.tournament_load_task {
                if let Some(res) = poll_future(task.as_mut()) {
                    self.tournament_load_task = None;
                    match res {
                        Ok(scene) => {
                            self.need_back = true;
                            self.sf.goto(t, scene);
                        }
                        Err(err) => {
                            show_error(err.context("初始化赛事谱面失败"));
                        }
                    }
                }
            }
            return Ok(());
        }

        if let Some(task) = &mut self.board_task {
            if let Some(res) = task.take() {
                match res {
                    Err(err) => warn!("failed to load illustration for board: {err:?}"),
                    Ok(image) => {
                        if let Some(image) = image {
                            let tex: SafeTexture = image.into();
                            self.board_tex_last = self.board_tex.replace(tex);
                            self.board_dir = random();
                        }
                    }
                }
                self.board_last_time = t;
                self.board_task = None;
            }
        } else if t - self.board_last_time > BOARD_SWITCH_TIME {
            let charts = &get_data().charts;
            let last_index = self.board_last.as_ref().and_then(|path| charts.iter().position(|it| &it.local_path == path));
            if charts.is_empty() || (charts.len() == 1 && last_index.is_some()) {
                self.board_last_time = t;
            } else {
                let mut index = thread_rng().gen_range(0..(charts.len() - last_index.is_some() as usize));
                if last_index.is_some_and(|it| it <= index) {
                    index += 1;
                }
                let path = charts[index].local_path.clone();
                let dir = dir::charts()?;
                self.board_last = Some(path.clone());
                self.board_task = Some(Task::new(async move {
                    let path = format!("{dir}/{path}");
                    let info: ChartInfo = serde_yaml::from_str(&tokio::fs::read_to_string(format!("{path}/info.yml")).await?)?;
                    let path = format!("{path}/{}", info.illustration);
                    Ok(Some(image::load_from_memory(&tokio::fs::read(path).await?)?))
                }));
            }
        }
        Ok(())
    }

    fn render(&mut self, ui: &mut Ui, s: &mut SharedState) -> Result<()> {
        let t = s.t;
        if prpr::mirror::tablet_tournament_mode() {
            self.render_tournament_ready(ui, s);
            if self.tournament_load_task.is_some() {
                ui.full_loading("正在加载赛事谱面...", t);
            }
        } else {
            self.render_hero(ui, s);
            self.render_buttons(ui, s);
        }
        self.sf.render(ui, t);
        Ok(())
    }

    fn next_page(&mut self) -> NextPage {
        self.next_page.take().unwrap_or_default()
    }

    fn next_scene(&mut self, s: &mut SharedState) -> NextScene {
        self.sf.next_scene(s.t).unwrap_or_default()
    }
}
