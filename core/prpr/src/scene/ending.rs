prpr_l10n::tl_file!("ending");

use super::{draw_background, game::SimpleRecord, loading::UploadFn, NextScene, Scene};
use crate::{
    config::{Config, Mods},
    core::{BOLD_FONT, PGR_FONT},
    ext::{create_audio_manger, rect_shadow, semi_black, semi_white, RectExt, SafeTexture, ScaleType},
    info::ChartInfo,
    judge::{icon_index, PlayResult},
    scene::show_message,
    task::Task,
    time::TimeManager,
    ui::{button_hit, clip_sector, DRectButton, Dialog, MessageHandle, RectButton, Ui},
};
use anyhow::Result;
use macroquad::prelude::*;
use sasa::{AudioClip, AudioManager, Music, MusicParams};
use serde::Deserialize;
use std::{cell::RefCell, ops::DerefMut};

#[derive(Deserialize)]
pub struct RecordUpdateState {
    pub best: bool,
    pub improvement: u32,
    pub gain_exp: f32,
    pub new_rks: Option<f32>,
}

pub struct EndingScene {
    background: SafeTexture,
    illustration: SafeTexture,
    player: SafeTexture,
    icons: [SafeTexture; 8],
    icon_retry: SafeTexture,
    icon_proceed: SafeTexture,
    mod_icons: [SafeTexture; 7],
    target: Option<RenderTarget>,
    audio: AudioManager,
    bgm: Music,

    info: ChartInfo,
    result: PlayResult,
    player_name: String,
    player_rks: Option<f32>,
    autoplay: bool,
    use_keyboard: bool,
    speed: f32,
    mods: Mods,
    next: u8, // 0 -> none, 1 -> pop, 2 -> exit
    update_state: Option<RecordUpdateState>,
    rated: bool,

    upload_fn: Option<UploadFn>,
    upload_task: Option<(Task<Result<RecordUpdateState>>, MessageHandle)>,
    record_data: Option<Vec<u8>>,
    best_record: Option<SimpleRecord>,

    btn_retry: DRectButton,
    btn_proceed: DRectButton,
    btn_detail: RectButton,
    detail_mode: bool,

    tr_start: f32,

    avg_fps: Option<f32>,

    tournament_snapshot: Option<crate::mirror::TournamentSettlementSnapshot>,
    tournament_applied_slot: Option<u8>,
    tournament_last_refresh: f32,
    btn_tournament_seats: [RectButton; 8],
}

impl EndingScene {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        background: SafeTexture,
        illustration: SafeTexture,
        player: SafeTexture,
        icons: [SafeTexture; 8],
        icon_retry: SafeTexture,
        icon_proceed: SafeTexture,
        mod_icons: [SafeTexture; 7],
        info: ChartInfo,
        result: PlayResult,
        config: &Config,
        bgm: AudioClip,
        upload_fn: Option<UploadFn>,
        player_rks: Option<f32>,
        historic_best: u32,
        record_data: Option<Vec<u8>>,
        best_record: Option<SimpleRecord>,
        avg_fps: Option<f32>,
    ) -> Result<Self> {
        let mut audio = create_audio_manger(config)?;
        let bgm = audio.create_music(
            bgm,
            MusicParams {
                amplifier: config.volume_music,
                loop_mix_time: 0.,
                ..Default::default()
            },
        )?;
        let upload_task = upload_fn
            .as_ref()
            .and_then(|f| record_data.clone().map(|data| (f(data), show_message(tl!("uploading")).handle())));
        Ok(Self {
            background,
            illustration,
            player,
            icons,
            icon_retry,
            icon_proceed,
            mod_icons,
            target: None,
            audio,
            bgm,
            update_state: if upload_task.is_some() {
                None
            } else {
                let (best, improvement) = if result.score > historic_best {
                    (true, result.score - historic_best)
                } else {
                    (false, 0)
                };
                Some(RecordUpdateState {
                    best,
                    improvement,
                    gain_exp: 0.,
                    new_rks: None,
                })
            },
            rated: upload_task.is_some(),

            info,
            result,
            player_name: config.player_name.clone(),
            player_rks,
            autoplay: config.autoplay(),
            use_keyboard: config.use_keyboard,
            speed: config.speed,
            mods: config.mods,
            next: 0,

            upload_fn,
            upload_task,
            record_data,
            best_record,
            detail_mode: false,

            btn_retry: DRectButton::new(),
            btn_proceed: DRectButton::new(),
            btn_detail: RectButton::new(),

            tr_start: f32::NAN,

            avg_fps,

            tournament_snapshot: None,
            tournament_applied_slot: None,
            tournament_last_refresh: -10.0,
            btn_tournament_seats: std::array::from_fn(|_| RectButton::new()),
        })
    }

    fn sync_tournament_settlement(&mut self, now_t: f32, force: bool) {
        if !crate::mirror::host_tournament_mode() {
            return;
        }
        let wanted = crate::mirror::get_active_hub_slot();
        let slot_changed = self.tournament_applied_slot != Some(wanted);
        if !force && !slot_changed && (now_t - self.tournament_last_refresh) < 0.45 {
            return;
        }
        self.tournament_last_refresh = now_t;
        if let Some(snap) = crate::mirror::compute_tournament_settlement(wanted) {
            let act = &snap.active;
            self.result = PlayResult {
                score: act.score,
                accuracy: act.accuracy,
                max_combo: act.max_combo,
                num_of_notes: act.num_of_notes,
                counts: act.counts,
                early: act.early,
                late: act.late,
                std: act.std_ms / 1000.0,
                early_kind: act.early_kind,
                late_kind: act.late_kind,
            };
            if slot_changed || force {
                crate::track_window::rebuild_from_judgements(
                    snap.track_length,
                    act.score,
                    &snap.active_track_judgements,
                );
                crate::track_window::enter_tournament_ending_summary(
                    crate::track_window::TournamentEndingMeta {
                        seat: act.seat,
                        round_rank: act.round_rank,
                        total_players: snap.standings.len(),
                        gap_to_first: act.gap_to_first,
                    },
                    act.score,
                    act.accuracy as f32,
                    act.max_combo,
                    act.num_of_notes,
                    act.counts,
                    act.early,
                    act.late,
                );
            }
            self.tournament_applied_slot = Some(snap.active_slot);
            self.tournament_snapshot = Some(snap);
        }
    }

    fn render_tournament_stage(&mut self, ui: &mut Ui, top: f32) {
        let Some(snap) = self.tournament_snapshot.clone() else {
            return;
        };
        let sr = ui.screen_rect();
        ui.fill_rect(sr, Color::from_rgba(6, 10, 18, 96));

        let jm_str = match crate::mirror::host_tournament_judge_mode() {
            crate::config::JudgeMode::Default => "默认",
            crate::config::JudgeMode::Phigros => "Phigros",
            crate::config::JudgeMode::Challenge => "课题模式",
        };

        // Top Header Ribbon
        let top_y = -top + 0.076;
        ui.text("/")
            .pos(-0.92, top_y)
            .anchor(0.0, 0.5)
            .no_baseline()
            .size(0.64)
            .color(Color::from_rgba(88, 214, 255, 255))
            .draw_using(&BOLD_FONT);
        let hdr_r = ui
            .text("Phira Live")
            .pos(-0.88, top_y)
            .anchor(0.0, 0.5)
            .no_baseline()
            .size(0.62)
            .color(WHITE)
            .draw_using(&BOLD_FONT);
        let match_sum = crate::tournament::get_match_summary();
        let series_lbl = if match_sum.format.is_bo() {
            let mut s = format!(
                "  ·  {}  {} {} : {} {}",
                match_sum.format.label(),
                match_sum.red_name,
                match_sum.red_wins,
                match_sum.blue_wins,
                match_sum.blue_name
            );
            if match_sum.red_wins >= match_sum.target_wins {
                s.push_str(&format!(" ({}完胜)", match_sum.red_name));
            } else if match_sum.blue_wins >= match_sum.target_wins {
                s.push_str(&format!(" ({}完胜)", match_sum.blue_name));
            } else if match_sum.target_wins >= 2
                && (match_sum.red_wins + 1 == match_sum.target_wins
                    || match_sum.blue_wins + 1 == match_sum.target_wins)
            {
                s.push_str(" (赛点)");
            }
            s
        } else {
            String::new()
        };
        ui.text(format!("·  结算  ·  {jm_str}{series_lbl}"))
            .pos(hdr_r.right() + 0.024, top_y)
            .anchor(0.0, 0.5)
            .no_baseline()
            .size(0.35)
            .color(Color::from_rgba(168, 216, 255, 238))
            .draw_using(&BOLD_FONT);

        let song_tag = match self.info.id {
            Some(id) => format!("{}  ·  #{id}  ·  {}", self.info.name, self.info.level),
            None => format!("{}  ·  {}", self.info.name, self.info.level),
        };
        ui.text(song_tag)
            .pos(0.92, top_y)
            .anchor(1.0, 0.5)
            .no_baseline()
            .size(0.38)
            .max_width(0.95)
            .color(Color::from_rgba(232, 240, 255, 242))
            .draw_using(&BOLD_FONT);

        // ===== LEFT HERO PANEL: Inspected Active Seat =====
        let act = &snap.active;
        let is_leader = act.round_rank == 1;
        let accent_col = if is_leader {
            Color::from_rgba(255, 218, 96, 255)
        } else {
            Color::from_rgba(84, 214, 255, 255)
        };

        let hero = Rect::new(-0.92, -0.56, 1.15, 1.18);
        ui.fill_rect(hero, Color::from_rgba(8, 13, 24, 202));
        ui.fill_rect(
            Rect::new(hero.x, hero.y, hero.w, 0.004),
            Color::from_rgba(255, 255, 255, 44),
        );
        ui.fill_rect(
            Rect::new(hero.x, hero.bottom() - 0.004, hero.w, 0.004),
            Color::from_rgba(255, 255, 255, 28),
        );
        ui.fill_rect(Rect::new(hero.x, hero.y, 0.009, hero.h), accent_col);

        // Framed Chart Cover Art inside Hero Top-Left
        let cov = Rect::new(-0.87, -0.51, 0.43, 0.25);
        ui.fill_rect(
            Rect::new(cov.x - 0.004, cov.y - 0.004, cov.w + 0.008, cov.h + 0.008),
            Color::from_rgba(255, 255, 255, 48),
        );
        ui.fill_rect(cov, (*self.illustration, cov, ScaleType::CropCenter, WHITE));

        // Seat + Rank + IP + Total Score (concise, zero filler)
        let bx0 = -0.40;
        let seat_pill = Rect::new(bx0, -0.51, 0.12, 0.074);
        ui.fill_rect(
            seat_pill,
            if is_leader {
                Color::from_rgba(128, 96, 22, 215)
            } else {
                Color::from_rgba(24, 88, 138, 215)
            },
        );
        ui.text(act.seat.to_string())
            .pos(seat_pill.center().x, seat_pill.center().y)
            .anchor(0.5, 0.5)
            .no_baseline()
            .size(0.42)
            .color(WHITE)
            .draw_using(&PGR_FONT);

        let rk_txt = if is_leader {
            "#1".to_string()
        } else {
            format!("#{}   -{:07}", act.round_rank, act.gap_to_first)
        };
        ui.text(rk_txt)
            .pos(seat_pill.right() + 0.024, seat_pill.center().y)
            .anchor(0.0, 0.5)
            .no_baseline()
            .size(0.40)
            .color(accent_col)
            .draw_using(&PGR_FONT);

        let act_label = if !act.player_name.trim().is_empty() {
            if act.team > 0 {
                format!("{}  ·  {}", act.player_name, crate::tournament::team_label(act.team))
            } else {
                act.player_name.clone()
            }
        } else if act.team > 0 {
            format!("{}  ·  {}", act.peer_ip, crate::tournament::team_label(act.team))
        } else {
            act.peer_ip.clone()
        };
        let act_name_col = match act.team {
            1 => Color::from_rgba(255, 162, 174, 248),
            2 => Color::from_rgba(148, 212, 255, 248),
            _ => Color::from_rgba(214, 228, 248, 245),
        };
        ui.text(act_label)
            .pos(bx0, -0.385)
            .anchor(0.0, 0.5)
            .no_baseline()
            .size(0.34)
            .max_width(0.58)
            .color(act_name_col)
            .draw_using(&BOLD_FONT);

        ui.text(format!(
            "总分 {:07}  (#{})",
            act.total_score, act.total_rank
        ))
        .pos(bx0, -0.305)
        .anchor(0.0, 0.5)
        .no_baseline()
        .size(0.32)
        .color(Color::from_rgba(138, 216, 255, 238))
        .draw_using(&BOLD_FONT);

        ui.fill_rect(
            Rect::new(-0.87, -0.225, 1.05, 0.003),
            Color::from_rgba(255, 255, 255, 26),
        );

        // Giant 7-Digit Score + Phira Grade Icon
        ui.text(format!("{:07}", act.score))
            .pos(-0.87, -0.075)
            .anchor(0.0, 0.5)
            .no_baseline()
            .size(1.18)
            .color(WHITE)
            .draw_using(&PGR_FONT);

        let is_fc = act.max_combo == act.num_of_notes && act.num_of_notes > 0;
        let grade_tex = &self.icons[icon_index(act.score, is_fc)];
        let grade_r = Rect::new(0.055, -0.078, 0.0, 0.0).feather(0.115);
        ui.fill_rect(grade_r, (**grade_tex, grade_r, ScaleType::Fit, WHITE));

        // 2 Core Non-Redundant Metrics (ACC & MAX COMBO; STD/AVG live exclusively in PLT above!)
        let strip_y = 0.065;
        let strip_w = 1.05;
        let half_col_w = (strip_w - 0.020) * 0.5;
        let metrics = [
            (
                "准度",
                format!("{:.2}%", act.accuracy * 100.0),
                WHITE,
            ),
            (
                "最大连击",
                format!("{} / {}", act.max_combo, act.num_of_notes),
                if act.counts[0] == act.num_of_notes {
                    Color::from_rgba(255, 224, 108, 255)
                } else if is_fc {
                    Color::from_rgba(104, 224, 255, 255)
                } else {
                    WHITE
                },
            ),
        ];
        for (mi, (m_lbl, m_val, m_col)) in metrics.into_iter().enumerate() {
            let mx = -0.87 + mi as f32 * (half_col_w + 0.020);
            let mr = Rect::new(mx, strip_y, half_col_w, 0.165);
            ui.fill_rect(mr, Color::from_rgba(14, 22, 38, 190));
            ui.fill_rect(
                Rect::new(mr.x, mr.y, mr.w, 0.003),
                Color::from_rgba(255, 255, 255, 24),
            );
            ui.text(m_lbl)
                .pos(mr.x + 0.024, mr.y + 0.042)
                .anchor(0.0, 0.5)
                .no_baseline()
                .size(0.28)
                .color(Color::from_rgba(148, 176, 212, 225))
                .draw_using(&BOLD_FONT);
            ui.text(m_val)
                .pos(mr.x + 0.024, mr.y + 0.112)
                .anchor(0.0, 0.5)
                .no_baseline()
                .size(0.46)
                .color(m_col)
                .draw_using(&PGR_FONT);
        }

        // 4 Judgement Breakdown Cards (PERFECT / GOOD / BAD / MISS)
        let col_w = (strip_w - 0.045) / 4.0;
        let j_y = 0.265;
        let j_specs = [
            ("PERFECT", 0usize, Color::from_rgba(255, 222, 108, 255)),
            ("GOOD", 1usize, Color::from_rgba(104, 214, 255, 255)),
            ("BAD", 2usize, Color::from_rgba(255, 168, 92, 255)),
            ("MISS", 3usize, Color::from_rgba(255, 102, 128, 255)),
        ];
        for (ji, (j_lbl, idx, j_col)) in j_specs.into_iter().enumerate() {
            let jx = -0.87 + ji as f32 * (col_w + 0.015);
            let jr = Rect::new(jx, j_y, col_w, 0.295);
            ui.fill_rect(jr, Color::from_rgba(14, 22, 38, 196));
            ui.fill_rect(Rect::new(jr.x, jr.y, jr.w, 0.006), j_col);

            ui.text(j_lbl)
                .pos(jr.x + 0.018, jr.y + 0.044)
                .anchor(0.0, 0.5)
                .no_baseline()
                .size(0.26)
                .color(j_col)
                .draw_using(&PGR_FONT);

            ui.text(format!("{}", act.counts[idx]))
                .pos(jr.x + 0.018, jr.y + 0.138)
                .anchor(0.0, 0.5)
                .no_baseline()
                .size(0.58)
                .color(WHITE)
                .draw_using(&PGR_FONT);

            if idx < 3 {
                let el_txt = format!("-{} / +{}", act.early_kind[idx], act.late_kind[idx]);
                ui.text(el_txt)
                    .pos(jr.x + 0.018, jr.y + 0.238)
                    .anchor(0.0, 0.5)
                    .no_baseline()
                    .size(0.27)
                    .color(Color::from_rgba(176, 204, 236, 228))
                    .draw_using(&PGR_FONT);
            }
        }

        // ===== RIGHT PANEL: Multi-Player Round Standings =====
        let board = Rect::new(0.27, -0.56, 0.65, 1.18);
        ui.fill_rect(board, Color::from_rgba(8, 13, 24, 202));
        ui.fill_rect(
            Rect::new(board.x, board.y, board.w, 0.004),
            Color::from_rgba(255, 255, 255, 44),
        );
        ui.fill_rect(
            Rect::new(board.x, board.bottom() - 0.004, board.w, 0.004),
            Color::from_rgba(255, 255, 255, 28),
        );

        ui.text("/ 排名")
            .pos(board.x + 0.032, board.y + 0.056)
            .anchor(0.0, 0.5)
            .no_baseline()
            .size(0.38)
            .color(WHITE)
            .draw_using(&BOLD_FONT);

        ui.fill_rect(
            Rect::new(board.x + 0.028, board.y + 0.105, board.w - 0.056, 0.003),
            Color::from_rgba(255, 255, 255, 24),
        );

        let vis_n = snap.standings.len().min(8);
        let list_top = board.y + 0.128;
        let avail_h = (board.bottom() - 0.03 - list_top).max(0.2);
        let row_gap = 0.016;
        let row_h = ((avail_h - row_gap * (vis_n.saturating_sub(1) as f32)) / vis_n.max(1) as f32)
            .clamp(0.105, 0.148);

        for (i, p) in snap.standings.iter().take(8).enumerate() {
            let ry = list_top + i as f32 * (row_h + row_gap);
            let rr = Rect::new(board.x + 0.028, ry, board.w - 0.056, row_h);
            self.btn_tournament_seats[i].set(ui, rr);
            let is_sel = p.slot == snap.active_slot;

            let bg_col = if is_sel {
                Color::from_rgba(28, 102, 162, 178)
            } else {
                Color::from_rgba(14, 22, 38, 182)
            };
            ui.fill_rect(rr, bg_col);
            if is_sel {
                ui.fill_rect(
                    Rect::new(rr.x, rr.y, rr.w, 0.004),
                    Color::from_rgba(104, 224, 255, 235),
                );
                ui.fill_rect(
                    Rect::new(rr.x, rr.bottom() - 0.004, rr.w, 0.004),
                    Color::from_rgba(104, 224, 255, 195),
                );
            }

            let rk_bar = match p.round_rank {
                1 => Color::from_rgba(255, 218, 92, 255),
                2 => Color::from_rgba(168, 214, 248, 255),
                3 => Color::from_rgba(236, 166, 108, 255),
                _ => Color::from_rgba(98, 124, 158, 235),
            };
            ui.fill_rect(Rect::new(rr.x, rr.y, 0.008, rr.h), rk_bar);

            let top_ry = rr.y + rr.h * 0.34;
            let bot_ry = rr.y + rr.h * 0.74;

            ui.text(format!("#{}", p.round_rank))
                .pos(rr.x + 0.024, top_ry)
                .anchor(0.0, 0.5)
                .no_baseline()
                .size(0.36)
                .color(rk_bar)
                .draw_using(&PGR_FONT);

            let p_disp = if !p.player_name.trim().is_empty() {
                format!("{} · {}", p.seat, p.player_name)
            } else {
                p.seat.to_string()
            };
            let p_name_col = match p.team {
                1 => Color::from_rgba(255, 176, 186, 252),
                2 => Color::from_rgba(156, 216, 255, 252),
                _ => WHITE,
            };
            ui.text(p_disp)
                .pos(rr.x + 0.095, top_ry)
                .anchor(0.0, 0.5)
                .no_baseline()
                .max_width(0.24)
                .size(0.32)
                .color(p_name_col)
                .draw_using(&BOLD_FONT);

            let p_fc = p.max_combo == p.num_of_notes && p.num_of_notes > 0;
            let p_icon = &self.icons[icon_index(p.score, p_fc)];
            let ir = Rect::new(rr.right() - 0.255, top_ry, 0.0, 0.0).feather(0.026);
            ui.fill_rect(ir, (**p_icon, ir, ScaleType::Fit, WHITE));

            ui.text(format!("{:07}", p.score))
                .pos(rr.right() - 0.020, top_ry)
                .anchor(1.0, 0.5)
                .no_baseline()
                .size(0.40)
                .color(WHITE)
                .draw_using(&PGR_FONT);

            ui.text(format!(
                "{:.2}%  ·  连击 {}",
                p.accuracy * 100.0,
                p.max_combo
            ))
            .pos(rr.x + 0.024, bot_ry)
            .anchor(0.0, 0.5)
            .no_baseline()
            .size(0.24)
            .color(Color::from_rgba(176, 198, 228, 225))
            .draw_using(&BOLD_FONT);

            ui.text(format!("总分 {:07}", p.total_score))
                .pos(rr.right() - 0.020, bot_ry)
                .anchor(1.0, 0.5)
                .no_baseline()
                .size(0.24)
                .color(if is_sel {
                    Color::from_rgba(132, 226, 255, 245)
                } else {
                    Color::from_rgba(148, 174, 206, 215)
                })
                .draw_using(&BOLD_FONT);
        }
        for btn in self.btn_tournament_seats.iter_mut().skip(vis_n) {
            btn.set(ui, Rect::new(-10.0, -10.0, 0.0, 0.0));
        }
    }
}

thread_local! {
    static RE_UPLOAD: RefCell<bool> = RefCell::default();
}

impl Drop for EndingScene {
    fn drop(&mut self) {
        if crate::mirror::receiver_enabled() {
            crate::track_window::clear_active_chart();
            crate::weblive::set_cover(None);
            if crate::mirror::host_tournament_mode() {
                if let Some(brief) = crate::mirror::get_tournament_chart_briefing() {
                    crate::track_window::set_preview_cover(brief.cover_path);
                }
            }
        }
    }
}

impl Scene for EndingScene {
    fn enter(&mut self, tm: &mut TimeManager, target: Option<RenderTarget>) -> Result<()> {
        tm.reset();
        tm.seek_to(-0.4);
        self.target = target;
        Ok(())
    }

    fn pause(&mut self, tm: &mut TimeManager) -> Result<()> {
        self.bgm.pause()?;
        tm.pause();
        Ok(())
    }

    fn resume(&mut self, tm: &mut TimeManager) -> Result<()> {
        self.bgm.play()?;
        tm.resume();
        Ok(())
    }

    fn touch(&mut self, tm: &mut TimeManager, touch: &Touch) -> Result<bool> {
        let t = tm.now() as f32;
        let is_tournament = crate::mirror::tablet_tournament_mode() || crate::mirror::host_tournament_mode();
        if !is_tournament && self.btn_retry.touch(touch, t) {
            if self.upload_task.is_some() {
                show_message(tl!("still-uploading"));
            } else {
                crate::mirror::send_ending_action(1);
                self.tr_start = t;
                self.next = 1;
            }
            return Ok(true);
        }
        if !is_tournament && self.btn_proceed.touch(touch, t) {
            if self.upload_task.is_some() {
                show_message(tl!("still-uploading"));
            } else {
                crate::mirror::send_ending_action(2);
                self.tr_start = t;
                self.next = 2;
            }
            return Ok(true);
        }
        if crate::mirror::host_tournament_mode() {
            if let Some(snap) = &self.tournament_snapshot {
                for (i, p) in snap.standings.iter().take(8).enumerate() {
                    if self.btn_tournament_seats[i].touch(touch) {
                        button_hit();
                        crate::mirror::set_active_hub_slot(p.slot);
                        return Ok(true);
                    }
                }
            }
            return Ok(false);
        }
        if self.btn_detail.touch(touch) {
            button_hit();
            self.detail_mode = !self.detail_mode;
            return Ok(true);
        }
        Ok(false)
    }

    fn update(&mut self, tm: &mut TimeManager) -> Result<()> {
        self.audio.recover_if_needed()?;
        if crate::mirror::host_tournament_mode() {
            let force_init = self.tournament_snapshot.is_none();
            self.sync_tournament_settlement(tm.now() as f32, force_init);
        }
        if crate::mirror::receiver_enabled() {
            if let Some(action) = crate::mirror::take_ending_action() {
                self.tr_start = f32::NAN;
                self.next = action;
            }
        }
        if crate::mirror::tablet_tournament_mode()
            && (crate::mirror::take_tablet_tournament_abort() || crate::mirror::has_tablet_tournament_launch())
        {
            self.tr_start = f32::NAN;
            self.next = 2;
        }
        if tm.now() >= 0.
            && !crate::rephi::is_offline_rendering()
            && !crate::mirror::tablet_audio_offload_active()
            && self.bgm.paused()
        {
            self.bgm.play()?;
        }
        if RE_UPLOAD.with(|it| std::mem::replace(it.borrow_mut().deref_mut(), false)) && self.upload_task.is_none() {
            self.upload_task = self
                .record_data
                .clone()
                .map(|data| ((self.upload_fn.as_ref().unwrap())(data), show_message(tl!("uploading")).handle()));
        }
        if let Some((task, handle)) = &mut self.upload_task {
            if let Some(result) = task.take() {
                handle.cancel();
                match result {
                    Err(err) => {
                        let error = format!("{:?}", err.context(tl!("upload-failed")));
                        Dialog::plain(tl!("upload-failed"), error)
                            .buttons(vec![tl!("upload-cancel").to_string(), tl!("upload-retry").to_string()])
                            .listener(move |_dialog, pos| {
                                if pos == 1 {
                                    RE_UPLOAD.with(|it| *it.borrow_mut() = true);
                                }
                                false
                            })
                            .show();
                    }
                    Ok(state) => {
                        self.update_state = Some(state);
                        show_message(tl!("uploaded")).ok();
                    }
                }
                self.upload_task = None;
            }
        }
        Ok(())
    }

    fn render(&mut self, tm: &mut TimeManager, ui: &mut Ui) -> Result<()> {
        let mut cam = ui.camera();
        let asp = -cam.zoom.y;
        let top = 1. / asp;
        let t = tm.now() as f32;
        cam.render_target = crate::ui::get_global_ui_render_target().or(self.target);
        let sr = ui.screen_rect();
        set_camera(&cam);
        draw_background(*self.background);

        if crate::mirror::host_tournament_mode() && self.tournament_snapshot.is_some() {
            self.render_tournament_stage(ui, top);
            return Ok(());
        }

        fn ran(t: f32, l: f32, r: f32) -> f32 {
            ((t - l) / (r - l)).clamp(0., 1.)
        }

        let ct = vec2(-0.55, 1.2);
        let start = vec2(1.25, 0.9) - ct;
        let end = vec2(-0.15, -0.7) - ct;
        let angle_start = start.y.atan2(start.x) * 0.4;
        let angle_end = end.y.atan2(end.x);
        let center_angle = 1.8;

        let p = ran(t, 0.1, 1.8);
        let p = 1. - (1. - p).powi(3);
        let sector_start = p * (angle_end - angle_start - center_angle) + angle_start;
        let project_y = ct.y + (1. - ct.x) * (sector_start + center_angle).sin();

        let pf = ran(t, 2., 2.4);

        if project_y < top {
            let c = ui.background();
            let y = -top + 0.12;
            let br = Rect::new(-1., y, 2., 0.34);
            ui.fill_rect(br, (c, (-1., y), Color { a: 0.1, ..c }, (1., y + 0.3)));

            let r = ui
                .text(tl!("detail"))
                .pos(1. - 0.02, br.bottom() + 0.02)
                .anchor(1., 0.)
                .size(0.5)
                .color(if self.detail_mode { semi_white(0.4) } else { WHITE })
                .draw_using(&BOLD_FONT);
            self.btn_detail.set(ui, r.feather(0.02));

            let res = &self.result;

            let y = y - 0.07;
            ui.fill_rect(Rect::new(-1., y, 2., 0.07), Color { a: 0.3, ..c });
            let r = ui
                .text(&self.info.name)
                .pos(-0.53 + (1.2 - y) / 1.9 * 0.4, y + 0.012)
                .color(semi_white(0.6))
                .max_width(0.8)
                .size(0.56)
                .draw();
            ui.text(&self.info.level)
                .pos(0.97, r.y)
                .anchor(1., 0.)
                .size(0.56)
                .color(semi_white(0.7))
                .draw();

            let icon = &self.icons[icon_index(res.score, res.max_combo == res.num_of_notes)];
            let p = ran(t, 1.7, 2.4).powi(2);
            let r = Rect::new(0.75, br.center().y, 0., 0.).feather(0.13 + (1. - p) * 0.05);
            ui.fill_rect(r, (**icon, r, ScaleType::Fit, semi_white(p)));

            let y = y + 0.16;
            let lf = -0.48 + (1.2 - y) / 1.9 * 0.4;
            let mut x = lf;
            let p = ran(t, 0.9, 2.6);
            let mut digits = Vec::with_capacity(7);
            let mut s = res.score;
            for _ in 0..7 {
                digits.push(s % 10);
                s /= 10;
            }
            digits.reverse();
            let s = 1.5;
            let sr = ui.text("0").size(s).measure_using(&PGR_FONT);
            let h = sr.h;
            ui.scissor(Rect::new(-1., y, 2., h + 0.01), |ui| {
                for (i, d) in digits.into_iter().enumerate() {
                    let p = (p * (1. + (0.16 * (6 - i) as f32).powi(2))).min(1.);
                    let p = 1. - (1. - p).powi(3);
                    let mut p = d as f32 + (1. - p) * 7.;
                    if p > 10. {
                        p -= 10.;
                    }
                    let up = p as u32;
                    let dw = (up + 1) % 10;
                    let o = -h * (p - up as f32);
                    ui.text(up.to_string())
                        .pos(x + sr.w / 2., y + o)
                        .anchor(0.5, 0.)
                        .size(s)
                        .draw_using(&PGR_FONT);
                    ui.text(dw.to_string())
                        .pos(x + sr.w / 2., y + h + o)
                        .anchor(0.5, 0.)
                        .size(s)
                        .draw_using(&PGR_FONT);
                    x += sr.w;
                }
            });

            if let Some(s) = &self.update_state {
                if s.best {
                    ui.text(format!("{}  {:+07}", tl!("new-best"), s.improvement))
                        .pos(x - 0.01, y - 0.016)
                        .anchor(1., 1.)
                        .color(semi_white(pf))
                        .size(0.5)
                        .draw_using(&BOLD_FONT);
                }
            }

            let cl = semi_white(0.6);
            let ct = semi_white(0.8);
            let cs = semi_white(0.4);
            let s = 0.5;

            let r = ui
                .text(tl!("accuracy"))
                .pos(lf - 0.017, y + h + 0.03)
                .color(cl)
                .size(s)
                .draw_using(&BOLD_FONT);
            let r = ui
                .text(format!("{:.2}%", res.accuracy * 100.))
                .pos(r.right() + 0.02, r.y)
                .color(ct)
                .size(s)
                .draw_using(&BOLD_FONT);

            let r = ui.text("|").pos(r.right() + 0.03, r.y).color(cs).size(s).draw();

            let r = ui.text(tl!("error")).pos(r.right() + 0.03, r.y).color(cl).size(s).draw_using(&BOLD_FONT);
            let r = ui
                .text(format!("±{}ms", (res.std * 1000.).round() as i32))
                .pos(r.right() + 0.02, r.y)
                .size(s)
                .color(ct)
                .draw_using(&BOLD_FONT);

            if let Some(avg_fps) = self.avg_fps {
                let r = ui.text("|").pos(r.right() + 0.03, r.y).color(cs).size(s).draw();
                let r = ui.text("AVG FPS").pos(r.right() + 0.03, r.y).color(cl).size(s).draw_using(&BOLD_FONT);
                ui.text(format!("{:.1}", avg_fps))
                    .pos(r.right() + 0.02, r.y)
                    .size(s)
                    .color(ct)
                    .draw_using(&BOLD_FONT);
            }

            let mut y = -top + 0.4 + ui.top * 0.3;
            let tp = y;
            let mut x = -0.26 + (1.2 - y) / 1.9 * 0.4;
            let lf = x;
            let s = 0.64;
            for (id, title) in ["PERFECT", "GOOD", "BAD", "MISS"].into_iter().enumerate() {
                ui.text(title)
                    .pos(x, y)
                    .anchor(1., 0.)
                    .color(semi_white(0.6))
                    .size(s)
                    .draw_using(&BOLD_FONT);
                let r = if self.detail_mode && id != 3 {
                    let r = ui
                        .text(format!("-{}", res.early_kind[id]))
                        .pos(x + 0.03, y)
                        .size(s)
                        .color(Color::from_hex_rgb(0x81d4fa))
                        .draw_using(&BOLD_FONT);
                    ui.text(format!("+{}", res.late_kind[id]))
                        .pos(r.right() + 0.01, y)
                        .size(s)
                        .color(Color::from_hex_rgb(0xffab91))
                        .draw_using(&BOLD_FONT)
                } else {
                    ui.text(res.counts[id].to_string()).pos(x + 0.06, y).size(s).draw_using(&BOLD_FONT)
                };
                let dy = r.h + 0.03;
                y += dy;
                x -= dy / 1.9 * 0.4;
            }

            let p = ran(t, 0.8, 1.8);
            let p = 1. - (1. - p).powi(3);
            let mut y = tp;
            let mut x = lf + 0.42;
            let r = ui
                .text(tl!("max-combo"))
                .pos(x, y)
                .anchor(1., 0.)
                .color(semi_white(0.6))
                .size(s)
                .draw_using(&BOLD_FONT);
            let mut r = Rect::new(r.right() + 0.03, r.y + 0.004, 0.45, r.h);
            let draw_par = |ui: &mut Ui, r: Rect, p: f32, c: Color| {
                let sl = 1.9 / 0.4;
                let w = p * r.w;
                let d = r.h / sl;
                let mut b = ui.builder(c);
                b.add(r.x, r.bottom());
                if w < d {
                    b.add(r.x + w, r.bottom());
                    b.add(r.x + w, r.bottom() - w * sl);
                    b.triangle(0, 1, 2);
                } else {
                    b.add(r.x + d, r.y);
                    b.add(r.x + w, r.y);
                    b.add(r.x + w.min(r.w - d), r.bottom());
                    b.triangle(0, 1, 2);
                    b.triangle(0, 2, 3);
                    if w + d > r.right() {
                        b.add(r.x + w, r.y + (r.w - w) * sl);
                        b.triangle(2, 3, 4);
                    }
                }
                b.commit();
            };
            draw_par(ui, r, 1., semi_black(0.4));
            let ct = r.center();
            let combo = (res.max_combo as f32 * p).round() as u32;
            let text = format!("{combo} / {}", res.num_of_notes);
            ui.text(&text)
                .pos(ct.x, ct.y)
                .anchor(0.5, 0.5)
                .no_baseline()
                .size(0.4)
                .draw_using(&BOLD_FONT);
            let p = combo as f32 / res.num_of_notes as f32;
            draw_par(ui, r, p, WHITE);
            r.w *= p;
            ui.scissor(r, |ui| {
                ui.text(text)
                    .pos(ct.x, ct.y)
                    .anchor(0.5, 0.5)
                    .no_baseline()
                    .size(0.4)
                    .color(BLACK)
                    .draw_using(&BOLD_FONT);
            });

            let dy = r.h + 0.03;
            y += dy;
            x -= dy / 1.9 * 0.4;

            let r = ui
                .text(tl!("rks-delta"))
                .pos(x, y)
                .anchor(1., 0.)
                .color(semi_white(0.6))
                .size(s)
                .draw_using(&BOLD_FONT);
            let text = if let Some((new_rks, now)) = self.update_state.as_ref().and_then(|it| it.new_rks).zip(self.player_rks) {
                let delta = new_rks - now;
                if delta.abs() > 1e-5 {
                    format!("{:+.2}", delta)
                } else {
                    "-".to_owned()
                }
            } else {
                "-".to_owned()
            };
            ui.text(text).pos(r.right() + 0.03, y).size(s).draw_using(&BOLD_FONT);

            let is_tournament = crate::mirror::tablet_tournament_mode() || crate::mirror::host_tournament_mode();
            if is_tournament {
                let wait_y = ui.top - 0.085;
                ui.text("请等待...")
                    .pos(0.95, wait_y)
                    .anchor(1.0, 0.5)
                    .no_baseline()
                    .size(0.56)
                    .color(Color::from_rgba(176, 224, 255, 238))
                    .draw_using(&BOLD_FONT);
            } else {
                let mut r = Rect::new(0.96, ui.top - 0.04, 0.25, 0.1);
                r.x -= r.w;
                r.y -= r.h;
                self.btn_proceed.render_shadow(ui, r, t, |ui, path| {
                    ui.fill_path(&path, Color::from_hex_rgb(0x3f51b5));
                    let ir = Rect::new(r.x + 0.05, r.center().y, 0., 0.).feather(0.03);
                    ui.fill_rect(ir, (*self.icon_proceed, ir));
                    ui.text(tl!("proceed"))
                        .pos((ir.right() + r.right() - 0.01) / 2., r.center().y)
                        .anchor(0.5, 0.5)
                        .no_baseline()
                        .size(0.44)
                        .draw_using(&BOLD_FONT);
                });

                r.x -= r.w + 0.02;
                self.btn_retry.render_shadow(ui, r, t, |ui, path| {
                    ui.fill_path(&path, Color::from_hex_rgb(0x78909c));
                    let ir = Rect::new(r.x + 0.05, r.center().y, 0., 0.).feather(0.03);
                    ui.fill_rect(ir, (*self.icon_retry, ir));
                    ui.text(tl!("retry"))
                        .pos((ir.right() + r.right() - 0.01) / 2., r.center().y)
                        .anchor(0.5, 0.5)
                        .no_baseline()
                        .size(0.44)
                        .draw_using(&BOLD_FONT);
                });
            }

            let spd = if (self.speed - 1.).abs() <= 1e-4 {
                String::new()
            } else {
                format!("{:.2}x", self.speed)
            };
            // Always strip UNRATED badge from EndingScene
            let status_text = spd.trim();
            // mod_icons order: FLIP_X, FADE_OUT, FADE_IN, NIGHTCORE, RAINBOW
            let active_mod_indices: Vec<usize> = [
                (Mods::FLIP_X, 0),
                (Mods::FADE_OUT, 1),
                (Mods::FADE_IN, 2),
                (Mods::NIGHTCORE, 3),
                (Mods::RAINBOW, 4),
                (Mods::AUTOPLAY, 5),
                (Mods::NO_SHADER, 6),
            ]
            .into_iter()
            .filter(|(m, _)| self.mods.contains(*m))
            .map(|(_, idx)| idx)
            .collect();
            let ty = br.bottom();
            let base_x = -0.55 + (1.2 - ty) / 1.9 * 0.4;
            let skew_factor = 0.4 / 1.9;
            let has_text = !status_text.is_empty();
            let has_icons = !active_mod_indices.is_empty();
            if has_text || has_icons {
                let text_size = 0.5;
                let skew_height_ratio = skew_factor;
                let mut current_x = base_x;
                let para_h = 0.04;
                if has_text {
                    let mut text = ui
                        .text(status_text)
                        .pos(current_x + 0.02, ty)
                        .anchor(0., 0.5)
                        .no_baseline()
                        .color(semi_black(0.6))
                        .size(text_size);
                    let tr = text.measure_using(&BOLD_FONT);
                    let r = Rect::new(-1., tr.y, tr.right() + 1.03, tr.h);
                    let mut b = text.ui.builder(WHITE);
                    b.add(-1., tr.y);
                    b.add(r.right(), tr.y);
                    b.add(r.right() - tr.h * skew_height_ratio, tr.bottom());
                    b.add(-1., tr.bottom());
                    b.triangle(0, 1, 2);
                    b.triangle(0, 2, 3);
                    b.commit();

                    text.draw_using(&BOLD_FONT);
                    current_x = tr.right() + 0.04;
                }
                for &mod_idx in &active_mod_indices {
                    let icon_size = para_h * 0.9;
                    let para_w = para_h + 0.02;
                    let skew_offset = para_h * skew_height_ratio;
                    let para_left = current_x;
                    let para_right = current_x + para_w;
                    let para_top = ty - para_h / 2.;
                    let para_bottom = ty + para_h / 2.;
                    let mut b = ui.builder(WHITE);
                    b.add(para_left + skew_offset, para_top);
                    b.add(para_right + skew_offset, para_top);
                    b.add(para_right, para_bottom);
                    b.add(para_left, para_bottom);
                    b.triangle(0, 1, 2);
                    b.triangle(0, 2, 3);
                    b.commit();
                    let icon_x = current_x + (para_w - icon_size) / 2. + skew_offset / 2.;
                    let icon_y = ty - icon_size / 2.;
                    let icon_rect = Rect::new(icon_x, icon_y, icon_size, icon_size);
                    ui.fill_rect(icon_rect, (*self.mod_icons[mod_idx], icon_rect, ScaleType::Fit, semi_black(0.6)));
                    current_x = para_right + 0.02;
                }
            }
        }
        clip_sector(ui, ct, sector_start, sector_start + center_angle, |ui| {
            ui.fill_rect(sr, (*self.illustration, sr));
        });
        let sector_start = (p * 1.4 - 0.3).max(0.) * (angle_end - angle_start - center_angle) + angle_start;
        clip_sector(ui, ct, sector_start, sector_start + center_angle * 0.5, |ui| {
            ui.fill_rect(sr, (*self.illustration, sr.feather(0.15)));
        });

        ui.alpha(pf, |ui| {
            let cy = -top + 0.082;
            let tr = ui
                .text("Phira Live")
                .pos(-0.91, cy)
                .anchor(0., 0.5)
                .no_baseline()
                .size(0.68)
                .color(WHITE)
                .draw_using(&BOLD_FONT);
            ui.text("/")
                .pos(tr.x - 0.018, cy)
                .anchor(1., 0.5)
                .no_baseline()
                .size(0.68)
                .color(Color::from_rgba(82, 212, 255, 255))
                .draw_using(&BOLD_FONT);
        });

        if !self.tr_start.is_nan() {
            let p = ((t - self.tr_start) / 0.5).min(1.);
            if p >= 1. {
                self.tr_start = f32::NAN;
            }
            let p = 1. - (1. - p).powi(3);
            let mut r = sr;
            r.y -= r.h * (1. - p);
            rect_shadow(r, 0.01, 0.5);
            let (tex, alpha) = if self.next == 1 {
                (&self.background, 0.3)
            } else {
                (&self.illustration, 0.55)
            };
            ui.fill_rect(r, (**tex, r));
            ui.fill_rect(r, semi_black(alpha));
        }

        Ok(())
    }

    fn next_scene(&mut self, _tm: &mut TimeManager) -> NextScene {
        if !self.tr_start.is_nan() {
            return NextScene::None;
        }
        if self.next != 0 {
            let _ = self.bgm.pause();
        }
        match self.next {
            0 => NextScene::None,
            1 => NextScene::Pop,
            2 => {
                if crate::mirror::receiver_enabled() {
                    crate::smtc::stop();
                }
                if let Some(rec) = &self.best_record {
                    NextScene::PopNWithResult(2, Box::new(rec.clone()))
                } else {
                    NextScene::PopN(2)
                }
            }
            _ => unreachable!(),
        }
    }
}
