//! Phira Live Dashboard (PLD):
//! - Freely resizable single-window broadcast director console replacing the 3 oversized fixed windows
//! - Self-drawn custom dark-glass titlebar compatible with Windows 11 DWM rounded corners, drop shadow,
//!   Aero Snap, and global minimize/maximize/restore animations
//! - Live aspect-locked 3072x2160 Spout2 broadcast monitor + interactive multi-mode control dock

use crate::{
    companion_ui::{build_window_backdrop, shared_artwork_version},
    core::{BOLD_FONT, PGR_FONT},
    ext::ScaleType,
    mirror::{
        copy_text_to_clipboard, cycle_hub_client_slot, cycle_hub_client_team, get_active_hub_slot,
        get_connected_peer, get_host_audio_prefs, get_host_tournament_chart_name, get_local_lan_ip,
        get_peer_status, get_peer_status_tag, get_valid_lan_ips, host_audio_offload,
        host_shader_enabled, host_tournament_abort_match, host_tournament_dispatch_pool_key,
        host_tournament_import_pool_zips, host_tournament_is_paused, host_tournament_judge_mode,
        host_tournament_mode, host_tournament_remake_round, host_tournament_select_chart_from_zip,
        host_tournament_start_all, host_tournament_toggle_pause, hub_broadcast_tournament_sync,
        is_in_game_scene, list_hub_clients, list_output_audio_devices, push_director_toast,
        read_text_from_clipboard, request_open_offline_render, resolve_tournament_view_slots,
        reset_tournament_total_scores, set_active_hub_slot, set_host_audio_prefs,
        set_host_tournament_judge_mode, set_host_tournament_mode, set_hub_client_name,
        toggle_host_audio_offload, toggle_host_shader_enabled, ToastKind,
    },
    scene::DIALOG,
    spout_out::{
        get_spout_fps, get_status_label, is_spout_ready, COMP_H, COMP_W, PLM_W, PLT_H, PL_W,
    },
    tournament::{
        adjust_series_wins, assign_bp_turn, clear_bp_turn, clear_pool, get_dual_slots,
        get_match_summary, list_pool, remove_pool_item, reset_pool_statuses, reset_series_scores,
        set_dual_slots, set_pool_item_status_manual, set_pool_item_tag, set_team_names,
        set_tournament_format, set_view_mode, start_standard_bp, team_label,
        toggle_auto_dispatch_pick, PoolItemStatus, TournamentFormat, TournamentViewMode,
    },
    ui::{TextPainter, Ui},
};
use macroquad::prelude::*;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Instant,
};

const TITLEBAR_H: f32 = 44.0;
const CAPTION_BTN_W: f32 = 46.0;
const CAPTION_TOTAL_W: f32 = CAPTION_BTN_W * 3.0; // 138px

#[derive(Clone, Copy, PartialEq, Eq)]
enum NormalDockTab {
    Control,
    Queue,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TournamentDockTab {
    Roster,
    MatchView,
    PoolBp,
}

#[derive(Clone)]
enum PldEditTarget {
    PlayerName { client_id: String, seat: char },
    TeamName { team: u8 },
    PoolTag { chart_key: String },
}

struct PldEditModal {
    title: String,
    value: String,
    max_chars: usize,
    target: PldEditTarget,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum QueueInputFocus {
    None,
    Tag,
    Title,
}

pub struct PhiraLiveDashboard {
    icon_tex: Option<Texture2D>,
    bg_tex: Option<Texture2D>,
    bg_ver: u64,
    show_guides: bool,
    lan_ip: String,
    valid_ips: Vec<(String, String)>,
    last_ip_refresh: Instant,
    audio_devices: Vec<String>,
    picking_chart: Arc<AtomicBool>,
    importing_pool: Arc<AtomicBool>,
    normal_tab: NormalDockTab,
    tournament_tab: TournamentDockTab,
    roster_scroll: usize,
    pool_scroll: usize,
    edit_modal: Option<PldEditModal>,
    queue_input_tag: String,
    queue_input_title: String,
    queue_focus: QueueInputFocus,
    queue_scroll: usize,
    saved_music_vol: f32,
    saved_sfx_vol: f32,
    toasts: Vec<(String, ToastKind, Instant)>,
}

impl Default for PhiraLiveDashboard {
    fn default() -> Self {
        Self::new()
    }
}

impl PhiraLiveDashboard {
    pub fn new() -> Self {
        let icon_tex = crate::embedded_assets::read_asset("icon.png")
            .and_then(|b| image::load_from_memory(&b).ok())
            .map(|img| {
            let rgba = img.to_rgba8();
            let tex = Texture2D::from_rgba8(rgba.width() as u16, rgba.height() as u16, rgba.as_raw());
            tex.set_filter(FilterMode::Linear);
            tex
        });

        #[cfg(not(any(target_os = "android", target_env = "ohos", target_arch = "wasm32")))]
        let audio_devices = list_output_audio_devices();
        #[cfg(any(target_os = "android", target_env = "ohos", target_arch = "wasm32"))]
        let audio_devices = Vec::new();

        Self {
            icon_tex,
            bg_tex: None,
            bg_ver: u64::MAX,
            show_guides: false,
            lan_ip: get_local_lan_ip(),
            valid_ips: get_valid_lan_ips(),
            last_ip_refresh: Instant::now(),
            audio_devices,
            picking_chart: Arc::new(AtomicBool::new(false)),
            importing_pool: Arc::new(AtomicBool::new(false)),
            normal_tab: NormalDockTab::Control,
            tournament_tab: TournamentDockTab::Roster,
            roster_scroll: 0,
            pool_scroll: 0,
            edit_modal: None,
            queue_input_tag: String::new(),
            queue_input_title: String::new(),
            queue_focus: QueueInputFocus::None,
            queue_scroll: 0,
            saved_music_vol: 1.0,
            saved_sfx_vol: 1.0,
            toasts: Vec::new(),
        }
    }

    fn poll_edit_modal_input(&mut self) {
        let Some(modal) = self.edit_modal.as_mut() else {
            return;
        };
        let ctrl = is_key_down(KeyCode::LeftControl) || is_key_down(KeyCode::RightControl);
        if is_key_pressed(KeyCode::Escape) {
            self.edit_modal = None;
            while get_char_pressed().is_some() {}
            return;
        }
        if is_key_pressed(KeyCode::Enter) || is_key_pressed(KeyCode::KpEnter) {
            self.commit_edit_modal();
            while get_char_pressed().is_some() {}
            return;
        }
        if ctrl && is_key_pressed(KeyCode::V) {
            if let Some(clip) = read_text_from_clipboard() {
                for ch in clip.chars().filter(|c| !c.is_control()) {
                    if modal.value.chars().count() < modal.max_chars {
                        modal.value.push(ch);
                    }
                }
            }
            while get_char_pressed().is_some() {}
            return;
        }
        if ctrl && is_key_pressed(KeyCode::U) {
            modal.value.clear();
            while get_char_pressed().is_some() {}
            return;
        }
        if is_key_pressed(KeyCode::Backspace) {
            modal.value.pop();
        }
        while let Some(ch) = get_char_pressed() {
            if ch.is_control() {
                continue;
            }
            if modal.value.chars().count() < modal.max_chars {
                modal.value.push(ch);
            }
        }
    }

    fn commit_edit_modal(&mut self) {
        let Some(modal) = self.edit_modal.take() else {
            return;
        };
        let val = modal.value.trim().to_string();
        match modal.target {
            PldEditTarget::PlayerName { client_id, seat } => {
                set_hub_client_name(&client_id, val.clone());
                if val.is_empty() {
                    push_director_toast(format!("已清除席位 {seat} 选手名绑定"), ToastKind::Info);
                } else {
                    push_director_toast(format!("已绑定席位 {seat}: {val}"), ToastKind::Ok);
                }
            }
            PldEditTarget::TeamName { team } => {
                if team == 1 {
                    set_team_names(Some(val.clone()), None);
                } else {
                    set_team_names(None, Some(val.clone()));
                }
                hub_broadcast_tournament_sync();
                push_director_toast("已更新阵营名称", ToastKind::Ok);
            }
            PldEditTarget::PoolTag { chart_key } => {
                if set_pool_item_tag(&chart_key, val.clone()) {
                    hub_broadcast_tournament_sync();
                    push_director_toast(format!("已更新图池标签: {}", val.to_ascii_uppercase()), ToastKind::Ok);
                }
            }
        }
    }

    fn poll_queue_text_input(&mut self) {
        if self.edit_modal.is_some() {
            return;
        }
        if self.queue_focus == QueueInputFocus::None {
            // Drain stray character events so switching focus later doesn't dump stale chars
            while get_char_pressed().is_some() {}
            return;
        }
        let ctrl = is_key_down(KeyCode::LeftControl) || is_key_down(KeyCode::RightControl);
        if is_key_pressed(KeyCode::Escape) {
            self.queue_focus = QueueInputFocus::None;
            while get_char_pressed().is_some() {}
            return;
        }
        if is_key_pressed(KeyCode::Tab) {
            self.queue_focus = match self.queue_focus {
                QueueInputFocus::Tag => QueueInputFocus::Title,
                QueueInputFocus::Title => QueueInputFocus::Tag,
                QueueInputFocus::None => QueueInputFocus::None,
            };
            while get_char_pressed().is_some() {}
            return;
        }
        if is_key_pressed(KeyCode::Enter) || is_key_pressed(KeyCode::KpEnter) {
            self.submit_queue_input();
            while get_char_pressed().is_some() {}
            return;
        }
        if ctrl && is_key_pressed(KeyCode::V) {
            if let Some(clip) = read_text_from_clipboard() {
                let clean: String = clip
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(80)
                    .collect();
                match self.queue_focus {
                    QueueInputFocus::Tag => {
                        if self.queue_input_tag.chars().count() < 16 {
                            self.queue_input_tag.push_str(&clean);
                        }
                    }
                    QueueInputFocus::Title => {
                        if self.queue_input_title.chars().count() < 80 {
                            self.queue_input_title.push_str(&clean);
                        }
                    }
                    QueueInputFocus::None => {}
                }
            }
            while get_char_pressed().is_some() {}
            return;
        }
        if is_key_pressed(KeyCode::Backspace) {
            match self.queue_focus {
                QueueInputFocus::Tag => {
                    self.queue_input_tag.pop();
                }
                QueueInputFocus::Title => {
                    self.queue_input_title.pop();
                }
                QueueInputFocus::None => {}
            }
        }
        while let Some(ch) = get_char_pressed() {
            if ch.is_control() {
                continue;
            }
            match self.queue_focus {
                QueueInputFocus::Tag => {
                    if self.queue_input_tag.chars().count() < 16 {
                        self.queue_input_tag.push(ch);
                    }
                }
                QueueInputFocus::Title => {
                    if self.queue_input_title.chars().count() < 80 {
                        self.queue_input_title.push(ch);
                    }
                }
                QueueInputFocus::None => {}
            }
        }
    }

    fn submit_queue_input(&mut self) {
        let title = self.queue_input_title.trim().to_string();
        let raw_tag = self.queue_input_tag.trim().to_string();
        if title.is_empty() && raw_tag.is_empty() {
            push_director_toast("请输入曲名或谱面 ID", ToastKind::Warn);
            return;
        }
        let tag = if raw_tag.is_empty() {
            String::new()
        } else if raw_tag.starts_with('#') {
            raw_tag
        } else {
            format!("#{raw_tag}")
        };
        let final_title = if title.is_empty() {
            "未命名曲目".to_string()
        } else {
            title
        };
        crate::meta_window::push_queue_item(tag.clone(), final_title.clone());
        push_director_toast(
            if tag.is_empty() {
                format!("已加入排队: {final_title}")
            } else {
                format!("已加入排队: {tag} {final_title}")
            },
            ToastKind::Ok,
        );
        self.queue_input_tag.clear();
        self.queue_input_title.clear();
    }

    fn enqueue_current_chart(&self) {
        if let Some((cid_opt, cname, _lvl, _diff)) = crate::track_window::current_chart_brief() {
            let tag = cid_opt.map(|id| format!("#{id}")).unwrap_or_default();
            crate::meta_window::push_queue_item(tag.clone(), cname.clone());
            push_director_toast(format!("已将当前演奏曲目加入排队: {cname}"), ToastKind::Ok);
            return;
        }
        if let Some(st) = get_peer_status().filter(|s| !s.trim().is_empty()) {
            let clean = st.trim_start_matches("当前选择").trim();
            let title = if clean.is_empty() { st } else { clean.to_string() };
            let tag = get_peer_status_tag().unwrap_or_default();
            crate::meta_window::push_queue_item(tag, title.clone());
            push_director_toast(format!("已将当前选定曲目加入排队: {title}"), ToastKind::Ok);
            return;
        }
        push_director_toast("当前没有正在演奏或选定的曲目", ToastKind::Warn);
    }

    fn sync_backdrop(&mut self) {
        let cur_ver = shared_artwork_version();
        if self.bg_ver == cur_ver && self.bg_tex.is_some() {
            return;
        }
        let (ver, bgra, _) = build_window_backdrop(320, 200, 0);
        let mut rgba = vec![0u8; bgra.len()];
        for (dst, src) in rgba.chunks_exact_mut(4).zip(bgra.chunks_exact(4)) {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = 255;
        }
        if let Some(old) = self.bg_tex.take() {
            crate::ext::queue_texture_deletion(old);
        }
        let tex = Texture2D::from_rgba8(320, 200, &rgba);
        tex.set_filter(FilterMode::Linear);
        self.bg_tex = Some(tex);
        self.bg_ver = ver;
    }

    fn cycle_audio_device(&mut self, delta: isize) {
        let total = self.audio_devices.len() + 1;
        let cur = get_host_audio_prefs()
            .output_device
            .and_then(|name| self.audio_devices.iter().position(|d| d == &name).map(|i| i + 1))
            .unwrap_or(0);
        let next = (cur as isize + delta).rem_euclid(total as isize) as usize;
        let next_name = if next == 0 {
            None
        } else {
            self.audio_devices.get(next - 1).cloned()
        };
        set_host_audio_prefs(|p| p.output_device = next_name);
    }

    /// Renders ONLY the custom DWM titlebar overlay on top of full-window scenes (e.g. OfflineRenderSetupScene).
    pub fn render_titlebar_overlay(&mut self, painter: &mut TextPainter, fps: u32) {
        let win_w = screen_width().max(1.0);
        let win_h = screen_height().max(1.0);
        let dpi = unsafe { get_internal_gl() }
            .quad_context
            .dpi_scale()
            .clamp(1.0, 3.0);

        #[cfg(target_os = "windows")]
        miniquad::native::windows::set_custom_titlebar_metrics(
            (TITLEBAR_H * dpi).round() as i32,
            (CAPTION_TOTAL_W * dpi).round() as i32,
        );

        let lw = win_w / dpi;
        let (mx_p, my_p) = mouse_position();
        let (mx, my) = (mx_p / dpi, my_p / dpi);
        let clicked = is_mouse_button_pressed(MouseButton::Left);

        let mut ui = Ui::new(painter, Some((0, 0, win_w.round() as i32, win_h.round() as i32)));
        set_camera(&ui.camera());
        let ctx = LayoutCtx {
            win_w,
            top: win_h / win_w,
            dpi,
            lw,
            mx,
            my,
            clicked,
        };
        self.draw_titlebar(&mut ui, &ctx, fps);
        let mut gl = unsafe { get_internal_gl() };
        gl.flush();
    }

    pub fn render(&mut self, painter: &mut TextPainter, comp_tex: Texture2D, fps: u32) {
        self.sync_backdrop();
        if self.last_ip_refresh.elapsed().as_secs() >= 5 {
            self.last_ip_refresh = Instant::now();
            self.lan_ip = get_local_lan_ip();
            if host_tournament_mode() {
                self.valid_ips = get_valid_lan_ips();
            }
        }

        let win_w = screen_width().max(1.0);
        let win_h = screen_height().max(1.0);
        let dpi = unsafe { get_internal_gl() }
            .quad_context
            .dpi_scale()
            .clamp(1.0, 3.0);

        #[cfg(target_os = "windows")]
        miniquad::native::windows::set_custom_titlebar_metrics(
            (TITLEBAR_H * dpi).round() as i32,
            (CAPTION_TOTAL_W * dpi).round() as i32,
        );

        let lw = win_w / dpi;
        let lh = win_h / dpi;
        let (mx_p, my_p) = mouse_position();
        let (mx, my) = (mx_p / dpi, my_p / dpi);
        self.poll_edit_modal_input();
        let dialog_open = DIALOG.with(|d| d.borrow().is_some()) || self.edit_modal.is_some();
        let clicked = is_mouse_button_pressed(MouseButton::Left);

        set_default_camera();
        clear_background(Color::from_rgba(8, 11, 18, 255));

        let mut ui = Ui::new(painter, Some((0, 0, win_w.round() as i32, win_h.round() as i32)));
        set_camera(&ui.camera());

        let ctx = LayoutCtx {
            win_w,
            top: win_h / win_w,
            dpi,
            lw,
            mx,
            my,
            clicked: clicked && !dialog_open,
        };

        // 1. Ambient Frosted Chart Artwork Backdrop
        let full_r = ctx.rect(0.0, 0.0, lw, lh);
        if let Some(bg) = self.bg_tex {
            ui.fill_rect(full_r, (bg, full_r, ScaleType::CropCenter, WHITE));
            ui.fill_rect(full_r, Color::from_rgba(8, 12, 20, 214));
        } else {
            ui.fill_rect(full_r, Color::from_rgba(10, 14, 22, 255));
        }

        // 2. Custom Titlebar (always responds to caption buttons even if a dialog is open)
        let tb_ctx = LayoutCtx {
            clicked,
            ..ctx
        };
        self.draw_titlebar(&mut ui, &tb_ctx, fps);

        // 3. Responsive Split Workspace: Left Broadcast Stage + Right Director Dock
        let dock_w = (lw * 0.28).clamp(336.0, 388.0);
        let pad = 14.0;
        let body_y = TITLEBAR_H + 10.0;
        let body_h = (lh - body_y - pad).max(160.0);
        let dock_x = (lw - dock_w - pad).max(300.0);
        let stage_x = pad;
        let stage_w = (dock_x - stage_x - 12.0).max(240.0);

        self.draw_broadcast_stage(&mut ui, &ctx, comp_tex, stage_x, body_y, stage_w, body_h);
        self.draw_director_dock(&mut ui, &ctx, dock_x, body_y, dock_w, body_h);

        // Subtle outer 1px window glass rim
        let p1 = 1.0;
        let rim = Color::from_rgba(255, 255, 255, 22);
        ui.fill_rect(ctx.rect(0.0, 0.0, lw, p1), rim);
        ui.fill_rect(ctx.rect(0.0, lh - p1, lw, p1), rim);
        ui.fill_rect(ctx.rect(0.0, 0.0, p1, lh), rim);
        ui.fill_rect(ctx.rect(lw - p1, 0.0, p1, lh), rim);

        // 4. PLD-local Edit Modal (never rendered into Spout2 OBS canvas)
        if self.edit_modal.is_some() {
            let m_ctx = LayoutCtx {
                clicked,
                ..ctx
            };
            ui.fill_rect(m_ctx.rect(0.0, TITLEBAR_H, lw, (lh - TITLEBAR_H).max(1.0)), Color::from_rgba(4, 7, 14, 178));
            let mw = 360.0f32.min(lw - 32.0);
            let mh = 148.0f32;
            let mx0 = (lw - mw) * 0.5;
            let my0 = (lh - mh) * 0.5;
            m_ctx.draw_card(&mut ui, mx0, my0, mw, mh, Color::from_rgba(10, 16, 28, 246), Color::from_rgba(92, 212, 255, 168));
            ui.fill_rect(m_ctx.rect(mx0, my0, mw, 3.0), Color::from_rgba(78, 214, 255, 245));

            let (title_txt, cur_val) = {
                let m = self.edit_modal.as_ref().unwrap();
                (m.title.clone(), m.value.clone())
            };
            ui.text(&title_txt)
                .pos(m_ctx.ux(mx0 + 16.0), m_ctx.uy(my0 + 24.0))
                .anchor(0.0, 0.5)
                .no_baseline()
                .size(m_ctx.tsz(13.5))
                .color(WHITE)
                .draw_using(&BOLD_FONT);

            let ib_x = mx0 + 16.0;
            let ib_y = my0 + 46.0;
            let ib_w = mw - 32.0;
            let ib_h = 34.0;
            m_ctx.draw_card(&mut ui, ib_x, ib_y, ib_w, ib_h, Color::from_rgba(6, 10, 18, 235), Color::from_rgba(98, 214, 255, 195));
            let blink = ((get_time() * 2.2) as i64) % 2 == 0;
            let disp = if blink { format!("{cur_val}|") } else { cur_val };
            ui.text(disp)
                .pos(m_ctx.ux(ib_x + 10.0), m_ctx.uy(ib_y + ib_h * 0.5))
                .anchor(0.0, 0.5)
                .no_baseline()
                .max_width(m_ctx.us(ib_w - 20.0))
                .size(m_ctx.tsz(13.0))
                .color(WHITE)
                .draw();

            let by = my0 + mh - 42.0;
            let bw = (ib_w - 16.0) / 3.0;
            if m_ctx.draw_button(&mut ui, ib_x, by, bw, 28.0, "清空", false, false, 12.0) {
                if let Some(m) = self.edit_modal.as_mut() {
                    m.value.clear();
                }
            }
            if m_ctx.draw_button(&mut ui, ib_x + bw + 8.0, by, bw, 28.0, "取消", false, false, 12.0) {
                self.edit_modal = None;
            }
            if m_ctx.draw_button(&mut ui, ib_x + (bw + 8.0) * 2.0, by, bw, 28.0, "保存", false, true, 12.0) {
                self.commit_edit_modal();
            }
        }

        // 5. Compact Bottom-Left Director Toasts & Modal Error Dialogs (NEVER leaked to OBS!)
        for (msg, kind) in crate::mirror::drain_director_toasts() {
            self.toasts.push((msg, kind, Instant::now()));
            if self.toasts.len() > 6 {
                self.toasts.remove(0);
            }
        }
        self.toasts
            .retain(|(_, _, created)| created.elapsed().as_secs_f32() < 3.0);
        if !self.toasts.is_empty() {
            let max_w = (lw * 0.44).clamp(220.0, 440.0);
            let toast_h = 28.0;
            let gap = 6.0;
            let base_x = 14.0;
            let mut cur_y = lh - 14.0 - toast_h;
            for (msg, kind, created) in self.toasts.iter().rev().take(4) {
                let age = created.elapsed().as_secs_f32();
                let alpha = if age < 0.14 {
                    age / 0.14
                } else if age > 2.55 {
                    ((3.0 - age) / 0.45).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let (ar, ag, ab) = match kind {
                    ToastKind::Ok => (74, 222, 128),
                    ToastKind::Warn => (251, 191, 36),
                    ToastKind::Info => (86, 204, 255),
                };
                let measured = ui.text(msg).size(ctx.tsz(12.0)).measure_using(&BOLD_FONT);
                let text_lw = (measured.w * ctx.win_w * 0.5) / ctx.dpi;
                let w = (text_lw + 26.0).clamp(120.0, max_w);
                let bg_a = (224.0 * alpha).round() as u8;
                let rim_a = (78.0 * alpha).round() as u8;
                let bar_a = (245.0 * alpha).round() as u8;
                let txt_a = (248.0 * alpha).round() as u8;
                ui.fill_rect(ctx.rect(base_x, cur_y, w, toast_h), Color::from_rgba(10, 15, 25, bg_a));
                ctx.stroke_box(&mut ui, base_x, cur_y, w, toast_h, 1.0, Color::from_rgba(ar, ag, ab, rim_a));
                ui.fill_rect(ctx.rect(base_x, cur_y, 3.0, toast_h), Color::from_rgba(ar, ag, ab, bar_a));
                let cy = cur_y + toast_h * 0.5;
                ui.text(msg)
                    .pos(ctx.ux(base_x + 11.0), ctx.uy(cy))
                    .anchor(0.0, 0.5)
                    .no_baseline()
                    .max_width(ctx.us((w - 18.0).max(40.0)))
                    .size(ctx.tsz(12.0))
                    .color(Color::from_rgba(236, 244, 254, txt_a))
                    .draw_using(&BOLD_FONT);
                cur_y -= toast_h + gap;
            }
        }
        DIALOG.with(|it| {
            if let Some(dialog) = it.borrow_mut().as_mut() {
                dialog.render(&mut ui, get_time() as f32);
            }
        });

        let mut gl = unsafe { get_internal_gl() };
        gl.flush();
    }

    fn draw_titlebar(&mut self, ui: &mut Ui, ctx: &LayoutCtx, fps: u32) {
        ui.fill_rect(
            ctx.rect(0.0, 0.0, ctx.lw, TITLEBAR_H),
            Color::from_rgba(6, 9, 16, 208),
        );
        ui.fill_rect(
            ctx.rect(0.0, TITLEBAR_H - 1.0, ctx.lw, 1.0),
            Color::from_rgba(255, 255, 255, 24),
        );

        let cy = TITLEBAR_H * 0.5;
        let mut x = 16.0;

        if let Some(icon) = self.icon_tex {
            let ir = ctx.rect(x, cy - 11.0, 22.0, 22.0);
            ui.fill_rect(ir, (icon, ir, ScaleType::Fit, WHITE));
            x += 30.0;
        }

        // Phigros slanted `/` cyan accent + Bold title
        ctx.draw_slanted_bar(ui, x, cy - 9.0, cy + 9.0, 3.6, 5.0, Color::from_rgba(72, 210, 255, 245));
        x += 15.0;

        let tr = ui
            .text("Phira Live Dashboard")
            .pos(ctx.ux(x), ctx.uy(cy))
            .anchor(0.0, 0.5)
            .no_baseline()
            .size(ctx.tsz(16.5))
            .color(Color::from_rgba(246, 250, 255, 255))
            .draw_using(&BOLD_FONT);
        x = ctx.inv_ux(tr.right()) + 10.0;

        // Compact `PLD` micro-badge
        let pld_w = 46.0;
        ctx.draw_card(ui, x, cy - 11.0, pld_w, 22.0, Color::from_rgba(64, 196, 255, 26), Color::from_rgba(96, 212, 255, 72));
        ui.text("PLD")
            .pos(ctx.ux(x + pld_w * 0.5), ctx.uy(cy))
            .anchor(0.5, 0.5)
            .no_baseline()
            .size(ctx.tsz(12.5))
            .color(Color::from_rgba(136, 220, 255, 245))
            .draw_using(&PGR_FONT);
        x += pld_w + 14.0;

        // Spout2 Live Telemetry Pill
        let max_pill_right = ctx.lw - CAPTION_TOTAL_W - 16.0;
        if x + 180.0 < max_pill_right {
            let ready = is_spout_ready();
            let spout_fps = get_spout_fps();
            let status_txt = format!(
                "SPOUT2 · {}  |  {} FPS (UI {} FPS)",
                get_status_label(),
                spout_fps,
                fps
            );
            let measured = ui
                .text(&status_txt)
                .size(ctx.tsz(13.0))
                .measure_using(&PGR_FONT);
            let txt_lw = (measured.w * ctx.win_w * 0.5) / ctx.dpi;
            let pill_w = (txt_lw + 32.0).min(max_pill_right - x);
            ctx.draw_card(
                ui,
                x,
                cy - 12.0,
                pill_w,
                24.0,
                Color::from_rgba(10, 16, 26, 185),
                Color::from_rgba(255, 255, 255, 24),
            );
            let dot_col = if ready {
                Color::from_rgba(82, 236, 154, 248)
            } else {
                Color::from_rgba(255, 206, 92, 240)
            };
            ui.fill_circle(ctx.ux(x + 12.0), ctx.uy(cy), ctx.us(3.4), dot_col);
            ui.text(status_txt)
                .pos(ctx.ux(x + 21.0), ctx.uy(cy))
                .anchor(0.0, 0.5)
                .no_baseline()
                .max_width(ctx.us((pill_w - 28.0).max(20.0)))
                .size(ctx.tsz(13.0))
                .color(Color::from_rgba(216, 230, 248, 240))
                .draw_using(&PGR_FONT);
        }

        // Right Custom Windows 11 Caption Buttons: Minimize `─`, Maximize/Restore `□`, Close `×`
        let bx_min = ctx.lw - CAPTION_TOTAL_W;
        let bx_max = bx_min + CAPTION_BTN_W;
        let bx_cls = bx_max + CAPTION_BTN_W;

        let hov_min = ctx.hovered(bx_min, 0.0, CAPTION_BTN_W, TITLEBAR_H);
        let hov_max = ctx.hovered(bx_max, 0.0, CAPTION_BTN_W, TITLEBAR_H);
        let hov_cls = ctx.hovered(bx_cls, 0.0, CAPTION_BTN_W, TITLEBAR_H);

        if hov_min {
            ui.fill_rect(
                ctx.rect(bx_min, 0.0, CAPTION_BTN_W, TITLEBAR_H - 1.0),
                Color::from_rgba(255, 255, 255, 24),
            );
            if ctx.clicked {
                #[cfg(target_os = "windows")]
                miniquad::native::windows::window_minimize();
            }
        }
        if hov_max {
            ui.fill_rect(
                ctx.rect(bx_max, 0.0, CAPTION_BTN_W, TITLEBAR_H - 1.0),
                Color::from_rgba(255, 255, 255, 24),
            );
            if ctx.clicked {
                #[cfg(target_os = "windows")]
                miniquad::native::windows::window_toggle_maximize();
            }
        }
        if hov_cls {
            ui.fill_rect(
                ctx.rect(bx_cls, 0.0, CAPTION_BTN_W, TITLEBAR_H - 1.0),
                Color::from_rgba(232, 17, 35, 238),
            );
            if ctx.clicked {
                #[cfg(target_os = "windows")]
                miniquad::native::windows::window_close();
            }
        }

        let ico_col = Color::from_rgba(236, 242, 252, 238);
        // Minimize icon (`─`)
        ui.fill_rect(
            ctx.rect(bx_min + CAPTION_BTN_W * 0.5 - 5.0, cy - 0.6, 10.0, 1.25),
            ico_col,
        );

        // Maximize / Restore icon
        #[cfg(target_os = "windows")]
        let is_max = miniquad::native::windows::window_is_maximized();
        #[cfg(not(target_os = "windows"))]
        let is_max = false;

        let mcx = bx_max + CAPTION_BTN_W * 0.5;
        if is_max {
            // Double overlapping hollow squares (Restore)
            ctx.stroke_box(ui, mcx - 3.0, cy - 5.0, 8.0, 8.0, 1.15, Color::from_rgba(220, 230, 245, 195));
            ui.fill_rect(ctx.rect(mcx - 5.0, cy - 3.0, 8.0, 8.0), Color::from_rgba(12, 16, 26, 245));
            ctx.stroke_box(ui, mcx - 5.0, cy - 3.0, 8.0, 8.0, 1.2, ico_col);
        } else {
            ctx.stroke_box(ui, mcx - 5.0, cy - 5.0, 10.0, 10.0, 1.2, ico_col);
        }

        // Close icon (`×` via crisp diagonal lines)
        let ccx = bx_cls + CAPTION_BTN_W * 0.5;
        let cls_col = if hov_cls { WHITE } else { ico_col };
        ctx.draw_diag_cross(ui, ccx, cy, 4.8, 1.35, cls_col);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_broadcast_stage(
        &mut self,
        ui: &mut Ui,
        ctx: &LayoutCtx,
        comp_tex: Texture2D,
        sx: f32,
        sy: f32,
        sw: f32,
        sh: f32,
    ) {
        ctx.draw_card(
            ui,
            sx,
            sy,
            sw,
            sh,
            Color::from_rgba(6, 9, 16, 162),
            Color::from_rgba(255, 255, 255, 22),
        );

        // Stage Top Bar
        let bar_h = 38.0;
        ui.fill_rect(
            ctx.rect(sx, sy + bar_h, sw, 1.0),
            Color::from_rgba(255, 255, 255, 18),
        );
        let hcy = sy + bar_h * 0.5;
        ctx.draw_slanted_bar(
            ui,
            sx + 14.0,
            hcy - 8.0,
            hcy + 8.0,
            3.4,
            4.5,
            Color::from_rgba(72, 210, 255, 245),
        );
        let tr = ui
            .text("OBS 广播合成监看")
            .pos(ctx.ux(sx + 27.0), ctx.uy(hcy))
            .anchor(0.0, 0.5)
            .no_baseline()
            .size(ctx.tsz(14.0))
            .color(Color::from_rgba(244, 248, 255, 252))
            .draw_using(&BOLD_FONT);
        let sub_x = ctx.inv_ux(tr.right()) + 10.0;
        if sub_x + 150.0 < sx + sw - 180.0 {
            ui.text("3072 × 2160 · 2× SSAA")
                .pos(ctx.ux(sub_x), ctx.uy(hcy))
                .anchor(0.0, 0.5)
                .no_baseline()
                .size(ctx.tsz(11.5))
                .color(Color::from_rgba(148, 163, 184, 220))
                .draw_using(&PGR_FONT);
        }

        // Toolbar buttons on right of stage header: [分区参考线] & [复制源名]
        let btn_copy_w = 82.0;
        let btn_guide_w = 82.0;
        let btn_h = 24.0;
        let by = hcy - btn_h * 0.5;
        let copy_x = sx + sw - 12.0 - btn_copy_w;
        let guide_x = copy_x - 8.0 - btn_guide_w;

        if ctx.draw_button(ui, guide_x, by, btn_guide_w, btn_h, "分区参考", self.show_guides, false, 12.0) {
            self.show_guides = !self.show_guides;
        }
        if ctx.draw_button(ui, copy_x, by, btn_copy_w, btn_h, "复制源名", false, false, 12.0) {
            copy_text_to_clipboard("PhiraLive");
            push_director_toast("已复制 Spout2 源名: PhiraLive", ToastKind::Ok);
        }

        // Aspect-locked 3072:2160 (64:45) live broadcast monitor viewport
        let inner_pad = 14.0;
        let area_x = sx + inner_pad;
        let area_y = sy + bar_h + inner_pad;
        let area_w = (sw - inner_pad * 2.0).max(64.0);
        let area_h = (sh - bar_h - inner_pad * 2.0).max(45.0);

        let target_aspect = COMP_W as f32 / COMP_H as f32; // 1.4222222
        let (vw, vh) = if area_w / area_h > target_aspect {
            let h = area_h;
            (h * target_aspect, h)
        } else {
            let w = area_w;
            (w, w / target_aspect)
        };
        let vx = area_x + (area_w - vw) * 0.5;
        let vy = area_y + (area_h - vh) * 0.5;

        // Subtle dark outer shadow frame + live 3072x2160 texture
        ui.fill_rect(
            ctx.rect(vx - 2.0, vy - 2.0, vw + 4.0, vh + 4.0),
            Color::from_rgba(0, 0, 0, 140),
        );
        let vr = ctx.rect(vx, vy, vw, vh);
        ui.fill_rect(vr, (comp_tex, vr, ScaleType::Fit, WHITE));
        ctx.stroke_box(ui, vx, vy, vw, vh, 1.0, Color::from_rgba(255, 255, 255, 42));

        let seam_y = vy + vh * (PLT_H as f32 / COMP_H as f32);
        let seam_x = vx + vw * (PLM_W as f32 / COMP_W as f32);

        if self.show_guides {
            let g_col = Color::from_rgba(78, 214, 255, 185);
            ui.fill_rect(ctx.rect(vx, seam_y, vw, 1.0), g_col);
            ui.fill_rect(ctx.rect(seam_x, seam_y, 1.0, vy + vh - seam_y), g_col);

            let draw_tag = |ui: &mut Ui, tx: f32, ty: f32, txt: &str| {
                let m = ui.text(txt).size(ctx.tsz(11.0)).measure_using(&PGR_FONT);
                let tw = (m.w * ctx.win_w * 0.5) / ctx.dpi + 14.0;
                ui.fill_rect(ctx.rect(tx, ty, tw, 20.0), Color::from_rgba(6, 10, 18, 210));
                ctx.stroke_box(ui, tx, ty, tw, 20.0, 1.0, g_col);
                ui.text(txt)
                    .pos(ctx.ux(tx + 7.0), ctx.uy(ty + 10.0))
                    .anchor(0.0, 0.5)
                    .no_baseline()
                    .size(ctx.tsz(11.0))
                    .color(Color::from_rgba(148, 228, 255, 250))
                    .draw_using(&PGR_FONT);
            };
            draw_tag(ui, vx + 8.0, vy + 8.0, "PLT · 3072×400");
            draw_tag(ui, vx + 8.0, seam_y + 8.0, "PLM · 768×1760");
            draw_tag(ui, seam_x + 8.0, seam_y + 8.0, "PL · 2304×1760");
        }

        // Interactive click-through on PLM player rows (left) and PL settlement standings (right) in Tournament Mode!
        if ctx.clicked
            && host_tournament_mode()
            && ctx.mx >= vx
            && ctx.mx <= vx + vw
            && ctx.my >= seam_y
            && ctx.my <= vy + vh
        {
            if ctx.mx <= seam_x {
                let rel_y = ((ctx.my - seam_y) / (vy + vh - seam_y).max(1.0)).clamp(0.0, 1.0);
                let plm_y = (rel_y * 1760.0).round() as i32;
                if let Some((slot, peer_ip)) = crate::meta_window::hit_test_tournament_y(plm_y) {
                    let letter = (b'A' + (slot % 26)) as char;
                    set_active_hub_slot(slot);
                    push_director_toast(
                        format!("监看切屏: 当前主画面展示 {letter} ({peer_ip})"),
                        ToastKind::Info,
                    );
                }
            } else if is_in_game_scene() {
                let (vmode, vslots) = resolve_tournament_view_slots();
                if vslots.len() >= 2 && !matches!(vmode, TournamentViewMode::Single) {
                    let rx = ((ctx.mx - seam_x) / (vx + vw - seam_x).max(1.0)).clamp(0.0, 1.0);
                    let ry = ((ctx.my - seam_y) / (vy + vh - seam_y).max(1.0)).clamp(0.0, 1.0);
                    let picked_slot = match vmode {
                        TournamentViewMode::Dual => Some(if rx < 0.5 { vslots[0] } else { vslots[1] }),
                        TournamentViewMode::Quad => {
                            let qi = (if ry >= 0.5 { 2 } else { 0 }) + (if rx >= 0.5 { 1 } else { 0 });
                            vslots.get(qi).copied()
                        }
                        TournamentViewMode::Single => None,
                    };
                    if let Some(slot) = picked_slot {
                        let letter = (b'A' + (slot % 26)) as char;
                        set_active_hub_slot(slot);
                        push_director_toast(format!("主焦点切换至席位 {letter}"), ToastKind::Info);
                    }
                }
            } else if crate::mirror::is_tournament_in_settlement() {
                let pl_x = ((ctx.mx - seam_x) / (vx + vw - seam_x).max(1.0)) * 2.0 - 1.0;
                let top = crate::spout_out::PL_H as f32 / PL_W as f32;
                let pl_y = (((ctx.my - seam_y) / (vy + vh - seam_y).max(1.0)) * 2.0 - 1.0) * top;
                if (0.298..=0.892).contains(&pl_x) {
                    if let Some(snap) =
                        crate::mirror::compute_tournament_settlement(get_active_hub_slot())
                    {
                        let vis_n = snap.standings.len().min(8);
                        if vis_n > 0 {
                            let list_top = -0.56f32 + 0.128f32;
                            let avail_h = (0.62f32 - 0.03f32 - list_top).max(0.2f32);
                            let row_gap = 0.016;
                            let row_h = ((avail_h - row_gap * (vis_n.saturating_sub(1) as f32))
                                / vis_n as f32)
                                .clamp(0.105, 0.148);
                            for (i, p) in snap.standings.iter().take(8).enumerate() {
                                let ry = list_top + i as f32 * (row_h + row_gap);
                                if pl_y >= ry && pl_y <= ry + row_h {
                                    set_active_hub_slot(p.slot);
                                    push_director_toast(
                                        format!(
                                            "结算切屏: 当前展示席位 {} ({})",
                                            p.seat, p.peer_ip
                                        ),
                                        ToastKind::Info,
                                    );
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn draw_director_dock(
        &mut self,
        ui: &mut Ui,
        ctx: &LayoutCtx,
        dx: f32,
        dy: f32,
        dw: f32,
        dh: f32,
    ) {
        ctx.draw_card(
            ui,
            dx,
            dy,
            dw,
            dh,
            Color::from_rgba(7, 10, 18, 174),
            Color::from_rgba(255, 255, 255, 24),
        );

        let ix = dx + 14.0;
        let iw = dw - 28.0;
        let mut y = dy + 14.0;

        // ===== SECTION 1: Single Composite Spout2 Output =====
        ctx.draw_section_label(ui, ix, y + 8.0, "画面输出", "");
        y += 24.0;

        let half_w = (iw - 8.0) * 0.5;
        if ctx.draw_button(
            ui,
            ix,
            y,
            iw,
            28.0,
            "Spout2: PhiraLive",
            false,
            false,
            11.5,
        ) {
            copy_text_to_clipboard("PhiraLive");
            push_director_toast("已复制 Spout2 源名", ToastKind::Ok);
        }
        y += 35.0;

        ui.fill_rect(ctx.rect(dx, y, dw, 1.0), Color::from_rgba(255, 255, 255, 18));
        y += 10.0;

        // ===== SECTION 2: Operation Mode (Normal vs Tournament) =====
        ctx.draw_section_label(ui, ix, y + 8.0, "模式", "");
        y += 24.0;

        let is_tm = host_tournament_mode();
        if ctx.draw_button(ui, ix, y, half_w, 29.0, "普通模式", !is_tm, false, 12.5) && is_tm {
            set_host_tournament_mode(false);
            push_director_toast("已切换为普通模式", ToastKind::Info);
        }
        if ctx.draw_button(ui, ix + half_w + 8.0, y, half_w, 29.0, "赛事模式", is_tm, false, 12.5)
            && !is_tm
        {
            self.valid_ips = get_valid_lan_ips();
            set_host_tournament_mode(true);
            push_director_toast("已切换为赛事模式", ToastKind::Ok);
        }
        y += 37.0;

        ui.fill_rect(ctx.rect(dx, y, dw, 1.0), Color::from_rgba(255, 255, 255, 18));
        y += 10.0;

        if is_tm {
            // ==================== TOURNAMENT MODE DIRECTOR DOCK ====================
            self.queue_focus = QueueInputFocus::None;

            let clients = list_hub_clients();
            let active_slot = get_active_hub_slot();
            let ready_cnt = clients.iter().filter(|c| c.chart_ready).count();
            let match_sum = get_match_summary();
            let pool_items = list_pool();

            // Sub-tabs: [设备与名册] [赛制与多屏] [图池与BP]
            let tab_w = (iw - 12.0) / 3.0;
            let pool_lbl = if pool_items.is_empty() {
                "图池与BP".to_string()
            } else {
                format!("图池 ({})", pool_items.len())
            };
            let tabs = [
                (TournamentDockTab::Roster, "设备与名册"),
                (TournamentDockTab::MatchView, "赛制与多屏"),
                (TournamentDockTab::PoolBp, pool_lbl.as_str()),
            ];
            for (ti, (tval, tlbl)) in tabs.iter().enumerate() {
                let tx = ix + ti as f32 * (tab_w + 6.0);
                if ctx.draw_button(ui, tx, y, tab_w, 27.0, tlbl, self.tournament_tab == *tval, false, 11.5) {
                    self.tournament_tab = *tval;
                }
            }
            y += 35.0;

            let in_match = is_in_game_scene() || crate::mirror::tournament_host_clock_sec().is_some();
            let in_settlement = !in_match && crate::mirror::is_tournament_in_settlement();
            let bottom_reserved = if in_match || in_settlement { 120.0 } else { 86.0 };
            let content_bot = (dy + dh - bottom_reserved).max(y + 40.0);

            match self.tournament_tab {
                TournamentDockTab::Roster => {
                    ctx.draw_section_label(ui, ix, y + 7.0, "本机 IP", "");
                    y += 22.0;

                    let ips_to_show: Vec<(String, String)> = if self.valid_ips.is_empty() {
                        vec![("LAN".to_string(), self.lan_ip.clone())]
                    } else {
                        self.valid_ips.iter().take(3).cloned().collect()
                    };
                    for (nic_name, ip) in &ips_to_show {
                        let row_h = 24.0;
                        let hov = ctx.hovered(ix, y, iw, row_h);
                        ctx.draw_card(
                            ui,
                            ix,
                            y,
                            iw,
                            row_h,
                            if hov {
                                Color::from_rgba(52, 138, 198, 65)
                            } else {
                                Color::from_rgba(12, 17, 28, 165)
                            },
                            Color::from_rgba(255, 255, 255, if hov { 48 } else { 18 }),
                        );
                        ui.text(nic_name)
                            .pos(ctx.ux(ix + 10.0), ctx.uy(y + row_h * 0.5))
                            .anchor(0.0, 0.5)
                            .no_baseline()
                            .max_width(ctx.us(iw * 0.52))
                            .size(ctx.tsz(11.5))
                            .color(Color::from_rgba(168, 184, 206, 235))
                            .draw();
                        ui.text(ip)
                            .pos(ctx.ux(ix + iw - 10.0), ctx.uy(y + row_h * 0.5))
                            .anchor(1.0, 0.5)
                            .no_baseline()
                            .size(ctx.tsz(12.0))
                            .color(Color::from_rgba(132, 220, 255, 248))
                            .draw_using(&PGR_FONT);
                        if hov && ctx.clicked {
                            copy_text_to_clipboard(ip);
                            push_director_toast(format!("已复制赛事主机 IP: {ip}"), ToastKind::Ok);
                        }
                        y += row_h + 4.0;
                    }

                    y += 3.0;
                    ctx.draw_section_label(ui, ix, y + 7.0, "判定", "");
                    y += 21.0;
                    let cur_jm = host_tournament_judge_mode();
                    let tri_w = (iw - 12.0) / 3.0;
                    let modes = [
                        (crate::config::JudgeMode::Default, "默认"),
                        (crate::config::JudgeMode::Phigros, "Phigros"),
                        (crate::config::JudgeMode::Challenge, "课题模式"),
                    ];
                    for (mi, (m, lbl)) in modes.iter().enumerate() {
                        let bx = ix + mi as f32 * (tri_w + 6.0);
                        if ctx.draw_button(ui, bx, y, tri_w, 25.0, lbl, cur_jm == *m, false, 11.5) && cur_jm != *m {
                            set_host_tournament_judge_mode(*m);
                            push_director_toast(format!("已切换赛事判定: {lbl}"), ToastKind::Ok);
                        }
                    }
                    y += 31.0;

                    let delay_ms = crate::mirror::tournament_uniform_delay_ms();
                    let delay_tag = if crate::mirror::is_tournament_delay_locked() {
                        format!("{delay_ms}ms 锁定")
                    } else {
                        format!("{delay_ms}ms")
                    };
                    let dev_hdr = format!(
                        "参赛设备 ({} 台 · 就绪 {}/{} · {})",
                        clients.len(),
                        ready_cnt,
                        clients.len(),
                        delay_tag
                    );
                    ctx.draw_section_label(ui, ix, y + 7.0, &dev_hdr, "");
                    if ctx.draw_button(ui, ix + iw - 66.0, y - 3.0, 66.0, 21.0, "重置总分", false, false, 10.5)
                    {
                        reset_tournament_total_scores();
                    }
                    y += 23.0;

                    let list_avail_h = (content_bot - y).max(38.0);
                    let row_h = 34.0;
                    let max_vis = ((list_avail_h / (row_h + 4.0)).floor() as usize).clamp(1, 10);

                    if ctx.hovered(ix, y, iw, list_avail_h) {
                        let (_, wy) = mouse_wheel();
                        if wy > 0.1 {
                            self.roster_scroll = self.roster_scroll.saturating_sub(1);
                        } else if wy < -0.1 && self.roster_scroll + max_vis < clients.len() {
                            self.roster_scroll += 1;
                        }
                    }
                    let max_sc = clients.len().saturating_sub(max_vis);
                    if self.roster_scroll > max_sc {
                        self.roster_scroll = max_sc;
                    }

                    if clients.is_empty() {
                        ctx.draw_card(
                            ui,
                            ix,
                            y,
                            iw,
                            40.0,
                            Color::from_rgba(12, 16, 26, 150),
                            Color::from_rgba(255, 255, 255, 16),
                        );
                        ui.text("等待设备连接")
                            .pos(ctx.ux(ix + iw * 0.5), ctx.uy(y + 20.0))
                            .anchor(0.5, 0.5)
                            .no_baseline()
                            .size(ctx.tsz(11.5))
                            .color(Color::from_rgba(148, 163, 184, 210))
                            .draw();
                    } else {
                        for client in clients.iter().skip(self.roster_scroll).take(max_vis) {
                            let is_act = client.slot == active_slot;
                            let letter = (b'A' + (client.slot % 26)) as char;
                            let hov_row = ctx.hovered(ix, y, iw, row_h);
                            ctx.draw_card(
                                ui,
                                ix,
                                y,
                                iw,
                                row_h,
                                if is_act {
                                    Color::from_rgba(32, 118, 178, 108)
                                } else if hov_row {
                                    Color::from_rgba(255, 255, 255, 22)
                                } else {
                                    Color::from_rgba(12, 17, 28, 155)
                                },
                                if is_act {
                                    Color::from_rgba(104, 216, 255, 125)
                                } else {
                                    Color::from_rgba(255, 255, 255, 18)
                                },
                            );

                            let rcy = y + row_h * 0.5;
                            // [Seat A] click to cycle seat binding
                            let seat_btn_x = ix + 5.0;
                            let seat_btn_w = 24.0;
                            let seat_clicked = ctx.draw_button(
                                ui,
                                seat_btn_x,
                                rcy - 11.0,
                                seat_btn_w,
                                22.0,
                                &letter.to_string(),
                                is_act,
                                false,
                                12.0,
                            );
                            if seat_clicked {
                                cycle_hub_client_slot(&client.client_id);
                            }

                            // [Team] click to cycle 个人 / 红 / 蓝
                            let team_btn_x = seat_btn_x + seat_btn_w + 4.0;
                            let team_btn_w = 34.0;
                            let (t_lbl, t_bg, t_rim) = match client.team {
                                1 => ("红", Color::from_rgba(168, 42, 62, 185), Color::from_rgba(255, 108, 128, 180)),
                                2 => ("蓝", Color::from_rgba(28, 112, 186, 185), Color::from_rgba(98, 198, 255, 180)),
                                _ => ("个人", Color::from_rgba(22, 30, 46, 165), Color::from_rgba(255, 255, 255, 28)),
                            };
                            let hov_tm = ctx.hovered(team_btn_x, rcy - 11.0, team_btn_w, 22.0);
                            ctx.draw_card(ui, team_btn_x, rcy - 11.0, team_btn_w, 22.0, t_bg, t_rim);
                            ui.text(t_lbl)
                                .pos(ctx.ux(team_btn_x + team_btn_w * 0.5), ctx.uy(rcy))
                                .anchor(0.5, 0.5)
                                .no_baseline()
                                .size(ctx.tsz(10.5))
                                .color(WHITE)
                                .draw();
                            if hov_tm && ctx.clicked {
                                cycle_hub_client_team(&client.client_id);
                            }

                            // Ready dot + Player Name (or IP) + [改名]
                            let dot_c = if !client.online {
                                Color::from_rgba(255, 108, 120, 245)
                            } else if client.chart_ready {
                                Color::from_rgba(88, 238, 156, 245)
                            } else {
                                Color::from_rgba(255, 208, 96, 230)
                            };
                            let info_x = team_btn_x + team_btn_w + 9.0;
                            ui.fill_circle(ctx.ux(info_x), ctx.uy(rcy), ctx.us(3.0), dot_c);

                            let edit_btn_w = 34.0;
                            let edit_btn_x = ix + iw - 118.0;
                            let name_disp = if client.player_name.trim().is_empty() {
                                client.peer_ip.clone()
                            } else {
                                client.player_name.clone()
                            };
                            ui.text(&name_disp)
                                .pos(ctx.ux(info_x + 8.0), ctx.uy(rcy))
                                .anchor(0.0, 0.5)
                                .no_baseline()
                                .max_width(ctx.us((edit_btn_x - info_x - 12.0).max(28.0)))
                                .size(ctx.tsz(11.5))
                                .color(if client.player_name.trim().is_empty() {
                                    Color::from_rgba(182, 198, 220, 225)
                                } else {
                                    WHITE
                                })
                                .draw();

                            let edit_clicked = ctx.draw_button(
                                ui,
                                edit_btn_x,
                                rcy - 10.5,
                                edit_btn_w,
                                21.0,
                                "改名",
                                false,
                                false,
                                10.0,
                            );
                            if edit_clicked {
                                self.edit_modal = Some(PldEditModal {
                                    title: format!("绑定席位 {letter} 选手名称 ({})", client.peer_ip),
                                    value: client.player_name.clone(),
                                    max_chars: 24,
                                    target: PldEditTarget::PlayerName {
                                        client_id: client.client_id.clone(),
                                        seat: letter,
                                    },
                                });
                            }

                            let (rtt_txt, rtt_col) = if !client.online {
                                ("断连".to_string(), Color::from_rgba(255, 112, 124, 248))
                            } else {
                                match client.rtt_ms {
                                    Some(ms) if ms <= 15 => (format!("{ms}ms"), Color::from_rgba(92, 238, 168, 245)),
                                    Some(ms) if ms <= 40 => (format!("{ms}ms"), Color::from_rgba(255, 214, 108, 245)),
                                    Some(ms) => (format!("{ms}ms"), Color::from_rgba(255, 134, 146, 248)),
                                    None => ("--".to_string(), Color::from_rgba(136, 152, 178, 185)),
                                }
                            };
                            ui.text(rtt_txt)
                                .pos(ctx.ux(ix + iw - 54.0), ctx.uy(rcy))
                                .anchor(1.0, 0.5)
                                .no_baseline()
                                .size(ctx.tsz(10.5))
                                .color(rtt_col)
                                .draw_using(&PGR_FONT);

                            ui.text(format!("{:07}", client.live_score))
                                .pos(ctx.ux(ix + iw - 6.0), ctx.uy(rcy))
                                .anchor(1.0, 0.5)
                                .no_baseline()
                                .size(ctx.tsz(11.0))
                                .color(WHITE)
                                .draw_using(&PGR_FONT);

                            if hov_row && ctx.clicked && !seat_clicked && !hov_tm && !edit_clicked {
                                set_active_hub_slot(client.slot);
                                push_director_toast(
                                    format!("已切屏至席位 {letter} ({})", client.display_label()),
                                    ToastKind::Info,
                                );
                            }
                            y += row_h + 4.0;
                        }
                    }
                }
                TournamentDockTab::MatchView => {
                    // 1. Match Format: 积分赛 / BO1 / BO3 / BO5 / BO7
                    ctx.draw_section_label(ui, ix, y + 7.0, "赛制", "");
                    y += 22.0;
                    let fmts = [
                        (TournamentFormat::Points, "积分"),
                        (TournamentFormat::Bo1, "BO1"),
                        (TournamentFormat::Bo3, "BO3"),
                        (TournamentFormat::Bo5, "BO5"),
                        (TournamentFormat::Bo7, "BO7"),
                    ];
                    let fw = (iw - 16.0) / 5.0;
                    for (fi, (fval, flbl)) in fmts.iter().enumerate() {
                        let fx = ix + fi as f32 * (fw + 4.0);
                        if ctx.draw_button(ui, fx, y, fw, 26.0, flbl, match_sum.format == *fval, false, 11.5)
                            && match_sum.format != *fval
                        {
                            set_tournament_format(*fval);
                            hub_broadcast_tournament_sync();
                            push_director_toast(format!("已切换赛制: {}", fval.label()), ToastKind::Ok);
                        }
                    }
                    y += 34.0;

                    // 2. BO Series Scoreboard & Team Name Editor
                    ctx.draw_section_label(ui, ix, y + 7.0, "大比分", "");
                    if ctx.draw_button(ui, ix + iw - 68.0, y - 3.0, 68.0, 21.0, "重置比分", false, false, 10.5)
                    {
                        reset_series_scores();
                        hub_broadcast_tournament_sync();
                        push_director_toast("已重置大比分", ToastKind::Info);
                    }
                    y += 23.0;

                    ctx.draw_card(
                        ui,
                        ix,
                        y,
                        iw,
                        68.0,
                        Color::from_rgba(12, 17, 28, 175),
                        Color::from_rgba(255, 255, 255, 22),
                    );
                    let team_btn_w = (iw - 24.0) * 0.5;
                    if ctx.draw_button(
                        ui,
                        ix + 8.0,
                        y + 6.0,
                        team_btn_w,
                        24.0,
                        &format!("红: {}", match_sum.red_name),
                        false,
                        false,
                        11.5,
                    ) {
                        self.edit_modal = Some(PldEditModal {
                            title: "修改红方名称".to_string(),
                            value: match_sum.red_name.clone(),
                            max_chars: 20,
                            target: PldEditTarget::TeamName { team: 1 },
                        });
                    }
                    if ctx.draw_button(
                        ui,
                        ix + 16.0 + team_btn_w,
                        y + 6.0,
                        team_btn_w,
                        24.0,
                        &format!("蓝: {}", match_sum.blue_name),
                        false,
                        false,
                        11.5,
                    ) {
                        self.edit_modal = Some(PldEditModal {
                            title: "修改蓝方名称".to_string(),
                            value: match_sum.blue_name.clone(),
                            max_chars: 20,
                            target: PldEditTarget::TeamName { team: 2 },
                        });
                    }

                    let sy = y + 37.0;
                    if ctx.draw_button(ui, ix + 8.0, sy, 28.0, 24.0, "-", false, false, 13.0) {
                        adjust_series_wins(1, -1);
                        hub_broadcast_tournament_sync();
                    }
                    if ctx.draw_button(ui, ix + 40.0, sy, 28.0, 24.0, "+", false, false, 13.0) {
                        adjust_series_wins(1, 1);
                        hub_broadcast_tournament_sync();
                    }
                    let score_mid = format!("{}   :   {}", match_sum.red_wins, match_sum.blue_wins);
                    ui.text(score_mid)
                        .pos(ctx.ux(ix + iw * 0.5), ctx.uy(sy + 12.0))
                        .anchor(0.5, 0.5)
                        .no_baseline()
                        .size(ctx.tsz(15.5))
                        .color(Color::from_rgba(250, 218, 118, 255))
                        .draw_using(&PGR_FONT);
                    if ctx.draw_button(ui, ix + iw - 68.0, sy, 28.0, 24.0, "-", false, false, 13.0) {
                        adjust_series_wins(2, -1);
                        hub_broadcast_tournament_sync();
                    }
                    if ctx.draw_button(ui, ix + iw - 36.0, sy, 28.0, 24.0, "+", false, false, 13.0) {
                        adjust_series_wins(2, 1);
                        hub_broadcast_tournament_sync();
                    }
                    y += 76.0;

                    // 3. Multi-View Broadcast Switcher (Always 1 Spout2 output)
                    ctx.draw_section_label(ui, ix, y + 7.0, "播出画面", "");
                    y += 22.0;
                    let vmodes = [
                        (TournamentViewMode::Single, "单屏"),
                        (TournamentViewMode::Dual, "双屏"),
                        (TournamentViewMode::Quad, "四屏"),
                    ];
                    let vw_btn = (iw - 12.0) / 3.0;
                    for (vi, (vm, vlbl)) in vmodes.iter().enumerate() {
                        let vx_b = ix + vi as f32 * (vw_btn + 6.0);
                        if ctx.draw_button(ui, vx_b, y, vw_btn, 28.0, vlbl, match_sum.view_mode == *vm, false, 12.0)
                            && match_sum.view_mode != *vm
                        {
                            set_view_mode(*vm);
                            push_director_toast(format!("已切换播出画面: {}", vm.label()), ToastKind::Ok);
                        }
                    }
                    y += 35.0;

                    match match_sum.view_mode {
                        TournamentViewMode::Single => {
                            let n_seats = clients.len().max(2).min(6);
                            let sw = (iw - (n_seats as f32 - 1.0) * 5.0) / n_seats as f32;
                            for si in 0..n_seats {
                                let sl = clients.get(si).map(|c| c.slot).unwrap_or(si as u8);
                                let ch = (b'A' + (sl % 26)) as char;
                                let bx = ix + si as f32 * (sw + 5.0);
                                if ctx.draw_button(ui, bx, y, sw, 26.0, &format!("机位 {ch}"), active_slot == sl, false, 11.5)
                                {
                                    set_active_hub_slot(sl);
                                }
                            }
                            y += 34.0;
                        }
                        TournamentViewMode::Dual => {
                            let (dl, dr) = get_dual_slots();
                            let cl = (b'A' + (dl % 26)) as char;
                            let cr = (b'A' + (dr % 26)) as char;
                            let bw3 = (iw - 12.0) / 3.0;
                            if ctx.draw_button(ui, ix, y, bw3, 27.0, &format!("左屏: {cl}"), false, false, 11.5) {
                                let mut nl = (dl + 1) % 6;
                                if nl == dr {
                                    nl = (nl + 1) % 6;
                                }
                                set_dual_slots(nl, dr);
                            }
                            if ctx.draw_button(ui, ix + bw3 + 6.0, y, bw3, 27.0, "左右互换", false, false, 11.5) {
                                set_dual_slots(dr, dl);
                            }
                            if ctx.draw_button(ui, ix + (bw3 + 6.0) * 2.0, y, bw3, 27.0, &format!("右屏: {cr}"), false, false, 11.5)
                            {
                                let mut nr = (dr + 1) % 6;
                                if nr == dl {
                                    nr = (nr + 1) % 6;
                                }
                                set_dual_slots(dl, nr);
                            }
                            y += 35.0;
                        }
                        TournamentViewMode::Quad => {
                            let (_, qslots) = resolve_tournament_view_slots();
                            let names: Vec<String> = qslots
                                .iter()
                                .map(|&s| ((b'A' + (s % 26)) as char).to_string())
                                .collect();
                            let focus_c = (b'A' + (active_slot % 26)) as char;
                            ui.text(format!(
                                "同屏: {}  ·  焦点: {focus_c}",
                                if names.is_empty() { "无".to_string() } else { names.join(" / ") }
                            ))
                            .pos(ctx.ux(ix), ctx.uy(y + 12.0))
                            .anchor(0.0, 0.5)
                            .no_baseline()
                            .size(ctx.tsz(11.5))
                            .color(Color::from_rgba(168, 188, 214, 235))
                            .draw();
                            y += 30.0;
                        }
                    }

                    // 4. Standalone Host Shader Toggle
                    let sh = host_shader_enabled();
                    let sh_lbl = if sh { "屏元着色器: 开" } else { "屏元着色器: 关" };
                    if y + 28.0 < content_bot
                        && ctx.draw_button(ui, ix, y, iw, 28.0, sh_lbl, sh, false, 11.5)
                    {
                        let next = toggle_host_shader_enabled();
                        push_director_toast(
                            if next { "屏元着色器已开启" } else { "屏元着色器已关闭" },
                            if next { ToastKind::Ok } else { ToastKind::Info },
                        );
                    }
                }
                TournamentDockTab::PoolBp => {
                    // 1. Pool Import & Reset Toolbar
                    let imp_busy = self.importing_pool.load(Ordering::Relaxed);
                    let w_imp = iw - 122.0;
                    if ctx.draw_button(
                        ui,
                        ix,
                        y,
                        w_imp,
                        27.0,
                        if imp_busy { "正在导入..." } else { "+ 导入图池" },
                        false,
                        true,
                        11.5,
                    ) && !imp_busy
                    {
                        #[cfg(not(any(
                            target_os = "android",
                            target_os = "ios",
                            target_env = "ohos",
                            target_arch = "wasm32"
                        )))]
                        {
                            self.importing_pool.store(true, Ordering::SeqCst);
                            let flag = Arc::clone(&self.importing_pool);
                            std::thread::spawn(move || {
                                if let Some(paths) = rfd::FileDialog::new()
                                    .add_filter("Phira Chart", &["pez", "zip"])
                                    .pick_files()
                                {
                                    match host_tournament_import_pool_zips(paths) {
                                        Ok(n) => push_director_toast(format!("已导入 {n} 张谱面至图池"), ToastKind::Ok),
                                        Err(e) => push_director_toast(format!("导入失败: {e}"), ToastKind::Warn),
                                    }
                                }
                                flag.store(false, Ordering::SeqCst);
                            });
                        }
                    }
                    if ctx.draw_button(ui, ix + w_imp + 4.0, y, 64.0, 27.0, "重置BP", false, false, 11.0) {
                        reset_pool_statuses();
                        hub_broadcast_tournament_sync();
                        push_director_toast("已重置图池全部 Ban/Pick 状态", ToastKind::Info);
                    }
                    if ctx.draw_button(ui, ix + w_imp + 72.0, y, 50.0, 27.0, "清空", false, false, 11.0) {
                        clear_pool();
                        hub_broadcast_tournament_sync();
                        push_director_toast("已清空赛事图池", ToastKind::Info);
                    }
                    y += 33.0;

                    // 2. Collaborative Client-Server BP Turn Director Controls
                    let turn_str = match match_sum.current_turn {
                        Some(t) => {
                            let who = if let Some(sl) = t.slot {
                                format!("席位 {}", (b'A' + (sl % 26)) as char)
                            } else if t.team == 1 {
                                match_sum.red_name.clone()
                            } else if t.team == 2 {
                                match_sum.blue_name.clone()
                            } else {
                                "任意".to_string()
                            };
                            format!(
                                "当前回合: {} {}",
                                who,
                                if t.is_pick { "选图" } else { "禁图" }
                            )
                        }
                        None => "当前回合: 待机".to_string(),
                    };
                    ctx.draw_section_label(ui, ix, y + 6.0, &turn_str, "");
                    y += 20.0;

                    let b4 = (iw - 12.0) / 4.0;
                    if ctx.draw_button(ui, ix, y, b4, 24.0, "红先BP", false, false, 10.5) {
                        start_standard_bp(1);
                        hub_broadcast_tournament_sync();
                    }
                    if ctx.draw_button(ui, ix + b4 + 4.0, y, b4, 24.0, "蓝先BP", false, false, 10.5) {
                        start_standard_bp(2);
                        hub_broadcast_tournament_sync();
                    }
                    let is_free_pick = match_sum
                        .current_turn
                        .is_some_and(|t| t.team == 0 && t.slot.is_none() && t.is_pick);
                    if ctx.draw_button(ui, ix + (b4 + 4.0) * 2.0, y, b4, 24.0, "自由选图", is_free_pick, false, 10.5) {
                        assign_bp_turn(0, None, true);
                        hub_broadcast_tournament_sync();
                    }
                    if ctx.draw_button(ui, ix + (b4 + 4.0) * 3.0, y, b4, 24.0, "停止", false, false, 10.5) {
                        clear_bp_turn();
                        hub_broadcast_tournament_sync();
                    }
                    y += 28.0;

                    let b5 = (iw - 16.0) / 5.0;
                    let quick_turns = [
                        (1u8, false, "红Ban"),
                        (2u8, false, "蓝Ban"),
                        (1u8, true, "红Pick"),
                        (2u8, true, "蓝Pick"),
                    ];
                    for (qi, (qtm, qpick, qlbl)) in quick_turns.iter().enumerate() {
                        let qx = ix + qi as f32 * (b5 + 4.0);
                        let is_cur = match_sum
                            .current_turn
                            .is_some_and(|t| t.team == *qtm && t.is_pick == *qpick && t.slot.is_none());
                        if ctx.draw_button(ui, qx, y, b5, 24.0, qlbl, is_cur, false, 10.5) {
                            assign_bp_turn(*qtm, None, *qpick);
                            hub_broadcast_tournament_sync();
                        }
                    }
                    let auto_lbl = if match_sum.auto_dispatch_pick {
                        "自动发:开"
                    } else {
                        "自动发:关"
                    };
                    if ctx.draw_button(
                        ui,
                        ix + 4.0 * (b5 + 4.0),
                        y,
                        b5,
                        24.0,
                        auto_lbl,
                        match_sum.auto_dispatch_pick,
                        false,
                        10.0,
                    ) {
                        let on = toggle_auto_dispatch_pick();
                        push_director_toast(
                            if on { "自动下发: 开" } else { "自动下发: 关" },
                            ToastKind::Info,
                        );
                    }
                    y += 30.0;

                    // 3. Scrollable Map Pool List
                    let list_h = (content_bot - y).max(38.0);
                    let row_h = 33.0;
                    let max_vis = ((list_h / (row_h + 4.0)).floor() as usize).clamp(1, 10);

                    if ctx.hovered(ix, y, iw, list_h) {
                        let (_, wy) = mouse_wheel();
                        if wy > 0.1 {
                            self.pool_scroll = self.pool_scroll.saturating_sub(1);
                        } else if wy < -0.1 && self.pool_scroll + max_vis < pool_items.len() {
                            self.pool_scroll += 1;
                        }
                    }
                    let max_ps = pool_items.len().saturating_sub(max_vis);
                    if self.pool_scroll > max_ps {
                        self.pool_scroll = max_ps;
                    }

                    if pool_items.is_empty() {
                        ctx.draw_card(
                            ui,
                            ix,
                            y,
                            iw,
                            42.0,
                            Color::from_rgba(12, 16, 26, 150),
                            Color::from_rgba(255, 255, 255, 16),
                        );
                        ui.text("暂无图池")
                            .pos(ctx.ux(ix + iw * 0.5), ctx.uy(y + 21.0))
                            .anchor(0.5, 0.5)
                            .no_baseline()
                            .max_width(ctx.us(iw - 16.0))
                            .size(ctx.tsz(11.0))
                            .color(Color::from_rgba(148, 163, 184, 210))
                            .draw();
                    } else {
                        for entry in pool_items.iter().skip(self.pool_scroll).take(max_vis) {
                            let is_picked = matches!(entry.status, PoolItemStatus::Picked { .. });
                            let is_banned = matches!(entry.status, PoolItemStatus::Banned { .. });
                            let is_played = matches!(entry.status, PoolItemStatus::Played { .. });
                            ctx.draw_card(
                                ui,
                                ix,
                                y,
                                iw,
                                row_h,
                                if is_picked {
                                    Color::from_rgba(24, 98, 72, 138)
                                } else if is_banned {
                                    Color::from_rgba(78, 22, 32, 120)
                                } else if is_played {
                                    Color::from_rgba(14, 18, 28, 120)
                                } else {
                                    Color::from_rgba(12, 18, 30, 168)
                                },
                                if is_picked {
                                    Color::from_rgba(92, 238, 168, 165)
                                } else if is_banned {
                                    Color::from_rgba(255, 98, 118, 110)
                                } else {
                                    Color::from_rgba(255, 255, 255, 20)
                                },
                            );
                            let rcy = y + row_h * 0.5;

                            // [TAG] button (click to edit tag e.g. IN1 / AT1 / TB)
                            let tag_w = 40.0;
                            if ctx.draw_button(
                                ui,
                                ix + 4.0,
                                rcy - 11.0,
                                tag_w,
                                22.0,
                                &entry.tag,
                                entry.tag.eq_ignore_ascii_case("TB"),
                                false,
                                10.5,
                            ) {
                                self.edit_modal = Some(PldEditModal {
                                    title: format!("修改标签: {}", entry.title),
                                    value: entry.tag.clone(),
                                    max_chars: 8,
                                    target: PldEditTarget::PoolTag {
                                        chart_key: entry.chart_key.clone(),
                                    },
                                });
                            }

                            let (st_txt, st_col) = match &entry.status {
                                PoolItemStatus::Available => ("待选".to_string(), Color::from_rgba(148, 168, 194, 210)),
                                PoolItemStatus::Banned { by_team, .. } => (
                                    format!("{}BAN", if *by_team > 0 { team_label(*by_team) } else { "" }),
                                    Color::from_rgba(255, 118, 134, 245),
                                ),
                                PoolItemStatus::Picked { by_team, .. } => (
                                    format!("{}PICK", if *by_team > 0 { team_label(*by_team) } else { "" }),
                                    Color::from_rgba(98, 242, 168, 250),
                                ),
                                PoolItemStatus::Played { .. } => ("完赛".to_string(), Color::from_rgba(168, 180, 198, 195)),
                            };

                            let btns_left = ix + iw - 102.0;
                            let title_x = ix + 49.0;
                            ui.text(&entry.title)
                                .pos(ctx.ux(title_x), ctx.uy(rcy - 6.0))
                                .anchor(0.0, 0.5)
                                .no_baseline()
                                .max_width(ctx.us((btns_left - title_x - 6.0).max(36.0)))
                                .size(ctx.tsz(11.0))
                                .color(if is_banned || is_played {
                                    Color::from_rgba(168, 180, 200, 200)
                                } else {
                                    WHITE
                                })
                                .draw();
                            ui.text(format!("{}  ·  {}", entry.level, st_txt))
                                .pos(ctx.ux(title_x), ctx.uy(rcy + 7.5))
                                .anchor(0.0, 0.5)
                                .no_baseline()
                                .max_width(ctx.us((btns_left - title_x - 6.0).max(36.0)))
                                .size(ctx.tsz(9.5))
                                .color(st_col)
                                .draw();

                            // Right action buttons: [下发] [Ban/解] [×]
                            if ctx.draw_button(ui, btns_left, rcy - 10.5, 36.0, 21.0, "下发", is_picked, false, 10.0)
                            {
                                set_pool_item_status_manual(
                                    &entry.chart_key,
                                    PoolItemStatus::Picked {
                                        by_team: 0,
                                        by_name: "导播".to_string(),
                                    },
                                );
                                hub_broadcast_tournament_sync();
                                if let Err(e) = host_tournament_dispatch_pool_key(&entry.chart_key) {
                                    push_director_toast(format!("下发失败: {e}"), ToastKind::Warn);
                                }
                            }
                            let ban_lbl = if matches!(entry.status, PoolItemStatus::Available) {
                                "禁"
                            } else {
                                "解"
                            };
                            if ctx.draw_button(ui, btns_left + 39.0, rcy - 10.5, 32.0, 21.0, ban_lbl, false, false, 10.0)
                            {
                                let next_st = if matches!(entry.status, PoolItemStatus::Available) {
                                    PoolItemStatus::Banned {
                                        by_team: 0,
                                        by_name: "导播".to_string(),
                                    }
                                } else {
                                    PoolItemStatus::Available
                                };
                                set_pool_item_status_manual(&entry.chart_key, next_st);
                                hub_broadcast_tournament_sync();
                            }
                            if ctx.draw_button(ui, btns_left + 74.0, rcy - 10.5, 23.0, 21.0, "×", false, false, 11.0)
                            {
                                remove_pool_item(&entry.chart_key);
                                hub_broadcast_tournament_sync();
                            }

                            y += row_h + 4.0;
                        }
                    }
                }
            }

            // Bottom-Anchored Tournament Controls (shared across all 3 tournament tabs)
            let act_y = (dy + dh - if in_match || in_settlement { 112.0 } else { 78.0 }).max(y + 4.0);
            let mut cur_ay = act_y;
            if in_match {
                let is_p = host_tournament_is_paused();
                let p_lbl = if is_p { "继续比赛" } else { "暂停比赛" };
                if ctx.draw_button(ui, ix, cur_ay, half_w, 28.0, p_lbl, is_p, false, 12.0) {
                    host_tournament_toggle_pause();
                }
                if ctx.draw_button(
                    ui,
                    ix + half_w + 8.0,
                    cur_ay,
                    half_w,
                    28.0,
                    "提前结束",
                    false,
                    false,
                    11.5,
                ) {
                    host_tournament_abort_match();
                }
                cur_ay += 33.0;
            } else if in_settlement {
                let next_lbl = if pool_items.is_empty() {
                    "结束结算 / 返回准备"
                } else {
                    "下一局 / 返回选图"
                };
                let w_next = iw - 96.0;
                if ctx.draw_button(ui, ix, cur_ay, w_next, 28.0, next_lbl, true, false, 11.5) {
                    crate::mirror::host_tournament_finish_settlement();
                }
                if ctx.draw_button(ui, ix + w_next + 6.0, cur_ay, 90.0, 28.0, "重赛本局", false, false, 11.5)
                {
                    host_tournament_remake_round();
                }
                cur_ay += 33.0;
            }

            let pick_busy = self.picking_chart.load(Ordering::Relaxed);
            let picked_entry = match_sum
                .picked_key
                .as_deref()
                .and_then(|k| pool_items.iter().find(|e| e.chart_key == k));
            if let Some(pe) = picked_entry {
                let w_disp = iw - 84.0;
                let disp_lbl = format!("下发选定: [{}] {}", pe.tag, pe.title);
                if ctx.draw_button(ui, ix, cur_ay, w_disp, 30.0, &disp_lbl, true, false, 11.5) && !pick_busy
                {
                    if let Err(e) = host_tournament_dispatch_pool_key(&pe.chart_key) {
                        push_director_toast(format!("下发失败: {e}"), ToastKind::Warn);
                    }
                }
                if ctx.draw_button(ui, ix + w_disp + 6.0, cur_ay, 78.0, 30.0, "自选.pez", false, false, 11.0)
                    && !pick_busy
                {
                    #[cfg(not(any(
                        target_os = "android",
                        target_os = "ios",
                        target_env = "ohos",
                        target_arch = "wasm32"
                    )))]
                    {
                        self.picking_chart.store(true, Ordering::SeqCst);
                        let flag = Arc::clone(&self.picking_chart);
                        std::thread::spawn(move || {
                            if let Some(path) = rfd::FileDialog::new()
                                .add_filter("Phira Chart", &["pez", "zip"])
                                .pick_file()
                            {
                                if let Err(err) = host_tournament_select_chart_from_zip(path) {
                                    push_director_toast(format!("赛事谱面加载失败: {err}"), ToastKind::Warn);
                                }
                            }
                            flag.store(false, Ordering::SeqCst);
                        });
                    }
                }
            } else {
                let pick_lbl = if pick_busy {
                    "正在下发...".to_string()
                } else if let Some(cname) = get_host_tournament_chart_name() {
                    format!("谱面: {cname}")
                } else {
                    "选择谱面".to_string()
                };
                if ctx.draw_button(ui, ix, cur_ay, iw, 30.0, &pick_lbl, false, false, 12.0) && !pick_busy
                {
                    #[cfg(not(any(
                        target_os = "android",
                        target_os = "ios",
                        target_env = "ohos",
                        target_arch = "wasm32"
                    )))]
                    {
                        self.picking_chart.store(true, Ordering::SeqCst);
                        let flag = Arc::clone(&self.picking_chart);
                        std::thread::spawn(move || {
                            if let Some(path) = rfd::FileDialog::new()
                                .add_filter("Phira Chart", &["pez", "zip"])
                                .pick_file()
                            {
                                if let Err(err) = host_tournament_select_chart_from_zip(path) {
                                    push_director_toast(format!("赛事谱面加载失败: {err}"), ToastKind::Warn);
                                }
                            }
                            flag.store(false, Ordering::SeqCst);
                        });
                    }
                }
            }

            let start_lbl = if clients.is_empty() {
                "同步开打".to_string()
            } else {
                format!("同步开打 ({ready_cnt}/{})", clients.len())
            };
            if ctx.draw_button(
                ui,
                ix,
                cur_ay + 36.0,
                iw,
                33.0,
                &start_lbl,
                false,
                true,
                13.0,
            ) {
                if let Err(err) = host_tournament_start_all() {
                    push_director_toast(format!("无法同步开打: {err}"), ToastKind::Warn);
                }
            }
        } else {
            // ==================== NORMAL BROADCAST MODE (TABBED DOCK) ====================
            let queue_items = crate::meta_window::list_queue_items();
            let q_tab_lbl = if queue_items.is_empty() {
                "曲目队列".to_string()
            } else {
                format!("曲目队列 ({})", queue_items.len())
            };
            if ctx.draw_button(
                ui,
                ix,
                y,
                half_w,
                28.0,
                "导播控制",
                self.normal_tab == NormalDockTab::Control,
                false,
                12.5,
            ) {
                self.normal_tab = NormalDockTab::Control;
                self.queue_focus = QueueInputFocus::None;
            }
            if ctx.draw_button(
                ui,
                ix + half_w + 8.0,
                y,
                half_w,
                28.0,
                &q_tab_lbl,
                self.normal_tab == NormalDockTab::Queue,
                false,
                12.5,
            ) {
                self.normal_tab = NormalDockTab::Queue;
            }
            y += 38.0;

            if self.normal_tab == NormalDockTab::Queue {
                self.poll_queue_text_input();

                // Quick action: enqueue currently selected/playing chart
                ctx.draw_section_label(ui, ix, y + 8.0, "添加排队曲目", "");
                y += 24.0;

                if ctx.draw_button(
                    ui,
                    ix,
                    y,
                    iw,
                    29.0,
                    "+ 将当前选中 / 演奏曲目加入队列",
                    false,
                    true,
                    12.0,
                ) {
                    self.enqueue_current_chart();
                }
                y += 36.0;

                // Inline inputs: [#ID] [曲名] [+添加]
                let tag_w = 88.0;
                let add_w = 56.0;
                let title_w = (iw - tag_w - add_w - 10.0).max(80.0);
                let inp_h = 30.0;
                let tag_x = ix;
                let title_x = tag_x + tag_w + 5.0;
                let add_x = title_x + title_w + 5.0;

                let hov_tag = ctx.hovered(tag_x, y, tag_w, inp_h);
                let hov_title = ctx.hovered(title_x, y, title_w, inp_h);
                if ctx.clicked {
                    if hov_tag {
                        self.queue_focus = QueueInputFocus::Tag;
                    } else if hov_title {
                        self.queue_focus = QueueInputFocus::Title;
                    } else if !ctx.hovered(add_x, y, add_w, inp_h) {
                        self.queue_focus = QueueInputFocus::None;
                    }
                }

                let blink = ((get_time() * 2.2) as i64) % 2 == 0;
                let draw_input = |ui: &mut Ui, x: f32, w: f32, val: &str, placeholder: &str, focused: bool| {
                    ctx.draw_card(
                        ui,
                        x,
                        y,
                        w,
                        inp_h,
                        if focused {
                            Color::from_rgba(16, 30, 48, 228)
                        } else {
                            Color::from_rgba(10, 15, 25, 190)
                        },
                        if focused {
                            Color::from_rgba(98, 214, 255, 200)
                        } else {
                            Color::from_rgba(255, 255, 255, 28)
                        },
                    );
                    let display = if val.is_empty() && !focused {
                        placeholder.to_string()
                    } else if focused && blink {
                        format!("{val}|")
                    } else {
                        val.to_string()
                    };
                    let col = if val.is_empty() && !focused {
                        Color::from_rgba(126, 142, 166, 175)
                    } else {
                        WHITE
                    };
                    ui.text(display)
                        .pos(ctx.ux(x + 8.0), ctx.uy(y + inp_h * 0.5))
                        .anchor(0.0, 0.5)
                        .no_baseline()
                        .max_width(ctx.us((w - 14.0).max(12.0)))
                        .size(ctx.tsz(12.0))
                        .color(col)
                        .draw();
                };
                draw_input(
                    ui,
                    tag_x,
                    tag_w,
                    &self.queue_input_tag,
                    "#ID 选填",
                    self.queue_focus == QueueInputFocus::Tag,
                );
                draw_input(
                    ui,
                    title_x,
                    title_w,
                    &self.queue_input_title,
                    "输入曲名 (回车入队)",
                    self.queue_focus == QueueInputFocus::Title,
                );
                if ctx.draw_button(ui, add_x, y, add_w, inp_h, "添加", true, false, 12.0) {
                    self.submit_queue_input();
                }
                y += inp_h + 10.0;

                ui.fill_rect(ctx.rect(dx, y, dw, 1.0), Color::from_rgba(255, 255, 255, 18));
                y += 10.0;

                // Queue list header
                let q_hdr = format!("当前排队列表 ({} 首)", queue_items.len());
                ctx.draw_section_label(ui, ix, y + 8.0, &q_hdr, "PLM");
                y += 24.0;

                let bottom_bar_h = 44.0;
                let list_h = (dy + dh - y - bottom_bar_h).max(76.0);
                let row_h = 32.0;
                let row_gap = 4.0;
                let max_vis = ((list_h / (row_h + row_gap)).floor() as usize).max(1);

                if ctx.hovered(ix, y, iw, list_h) {
                    let (_, wy) = mouse_wheel();
                    if wy > 0.1 {
                        self.queue_scroll = self.queue_scroll.saturating_sub(1);
                    } else if wy < -0.1 && self.queue_scroll + max_vis < queue_items.len() {
                        self.queue_scroll += 1;
                    }
                }
                let max_scroll = queue_items.len().saturating_sub(max_vis);
                if self.queue_scroll > max_scroll {
                    self.queue_scroll = max_scroll;
                }

                if queue_items.is_empty() {
                    ctx.draw_card(
                        ui,
                        ix,
                        y,
                        iw,
                        list_h.min(120.0),
                        Color::from_rgba(12, 16, 26, 145),
                        Color::from_rgba(255, 255, 255, 16),
                    );
                    ui.text("暂无排队曲目")
                        .pos(ctx.ux(ix + iw * 0.5), ctx.uy(y + list_h.min(120.0) * 0.5))
                        .anchor(0.5, 0.5)
                        .no_baseline()
                        .size(ctx.tsz(12.0))
                        .color(Color::from_rgba(148, 163, 184, 210))
                        .draw();
                } else {
                    let mut ry = y;
                    let btn_sz = 22.0;
                    for (offset, (tag, title)) in queue_items
                        .iter()
                        .skip(self.queue_scroll)
                        .take(max_vis)
                        .enumerate()
                    {
                        let idx = self.queue_scroll + offset;
                        ctx.draw_card(
                            ui,
                            ix,
                            ry,
                            iw,
                            row_h,
                            Color::from_rgba(12, 18, 30, 175),
                            Color::from_rgba(255, 255, 255, 18),
                        );
                        let rcy = ry + row_h * 0.5;
                        ui.text(format!("{:02}", idx + 1))
                            .pos(ctx.ux(ix + 8.0), ctx.uy(rcy))
                            .anchor(0.0, 0.5)
                            .no_baseline()
                            .size(ctx.tsz(12.0))
                            .color(Color::from_rgba(104, 212, 255, 235))
                            .draw_using(&PGR_FONT);

                        let label = if tag.is_empty() {
                            title.clone()
                        } else {
                            format!("{tag}  {title}")
                        };
                        let text_x = ix + 30.0;
                        let btns_total_w = btn_sz * 3.0 + 14.0;
                        ui.text(label)
                            .pos(ctx.ux(text_x), ctx.uy(rcy))
                            .anchor(0.0, 0.5)
                            .no_baseline()
                            .max_width(ctx.us((iw - 34.0 - btns_total_w).max(40.0)))
                            .size(ctx.tsz(12.0))
                            .color(Color::from_rgba(240, 246, 255, 248))
                            .draw();

                        let del_x = ix + iw - btn_sz - 5.0;
                        let dn_x = del_x - btn_sz - 3.0;
                        let up_x = dn_x - btn_sz - 3.0;
                        let by = rcy - btn_sz * 0.5;

                        if ctx.draw_button(ui, up_x, by, btn_sz, btn_sz, "↑", false, false, 11.0) {
                            crate::meta_window::move_queue_item(idx, -1);
                        }
                        if ctx.draw_button(ui, dn_x, by, btn_sz, btn_sz, "↓", false, false, 11.0) {
                            crate::meta_window::move_queue_item(idx, 1);
                        }
                        if ctx.draw_button(ui, del_x, by, btn_sz, btn_sz, "×", false, false, 12.0) {
                            crate::meta_window::remove_queue_item(idx);
                            push_director_toast(format!("已从排队移出: {title}"), ToastKind::Info);
                        }
                        ry += row_h + row_gap;
                    }
                }

                // Bottom batch controls: [下一首 (移出队首)] & [清空队列]
                let foot_y = dy + dh - 40.0;
                if ctx.draw_button(ui, ix, foot_y, half_w, 30.0, "下一首 (移出队首)", false, false, 12.0)
                {
                    if let Some((_, popped)) = crate::meta_window::pop_front_queue_item() {
                        push_director_toast(format!("已切出队首曲目: {popped}"), ToastKind::Ok);
                    } else {
                        push_director_toast("队列为空", ToastKind::Info);
                    }
                }
                if ctx.draw_button(
                    ui,
                    ix + half_w + 8.0,
                    foot_y,
                    half_w,
                    30.0,
                    "清空全部队列",
                    false,
                    false,
                    12.0,
                ) {
                    if !queue_items.is_empty() {
                        crate::meta_window::clear_queue();
                        push_director_toast("已清空曲目排队列表", ToastKind::Info);
                    }
                }
            } else {
            // ==================== NORMAL TAB 1: DIRECTOR CONTROLS ====================
            self.queue_focus = QueueInputFocus::None;
            while get_char_pressed().is_some() {}
            ctx.draw_section_label(ui, ix, y + 8.0, "连接与 WebLive", "");
            y += 25.0;

            ctx.draw_card(
                ui,
                ix,
                y,
                iw,
                54.0,
                Color::from_rgba(12, 17, 28, 165),
                Color::from_rgba(255, 255, 255, 20),
            );
            if let Some(peer) = get_connected_peer() {
                ui.fill_circle(
                    ctx.ux(ix + 14.0),
                    ctx.uy(y + 17.0),
                    ctx.us(3.6),
                    Color::from_rgba(84, 238, 156, 248),
                );
                ui.text(format!("已连接平板  {peer}"))
                    .pos(ctx.ux(ix + 25.0), ctx.uy(y + 17.0))
                    .anchor(0.0, 0.5)
                    .no_baseline()
                    .size(ctx.tsz(12.5))
                    .color(Color::from_rgba(122, 244, 174, 248))
                    .draw_using(&BOLD_FONT);

                let sub = match (get_peer_status(), get_peer_status_tag()) {
                    (Some(s), Some(t)) if !s.trim().is_empty() => format!("{s}  {t}"),
                    (Some(s), None) if !s.trim().is_empty() => s,
                    _ => "实时镜像就绪".to_string(),
                };
                ui.text(sub)
                    .pos(ctx.ux(ix + 25.0), ctx.uy(y + 38.0))
                    .anchor(0.0, 0.5)
                    .no_baseline()
                    .max_width(ctx.us(iw - 34.0))
                    .size(ctx.tsz(11.5))
                    .color(Color::from_rgba(186, 202, 224, 230))
                    .draw();
            } else {
                ui.fill_circle(
                    ctx.ux(ix + 14.0),
                    ctx.uy(y + 17.0),
                    ctx.us(3.6),
                    Color::from_rgba(255, 210, 96, 245),
                );
                ui.text("等待设备连接")
                    .pos(ctx.ux(ix + 25.0), ctx.uy(y + 17.0))
                    .anchor(0.0, 0.5)
                    .no_baseline()
                    .size(ctx.tsz(12.5))
                    .color(Color::from_rgba(255, 218, 120, 245))
                    .draw_using(&BOLD_FONT);
                ui.text(format!("本机局域网 IP: {}", self.lan_ip))
                    .pos(ctx.ux(ix + 25.0), ctx.uy(y + 38.0))
                    .anchor(0.0, 0.5)
                    .no_baseline()
                    .size(ctx.tsz(11.5))
                    .color(Color::from_rgba(156, 172, 196, 220))
                    .draw();
            }
            y += 60.0;

            let web_url = format!("http://{}:{}", self.lan_ip, crate::weblive::WEBLIVE_PORT);
            if ctx.draw_button(
                ui,
                ix,
                y,
                iw,
                27.0,
                &format!("WebLive: {web_url}  (点击复制)"),
                false,
                false,
                11.5,
            ) {
                copy_text_to_clipboard(&web_url);
                push_director_toast(format!("已复制 WebLive 地址: {web_url}"), ToastKind::Ok);
            }
            y += 38.0;

            // Offload & render toggles
            ctx.draw_section_label(ui, ix, y + 8.0, "渲染与卸载", "");
            y += 25.0;

            let sh = host_shader_enabled();
            let sh_lbl = if sh { "屏元着色器: 开" } else { "屏元着色器: 关" };
            if ctx.draw_button(ui, ix, y, iw, 30.0, sh_lbl, sh, false, 12.0) {
                let next = toggle_host_shader_enabled();
                push_director_toast(
                    if next { "屏元着色器已开启" } else { "屏元着色器已关闭" },
                    if next { ToastKind::Ok } else { ToastKind::Info },
                );
            }
            y += 36.0;

            let ao = host_audio_offload();
            let ao_lbl = if ao { "音频卸载: 开" } else { "音频卸载: 关" };
            if ctx.draw_button(ui, ix, y, iw, 30.0, ao_lbl, ao, false, 12.0) {
                let next = toggle_host_audio_offload();
                push_director_toast(
                    if next { "音频卸载已开启" } else { "音频卸载已关闭" },
                    if next { ToastKind::Ok } else { ToastKind::Info },
                );
            }
            y += 40.0;

            // Audio output device & volume controls (supports hover scroll wheel & click-to-mute!)
            ctx.draw_section_label(ui, ix, y + 8.0, "音频输出", "");
            if ctx.draw_button(ui, ix + iw - 48.0, y - 3.0, 48.0, 22.0, "刷新", false, false, 11.0)
            {
                #[cfg(not(any(target_os = "android", target_env = "ohos", target_arch = "wasm32")))]
                {
                    self.audio_devices = list_output_audio_devices();
                }
                push_director_toast(
                    format!("已刷新输出设备（共 {} 个）", self.audio_devices.len()),
                    ToastKind::Info,
                );
            }
            y += 25.0;

            let prefs = get_host_audio_prefs();
            let dev_name = prefs.output_device.as_deref().unwrap_or("系统默认输出设备");
            if ctx.draw_button(ui, ix, y, 28.0, 28.0, "<", false, false, 13.0) {
                self.cycle_audio_device(-1);
            }
            ctx.draw_card(
                ui,
                ix + 32.0,
                y,
                iw - 64.0,
                28.0,
                Color::from_rgba(12, 17, 28, 165),
                Color::from_rgba(255, 255, 255, 18),
            );
            ui.text(dev_name)
                .pos(ctx.ux(ix + iw * 0.5), ctx.uy(y + 14.0))
                .anchor(0.5, 0.5)
                .no_baseline()
                .max_width(ctx.us(iw - 78.0))
                .size(ctx.tsz(11.5))
                .color(Color::from_rgba(176, 218, 252, 242))
                .draw();
            if ctx.draw_button(ui, ix + iw - 28.0, y, 28.0, 28.0, ">", false, false, 13.0) {
                self.cycle_audio_device(1);
            }
            y += 35.0;

            // Music Volume & SFX Volume steppers (hover scroll wheel ±5%, click value to mute/unmute)
            let (_, wheel_y) = mouse_wheel();
            let draw_vol_row = |ui: &mut Ui, ry: f32, label: &str, val: f32| -> (f32, bool) {
                ui.text(label)
                    .pos(ctx.ux(ix + 2.0), ctx.uy(ry + 13.0))
                    .anchor(0.0, 0.5)
                    .no_baseline()
                    .size(ctx.tsz(12.0))
                    .color(Color::from_rgba(210, 222, 240, 238))
                    .draw();
                let mut delta = 0.0f32;
                if ctx.draw_button(ui, ix + iw - 110.0, ry, 28.0, 26.0, "-", false, false, 14.0) {
                    delta -= 0.1;
                }
                let val_x = ix + iw - 80.0;
                let val_w = 50.0;
                let hov_val = ctx.hovered(val_x, ry, val_w, 26.0);
                if hov_val {
                    ui.fill_rect(ctx.rect(val_x, ry, val_w, 26.0), Color::from_rgba(255, 255, 255, 18));
                }
                let val_txt = if val <= 0.001 {
                    "静音".to_string()
                } else {
                    format!("{:.0}%", val * 100.0)
                };
                ui.text(val_txt)
                    .pos(ctx.ux(ix + iw - 55.0), ctx.uy(ry + 13.0))
                    .anchor(0.5, 0.5)
                    .no_baseline()
                    .size(ctx.tsz(12.5))
                    .color(if val <= 0.001 {
                        Color::from_rgba(255, 148, 148, 240)
                    } else {
                        WHITE
                    })
                    .draw_using(&PGR_FONT);
                if ctx.draw_button(ui, ix + iw - 28.0, ry, 28.0, 26.0, "+", false, false, 14.0) {
                    delta += 0.1;
                }
                if ctx.hovered(ix, ry, iw, 26.0) && wheel_y.abs() > 0.1 {
                    delta += if wheel_y > 0.0 { 0.05 } else { -0.05 };
                }
                (delta, hov_val && ctx.clicked)
            };

            let (dm, mute_m) = draw_vol_row(ui, y, "音乐音量", prefs.music_volume);
            if mute_m {
                if prefs.music_volume > 0.001 {
                    self.saved_music_vol = prefs.music_volume;
                    set_host_audio_prefs(|p| p.music_volume = 0.0);
                } else {
                    let restore = self.saved_music_vol.clamp(0.1, 1.5);
                    set_host_audio_prefs(|p| p.music_volume = restore);
                }
            } else if dm.abs() > 1e-4 {
                set_host_audio_prefs(|p| {
                    p.music_volume = ((p.music_volume * 20.0).round() / 20.0 + dm).clamp(0.0, 1.5);
                });
            }
            y += 31.0;

            let (ds, mute_s) = draw_vol_row(ui, y, "打击音效", prefs.sfx_volume);
            if mute_s {
                if prefs.sfx_volume > 0.001 {
                    self.saved_sfx_vol = prefs.sfx_volume;
                    set_host_audio_prefs(|p| p.sfx_volume = 0.0);
                } else {
                    let restore = self.saved_sfx_vol.clamp(0.1, 1.5);
                    set_host_audio_prefs(|p| p.sfx_volume = restore);
                }
            } else if ds.abs() > 1e-4 {
                set_host_audio_prefs(|p| {
                    p.sfx_volume = ((p.sfx_volume * 20.0).round() / 20.0 + ds).clamp(0.0, 1.5);
                });
            }

            // Bottom Offline Render entry button
            let off_y = (dy + dh - 44.0).max(y + 34.0);
            if off_y + 32.0 <= dy + dh - 6.0
                && ctx.draw_button(
                    ui,
                    ix,
                    off_y,
                    iw,
                    32.0,
                    "离线渲染",
                    false,
                    false,
                    12.5,
                )
            {
                request_open_offline_render();
            }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct LayoutCtx {
    win_w: f32,
    top: f32,
    dpi: f32,
    lw: f32,
    mx: f32,
    my: f32,
    clicked: bool,
}

impl LayoutCtx {
    #[inline]
    fn ux(&self, lx: f32) -> f32 {
        -1.0 + (lx * self.dpi) * (2.0 / self.win_w)
    }
    #[inline]
    fn inv_ux(&self, ux_val: f32) -> f32 {
        ((ux_val + 1.0) * 0.5 * self.win_w) / self.dpi
    }
    #[inline]
    fn uy(&self, ly: f32) -> f32 {
        -self.top + (ly * self.dpi) * (2.0 / self.win_w)
    }
    #[inline]
    fn us(&self, lv: f32) -> f32 {
        (lv * self.dpi) * (2.0 / self.win_w)
    }
    #[inline]
    fn rect(&self, lx: f32, ly: f32, lw: f32, lh: f32) -> Rect {
        Rect::new(self.ux(lx), self.uy(ly), self.us(lw), self.us(lh))
    }
    #[inline]
    fn tsz(&self, px: f32) -> f32 {
        // Gentle +1.5px readability lift at 100% scaling so CJK strokes stay crisp & well-separated
        ((px + 1.5) * self.dpi) / (0.04 * self.win_w)
    }
    #[inline]
    fn hovered(&self, lx: f32, ly: f32, lw: f32, lh: f32) -> bool {
        self.mx >= lx && self.mx < lx + lw && self.my >= ly && self.my < ly + lh
    }

    fn stroke_box(&self, ui: &mut Ui, x: f32, y: f32, w: f32, h: f32, t: f32, col: Color) {
        ui.fill_rect(self.rect(x, y, w, t), col);
        ui.fill_rect(self.rect(x, y + h - t, w, t), col);
        ui.fill_rect(self.rect(x, y + t, t, (h - t * 2.0).max(0.0)), col);
        ui.fill_rect(self.rect(x + w - t, y + t, t, (h - t * 2.0).max(0.0)), col);
    }

    fn draw_card(&self, ui: &mut Ui, x: f32, y: f32, w: f32, h: f32, bg: Color, border: Color) {
        ui.fill_rect(self.rect(x, y, w, h), bg);
        self.stroke_box(ui, x, y, w, h, 1.0, border);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_slanted_bar(
        &self,
        ui: &mut Ui,
        x: f32,
        top_y: f32,
        bot_y: f32,
        bar_w: f32,
        skew: f32,
        col: Color,
    ) {
        let mut b = ui.builder(col);
        b.add(self.ux(x + skew), self.uy(top_y));
        b.add(self.ux(x + skew + bar_w), self.uy(top_y));
        b.add(self.ux(x + bar_w), self.uy(bot_y));
        b.add(self.ux(x), self.uy(bot_y));
        b.triangle(0, 1, 2);
        b.triangle(0, 2, 3);
        b.commit();
    }

    fn draw_diag_cross(&self, ui: &mut Ui, cx: f32, cy: f32, half: f32, thick: f32, col: Color) {
        let ht = thick * 0.5 * 0.7071;
        let seg = |x0: f32, y0: f32, x1: f32, y1: f32, nx: f32, ny: f32| {
            let mut b = ui.builder(col);
            b.add(self.ux(x0 - nx), self.uy(y0 - ny));
            b.add(self.ux(x0 + nx), self.uy(y0 + ny));
            b.add(self.ux(x1 + nx), self.uy(y1 + ny));
            b.add(self.ux(x1 - nx), self.uy(y1 - ny));
            b.triangle(0, 1, 2);
            b.triangle(0, 2, 3);
            b.commit();
        };
        seg(cx - half, cy - half, cx + half, cy + half, -ht, ht);
        seg(cx + half, cy - half, cx - half, cy + half, ht, ht);
    }

    fn draw_section_label(&self, ui: &mut Ui, x: f32, cy: f32, title: &str, right_tag: &str) {
        self.draw_slanted_bar(
            ui,
            x,
            cy - 6.5,
            cy + 6.5,
            3.0,
            4.0,
            Color::from_rgba(72, 210, 255, 245),
        );
        ui.text(title)
            .pos(self.ux(x + 12.0), self.uy(cy))
            .anchor(0.0, 0.5)
            .no_baseline()
            .size(self.tsz(13.0))
            .color(Color::from_rgba(240, 246, 255, 248))
            .draw_using(&BOLD_FONT);
        if !right_tag.is_empty() {
            ui.text(right_tag)
                .pos(self.ux(self.lw - 28.0), self.uy(cy))
                .anchor(1.0, 0.5)
                .no_baseline()
                .size(self.tsz(10.5))
                .color(Color::from_rgba(136, 152, 178, 200))
                .draw_using(&PGR_FONT);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_button(
        &self,
        ui: &mut Ui,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: &str,
        active: bool,
        primary_emerald: bool,
        font_px: f32,
    ) -> bool {
        let hov = self.hovered(x, y, w, h);
        let (bg, border, txt_col) = if primary_emerald {
            (
                if hov {
                    Color::from_rgba(48, 196, 122, 238)
                } else {
                    Color::from_rgba(38, 168, 102, 222)
                },
                Color::from_rgba(128, 246, 182, 165),
                WHITE,
            )
        } else if active {
            (
                if hov {
                    Color::from_rgba(44, 152, 218, 165)
                } else {
                    Color::from_rgba(34, 128, 192, 142)
                },
                Color::from_rgba(112, 218, 255, 168),
                Color::from_rgba(246, 252, 255, 255),
            )
        } else {
            (
                if hov {
                    Color::from_rgba(255, 255, 255, 32)
                } else {
                    Color::from_rgba(16, 22, 34, 175)
                },
                Color::from_rgba(255, 255, 255, if hov { 52 } else { 22 }),
                Color::from_rgba(214, 226, 244, 242),
            )
        };
        self.draw_card(ui, x, y, w, h, bg, border);
        ui.text(label)
            .pos(self.ux(x + w * 0.5), self.uy(y + h * 0.5))
            .anchor(0.5, 0.5)
            .no_baseline()
            .max_width(self.us((w - 14.0).max(10.0)))
            .size(self.tsz(font_px))
            .color(txt_col)
            .draw();
        hov && self.clicked
    }
}
