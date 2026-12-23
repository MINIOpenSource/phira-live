#![allow(unused)]

prpr_l10n::tl_file!("game");

use super::{
    draw_background,
    ending::RecordUpdateState,
    loading::{BasicPlayer, SaveFn, UpdateFn, UploadFn},
    request_input, return_input, show_message, take_input, EndingScene, NextScene, Scene,
};
use crate::{
    bin::BinaryReader,
    config::{Config, Mods},
    core::{copy_fbo, BadNote, Chart, ChartExtra, Effect, Point, Resource, UIElement, Vector, PGR_FONT},
    ext::{parse_time, screen_aspect, semi_white, RectExt, SafeTexture, ScaleType},
    fs::FileSystem,
    info::{ChartFormat, ChartInfo},
    judge::Judge,
    parse::{parse_extra, parse_pec, parse_phigros, parse_rpe},
    task::Task,
    time::TimeManager,
    ui::{OffsetAnalysisPanel, OffsetPanelAction, OffsetPanelLabels, RectButton, TextPainter, Ui},
};
use anyhow::{bail, Context, Result};
use concat_string::concat_string;
#[cfg(not(target_arch = "wasm32"))]
use inputbox::InputBox;
#[cfg(target_arch = "wasm32")]
use crate::inputbox::InputBox;
use macroquad::{prelude::*, window::InternalGlContext};
use sasa::{Music, MusicParams};
use serde::{Deserialize, Serialize};
use std::{
    any::Any,
    cell::RefCell,
    fs::File,
    io::{Cursor, ErrorKind},
    ops::{Deref, DerefMut, Range},
    path::PathBuf,
    process::{Command, Stdio},
    rc::Rc,
    sync::Arc,
    time::Duration,
};
use tracing::{debug, warn};

const PAUSE_CLICK_INTERVAL: f32 = 0.7;

#[rustfmt::skip]
#[cfg(closed)]
mod inner;
#[cfg(closed)]
use inner::*;

const WAIT_TIME: f64 = 0.5;
const AFTER_TIME: f64 = 0.7;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimpleRecord {
    pub score: i32,
    pub accuracy: f32,
    pub full_combo: bool,
}

impl SimpleRecord {
    pub fn update(&mut self, other: &SimpleRecord) -> bool {
        let mut changed = false;
        if other.score > self.score {
            self.score = other.score;
            changed = true;
        }
        if other.accuracy > self.accuracy {
            self.accuracy = other.accuracy;
            changed = true;
        }
        if other.full_combo & !self.full_combo {
            self.full_combo = other.full_combo;
            changed = true;
        }
        changed
    }
}

fn fmt_time(t: f32) -> String {
    let f = t < 0.;
    let t = t.abs();
    let secs = t % 60.;
    let mut t = (t / 60.) as u64;
    let mins = t % 60;
    t /= 60;
    let hrs = t % 100;
    format!("{}{hrs:02}:{mins:02}:{secs:05.2}", if f { "-" } else { "" })
}

#[cfg(target_arch = "wasm32")]
fn on_game_start() {}

#[derive(PartialEq, Eq)]
pub enum GameMode {
    Normal,
    TweakOffset,
    Exercise,
    NoRetry,
    View,
}

#[derive(Clone)]
enum State {
    Starting,
    BeforeMusic,
    Playing,
    Ending,
}

struct ExtraSlotView {
    slot: u8,
    cursor: usize,
    note_judges: Vec<Vec<crate::judge::JudgeStatus>>,
    line_caches: Vec<crate::core::JudgeLineCache>,
    judge: Judge,
    emitter: crate::core::ParticleEmitter,
    bad_notes: Vec<BadNote>,
    touches: Vec<(f32, f32)>,
    chart_target: Option<crate::core::MSRenderTarget>,
    last_vp: (i32, i32, i32, i32),
    camera_vp: Option<(i32, i32, i32, i32)>,
    camera_zoom_y: f32,
    aspect_ratio: f32,
}

pub struct GameScene {
    should_exit: bool,
    next_scene: Option<NextScene>,

    pub mode: GameMode,
    pub res: Resource,
    pub chart: Chart,
    pub judge: Judge,
    pub gl: InternalGlContext<'static>,
    player: Option<BasicPlayer>,
    chart_bytes: Vec<u8>,
    chart_format: ChartFormat,
    info_offset: f32,
    effects: Vec<Effect>,
    offset_analysis: OffsetAnalysisPanel,

    first_in: bool,
    exercise_range: Range<f64>,
    exercise_press: Option<(i8, u64)>,
    exercise_btns: (RectButton, RectButton),

    pub music: Music,

    state: State,
    pub last_update_time: f64,
    pause_rewind: Option<f64>,
    pause_first_time: f32,

    pub bad_notes: Vec<BadNote>,

    upload_fn: Option<UploadFn>,
    update_fn: Option<UpdateFn>,
    save_fn: Option<SaveFn>,

    best_record: Option<SimpleRecord>,

    pub touch_points: Vec<(f32, f32)>,
    fps_frame_count: u32,
    fps_total_time: f64,
    fps_last_frame_time: f64,

    dead: bool,
    audio_offloaded: bool,
    mirror_judge_cursor: usize,
    tournament_waiting_start: bool,
    tournament_rendered_slot: Option<u8>,
    tournament_judge_cursor: usize,
    tournament_extra_views: Vec<ExtraSlotView>,
}

impl Drop for GameScene {
    fn drop(&mut self) {
        crate::mirror::set_in_game_scene(false);
        crate::mirror::send_chart_end();
    }
}

macro_rules! reset {
    ($self:ident, $res:expr, $tm:ident) => {{
        $self.bad_notes.clear();
        $self.judge.reset();
        $self.mirror_judge_cursor = 0;
        $self.tournament_extra_views.clear();
        $self.chart.reset();
        $res.judge_line_color = $res.res_pack.info.color_perfect();
        $self.music.pause()?;
        $self.music.seek_to(0.)?;
        $tm.speed = $res.config.speed as _;
        $tm.reset();
        $self.last_update_time = $tm.now();
        $self.state = State::Starting;
        $self.fps_frame_count = 0;
        $self.fps_total_time = 0.0;
        $self.fps_last_frame_time = $tm.real_time();
        $self.dead = false;
    }};
}

impl GameScene {
    pub const BEFORE_TIME: f64 = 0.7;
    pub const FADEOUT_TIME: f64 = WAIT_TIME + AFTER_TIME + 0.3;

    pub async fn load_chart_bytes(fs: &mut dyn FileSystem, info: &ChartInfo) -> Result<Vec<u8>> {
        if let Ok(bytes) = fs.load_file(&info.chart).await {
            return Ok(bytes);
        }
        if let Some(name) = info.chart.strip_suffix(".pec") {
            if let Ok(bytes) = fs.load_file(&concat_string!(name, ".json")).await {
                return Ok(bytes);
            }
        }
        bail!("Cannot find chart file")
    }

    pub fn infer_chart_format(info: &ChartInfo, bytes: &[u8]) -> ChartFormat {
        info.format.clone().unwrap_or_else(|| {
            if let Ok(text) = String::from_utf8(bytes.to_vec()) {
                if text.starts_with('{') {
                    if text.contains("\"META\"") {
                        ChartFormat::Rpe
                    } else {
                        ChartFormat::Pgr
                    }
                } else {
                    ChartFormat::Pec
                }
            } else {
                ChartFormat::Pbc
            }
        })
    }

    pub async fn load_chart(fs: &mut dyn FileSystem, info: &ChartInfo) -> Result<(Chart, Vec<u8>, ChartFormat)> {
        let extra = fs.load_file("extra.json").await.ok().map(String::from_utf8).transpose()?;
        let extra = if let Some(extra) = extra {
            parse_extra(&extra, fs).await.context("Failed to parse extra")?
        } else {
            ChartExtra::default()
        };
        let bytes = Self::load_chart_bytes(fs, info).await.context("Failed to load chart")?;
        let format = Self::infer_chart_format(info, &bytes);
        let mut chart = match format {
            ChartFormat::Rpe => parse_rpe(&String::from_utf8_lossy(&bytes), fs, extra, info.use_rpe_170_speed.unwrap_or_default()).await,
            ChartFormat::Pgr => parse_phigros(&String::from_utf8_lossy(&bytes), extra),
            ChartFormat::Pec => parse_pec(&String::from_utf8_lossy(&bytes), extra),
            ChartFormat::Pbc => {
                let mut r = BinaryReader::new(Cursor::new(&bytes));
                r.read()
            }
        }?;
        chart.load_textures(fs).await?;
        chart.settings.hold_partial_cover = info.hold_partial_cover;
        Ok((chart, bytes, format))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn new(
        mode: GameMode,
        info: ChartInfo,
        mut config: Config,
        mut fs: Box<dyn FileSystem>,
        player: Option<BasicPlayer>,
        background: SafeTexture,
        illustration: SafeTexture,
        upload_fn: Option<UploadFn>,
        update_fn: Option<UpdateFn>,
        save_fn: Option<SaveFn>,
    ) -> Result<Self> {
        match mode {
            GameMode::TweakOffset => {
                config.mods.insert(Mods::AUTOPLAY);
            }
            GameMode::Exercise => {
                config.mods.remove(Mods::AUTOPLAY);
            }
            _ => {}
        }

        let (mut chart, chart_bytes, chart_format) = Self::load_chart(fs.deref_mut(), &info).await?;
        if config.mods.contains(Mods::NO_SHADER) {
            chart.extra.effects.clear();
            chart.extra.global_effects.clear();
        }
        let effects = std::mem::take(&mut chart.extra.global_effects);
        if config.fxaa {
            chart
                .extra
                .effects
                .push(Effect::new(0.0..f64::INFINITY, include_str!("fxaa.glsl"), Vec::new(), false).unwrap());
        }

        if config.has_mod(Mods::NIGHTCORE) {
            config.speed *= 1.5;
        }

        if config.has_mod(Mods::RAINBOW) {
            chart
                .extra
                .effects
                .push(Effect::new(0.0..f64::INFINITY, include_str!("rainbow.glsl"), Vec::new(), false).unwrap());
        }

        let info_offset = info.offset;
        let audio_offloaded = crate::mirror::tablet_audio_offload_active() || cfg!(target_arch = "wasm32");
        let mut res = Resource::new(
            config,
            info,
            fs,
            player.as_ref().and_then(|it| it.avatar.clone()),
            background,
            illustration,
            chart.extra.effects.is_empty() && effects.is_empty(),
        )
        .await
        .context("Failed to load resources")?;

        // Prepare extra sfx from chart.hitsounds (skip when tablet audio is offloaded to PC)
        if !audio_offloaded {
            chart.hitsounds.drain().for_each(|(name, clip)| {
                if let Ok(clip) = res.create_sfx(clip) {
                    res.extra_sfxs.insert(name, clip);
                }
            });
        } else {
            chart.hitsounds.clear();
        }

        let exercise_range = (chart.offset + info_offset + res.config.offset) as f64..res.track_length;

        let judge = Judge::new(&chart);

        let music = Self::new_music(&mut res)?;
        let scene = Self {
            should_exit: false,
            next_scene: None,

            mode,
            res,
            chart,
            judge,
            gl: unsafe { get_internal_gl() },
            player,
            chart_bytes,
            chart_format,
            effects,
            info_offset,

            offset_analysis: OffsetAnalysisPanel::new(),

            first_in: false,
            exercise_range,
            exercise_press: None,
            exercise_btns: (RectButton::new(), RectButton::new()),

            music,

            state: State::Starting,
            last_update_time: 0.,
            pause_rewind: None,
            pause_first_time: f32::NEG_INFINITY,

            bad_notes: Vec::new(),

            upload_fn,
            update_fn,
            save_fn,

            best_record: None,

            touch_points: Vec::new(),

            fps_frame_count: 0,
            fps_total_time: 0.0,
            fps_last_frame_time: 0.0,

            dead: false,
            audio_offloaded,
            mirror_judge_cursor: 0,
            tournament_waiting_start: false,
            tournament_rendered_slot: None,
            tournament_judge_cursor: 0,
            tournament_extra_views: Vec::new(),
        };
        Ok(scene)
    }

    fn new_music(res: &mut Resource) -> Result<Music> {
        res.audio.create_music(
            res.music.clone(),
            MusicParams {
                amplifier: res.config.volume_music as _,
                playback_rate: res.config.speed as _,
                ..Default::default()
            },
        )
    }

    fn touch_scale(&self) -> f32 {
        (screen_width() / screen_height()) / self.res.aspect_ratio
    }

    fn ui(&mut self, ui: &mut Ui, tm: &mut TimeManager, hide_bottom_meta: bool) -> Result<()> {
        let time = tm.now();
        let p = match self.state {
            State::Starting => {
                if time <= Self::BEFORE_TIME {
                    1. - (1. - time / Self::BEFORE_TIME).powi(3)
                } else {
                    1.
                }
            }
            State::BeforeMusic => 1.,
            State::Playing => 1.,
            State::Ending => {
                let t = time - self.res.track_length - WAIT_TIME;
                1. - (t / (AFTER_TIME + 0.3)).min(1.).powi(2)
            }
        } as f32;
        let res = &mut self.res;
        let eps = 2e-2 / res.aspect_ratio;
        let top = -1. / res.aspect_ratio;
        let pause_w = 0.015;
        let pause_h = pause_w * 3.2;
        let pause_center = Point::new(pause_w * 4.0 - 1., top + eps * 3.5 - (1. - p) * 0.4 + pause_h / 2.);
        let tournament_locked = crate::mirror::tablet_tournament_mode();
        if res.config.interactive
            && !tournament_locked
            && !tm.paused()
            && self.pause_rewind.is_none()
            && Judge::get_touches().iter().any(|touch| {
                touch.phase == TouchPhase::Started && {
                    let p = touch.position;
                    let p = Point::new(p.x, p.y);
                    (pause_center - p).norm() < 0.05
                }
            })
        {
            let t = tm.now() as f32;
            if t - self.pause_first_time > PAUSE_CLICK_INTERVAL && res.config.double_click_to_pause {
                self.pause_first_time = t;
            } else {
                self.pause_first_time = f32::NEG_INFINITY;
                if !self.music.paused() {
                    self.music.pause()?;
                }
                tm.pause();
                #[cfg(target_env = "ohos")]
                miniquad::native::set_interceptor_state(false);
            }
        }
        ui.alpha(res.alpha, |ui| {
            ui.text("MAGIC BUGFIX TEXT").color(Color::new(0., 0., 0., 0.)).draw();
            if tm.now() as f32 - self.pause_first_time <= PAUSE_CLICK_INTERVAL {
                ui.fill_circle(pause_center.x, pause_center.y, 0.05, Color::new(1., 1., 1., 0.5));
            }

            let margin = 0.03;

            let legacy_aui = !res.info.use_attach_ui_fix.unwrap_or_default();
            let unit_h = if legacy_aui { ui.text("0").measure_using(&PGR_FONT).h } else { 0. };

            let hud = crate::rephi::offline_hud_flags();
            let show_score = hud.map(|h| h.show_score).unwrap_or(true);
            let show_acc = hud.map(|h| h.show_acc).unwrap_or(res.config.show_acc);
            let show_pause = !tournament_locked && hud.map(|h| h.show_pause).unwrap_or(true);
            let show_combo = hud.map(|h| h.show_combo).unwrap_or(true);
            let show_name = !hide_bottom_meta && hud.map(|h| h.show_name).unwrap_or(true);
            let show_level = !hide_bottom_meta && hud.map(|h| h.show_level).unwrap_or(true);
            let show_bar = hud.map(|h| h.show_progress_bar).unwrap_or(true);

            // score
            let h = 0.07;
            let score_top = top + eps * 2.2 - (1. - p) * 0.4;
            let score_right = 1. - margin;
            if show_score || show_acc {
                let score = format!("{:07}", self.judge.score());
                let scale_point = legacy_aui.then(|| {
                    let ct = ui.text(&score).size(0.8).measure_using(&PGR_FONT).center();
                    (score_right - ct.x, score_top + ct.y)
                });
                self.chart
                    .with_element(ui, res, UIElement::Score, scale_point, (score_right, score_top), |ui, c| {
                        if show_score {
                            ui.text(&score)
                                .pos(score_right, score_top)
                                .anchor(1., 0.)
                                .size(0.8)
                                .color(c)
                                .draw_using(&PGR_FONT);
                        }
                        if show_acc {
                            ui.text(format!("{:05.2}%", self.judge.real_time_accuracy() * 100.))
                                .pos(1. - margin, score_top + h)
                                .anchor(1., 0.)
                                .size(0.4)
                                .color(Color { a: c.a * 0.7, ..c })
                                .draw_using(&PGR_FONT);
                        }
                    });
            }

            if show_pause {
                self.chart.with_element(
                    ui,
                    res,
                    UIElement::Pause,
                    legacy_aui.then(|| (pause_center.x, pause_center.y)),
                    (pause_center.x - pause_w * 1.5, pause_center.y - pause_h / 2.),
                    |ui, c| {
                        let mut r = Rect::new(pause_center.x - pause_w * 1.5, pause_center.y - pause_h / 2., pause_w, pause_h);
                        ui.fill_rect(r, c);
                        r.x += pause_w * 2.;
                        ui.fill_rect(r, c);
                    },
                );
            }
            if show_combo && self.judge.combo() >= 3 {
                if legacy_aui {
                    let combo_top = top + eps * 2. - (1. - p) * 0.4;
                    let btm = self
                        .chart
                        .with_element(ui, res, UIElement::ComboNumber, None, (0., combo_top + unit_h / 2.), |ui, c| {
                            ui.text(self.judge.combo().to_string())
                                .pos(0., combo_top)
                                .anchor(0.5, 0.)
                                .color(c)
                                .draw_using(&PGR_FONT)
                                .bottom()
                        });
                    let combo_top = btm + 0.01;
                    self.chart
                        .with_element(ui, res, UIElement::Combo, None, (0., combo_top + unit_h * 0.2), |ui, c| {
                            ui.text(if res.config.autoplay() { "AUTOPLAY" } else { "COMBO" })
                                .pos(0., combo_top)
                                .anchor(0.5, 0.)
                                .size(0.4)
                                .color(c)
                                .draw_using(&PGR_FONT);
                        });
                } else {
                    let combo = self.judge.combo().to_string();
                    let ct = ui.text(&combo).size(1.0).measure().center();
                    let combo_y = top + eps * 2. - (1. - p) * 0.4 + ct.y;
                    let btm = self.chart.with_element(ui, res, UIElement::ComboNumber, None, (0., combo_y), |ui, c| {
                        ui.text(&combo)
                            .pos(0., combo_y)
                            .anchor(0.5, 0.5)
                            .size(1.0)
                            .color(c)
                            .draw_using(&PGR_FONT)
                            .bottom()
                    });
                    let ct = ui.text("COMBO").size(0.4).measure().center();
                    let combo_top = btm + 0.01 + ct.y;
                    self.chart.with_element(ui, res, UIElement::Combo, None, (0., combo_top), |ui, c| {
                        ui.text(if res.config.autoplay() { "AUTOPLAY" } else { "COMBO" })
                            .pos(0., combo_top)
                            .anchor(0.5, 0.5)
                            .size(0.4)
                            .color(c)
                            .draw_using(&PGR_FONT);
                    });
                }
            }
            // magic to make score visible, refer to phira/src/rate.rs#L219
            ui.text("").draw_using(&PGR_FONT);
            let lf = -1. + margin;
            let bt = -top - eps * 2.8 + (1. - p) * 0.4;
            if show_name {
                let scale_point = legacy_aui.then(|| {
                    let ct = ui.text(&res.info.name).size(0.5).measure().center();
                    (lf + ct.x, bt - ct.y)
                });
                self.chart.with_element(ui, res, UIElement::Name, scale_point, (lf, bt), |ui, c| {
                    ui.text(&res.info.name)
                        .pos(lf, bt)
                        .anchor(0., 1.)
                        .size(0.5)
                        .color(c)
                        .max_width(0.8)
                        .draw();
                });
            }

            if show_level {
                let scale_point = legacy_aui.then(|| {
                    let ct = ui.text(&res.info.level).size(0.5).measure().center();
                    (-lf - ct.x, bt - ct.y)
                });
                self.chart.with_element(ui, res, UIElement::Level, scale_point, (-lf, bt), |ui, c| {
                    ui.text(&res.info.level).pos(-lf, bt).anchor(1., 1.).size(0.5).color(c).draw();
                });
            }

            if show_bar {
                let hw = 0.003;
                let height = eps * 1.0;
                let dest = (2. * res.time / res.track_length).clamp(0., 2.) as f32;
                self.chart
                    .with_element(ui, res, UIElement::Bar, Some((-1., top + height / 2.)), (-1., top + height / 2.), |ui, color| {
                        ui.fill_rect(Rect::new(-1., top, dest, height), semi_white(0.6));
                        ui.fill_rect(Rect::new(-1. + dest - hw, top, hw * 2., height), WHITE);
                    });
            }
        });
        Ok(())
    }

    fn overlay_ui(&mut self, ui: &mut Ui, tm: &mut TimeManager) -> Result<()> {
        let c = semi_white(self.res.alpha);
        let res = &mut self.res;
        if tm.paused() {
            let h = 1. / res.aspect_ratio;
            if self.tournament_waiting_start || crate::mirror::tablet_tournament_mode() {
                draw_rectangle(-1., -h, 2., h * 2., Color::new(0.02, 0.04, 0.08, 0.72));
                // Clean Phira Live "等待比赛开始" overlay card (no pause/retry/exit controls)
                let countdown_ms = crate::mirror::sync_start_remaining_ms();
                let card_w = 1.22f32;
                let card_h = if countdown_ms.is_some() { 0.42f32 } else { 0.34f32 };
                let cr = Rect::new(-card_w * 0.5, -card_h * 0.5, card_w, card_h);
                ui.fill_rect(cr, Color::from_rgba(10, 15, 26, 224));
                let rim = Color::from_rgba(104, 214, 255, 118);
                ui.fill_rect(Rect::new(cr.x, cr.y, cr.w, 0.005), rim);
                ui.fill_rect(Rect::new(cr.x, cr.bottom() - 0.004, cr.w, 0.004), Color::from_rgba(255, 255, 255, 36));
                ui.fill_rect(Rect::new(cr.x, cr.y, 0.004, cr.h), Color::from_rgba(255, 255, 255, 28));
                ui.fill_rect(Rect::new(cr.right() - 0.004, cr.y, 0.004, cr.h), Color::from_rgba(255, 255, 255, 28));

                // Title: "/ 等待比赛开始" or "/ 比赛已暂停"
                let title_str = if !self.tournament_waiting_start && crate::mirror::tablet_tournament_paused() {
                    "比赛已暂停"
                } else {
                    "等待比赛开始"
                };
                let title_y = cr.y + 0.125;
                let tr = ui
                    .text(title_str)
                    .pos(0.02, title_y)
                    .anchor(0.5, 0.5)
                    .no_baseline()
                    .size(0.92)
                    .color(WHITE)
                    .draw_using(&crate::core::BOLD_FONT);
                ui.text("/")
                    .pos(tr.x - 0.024, title_y)
                    .anchor(1.0, 0.5)
                    .no_baseline()
                    .size(0.92)
                    .color(Color::from_rgba(78, 214, 255, 255))
                    .draw_using(&crate::core::BOLD_FONT);

                // Chart name + level
                let chart_sub = format!("{}  ·  {}", res.info.name, res.info.level);
                ui.text(chart_sub)
                    .pos(0.0, cr.y + 0.245)
                    .anchor(0.5, 0.5)
                    .no_baseline()
                    .max_width(card_w - 0.12)
                    .size(0.54)
                    .color(Color::from_rgba(208, 224, 246, 242))
                    .draw();

                // Show live countdown ONLY after host issues StartAt
                if let Some(rem_ms) = countdown_ms {
                    ui.text(format!("{:.1}s", rem_ms as f32 / 1000.0))
                        .pos(0.0, cr.y + 0.34)
                        .anchor(0.5, 0.5)
                        .no_baseline()
                        .size(0.52)
                        .color(Color::from_rgba(92, 244, 168, 255))
                        .draw_using(&PGR_FONT);
                }
                return Ok(());
            }
            draw_rectangle(-1., -h, 2., h * 2., Color::new(0., 0., 0., 0.6));
            let o = if self.mode == GameMode::Exercise { -0.3 } else { 0. };
            let s = 0.06;
            let w = 0.05;
            let no_retry = self.mode == GameMode::NoRetry;
            draw_texture_ex(
                *res.icon_back,
                -s * 3. - w,
                -s + o,
                c,
                DrawTextureParams {
                    dest_size: Some(vec2(s * 2., s * 2.)),
                    ..Default::default()
                },
            );
            let r = Rect::new(0., o, 0., 0.).feather(s);
            let disabled_color = semi_white(res.alpha * 0.4);
            ui.fill_rect(r, (*res.icon_retry, r.feather(0.02), ScaleType::Fit, if no_retry { disabled_color } else { c }));
            draw_texture_ex(
                *res.icon_resume,
                s + w,
                -s + o,
                if self.dead { disabled_color } else { c },
                DrawTextureParams {
                    dest_size: Some(vec2(s * 2., s * 2.)),
                    ..Default::default()
                },
            );
            if res.config.interactive {
                let mut clicked = None;
                for touch in Judge::get_touches() {
                    if touch.phase != TouchPhase::Started {
                        continue;
                    }
                    let p = touch.position;
                    let p = Point::new(p.x, p.y);
                    for i in -1..=1 {
                        let ct = Point::new((s * 2. + w) * i as f32, o);
                        let d = p - ct;
                        if d.x.abs() <= s && d.y.abs() <= s {
                            clicked = Some(i);
                            break;
                        }
                    }
                }
                if no_retry && clicked == Some(0) || self.dead && clicked == Some(1) {
                    clicked = None;
                }
                let mut pos = self.music.position();
                if self.mode == GameMode::Exercise {
                    pos = tm.now();
                }
                if clicked.is_some_and(|it| it != -1) && (tm.speed - res.config.speed as f64).abs() > 0.01 {
                    debug!("recreating music");
                    self.music = res.audio.create_music(
                        res.music.clone(),
                        MusicParams {
                            amplifier: res.config.volume_music as _,
                            playback_rate: res.config.speed as _,
                            ..Default::default()
                        },
                    )?;
                }
                match clicked {
                    Some(-1) => {
                        self.should_exit = true;
                        #[cfg(target_env = "ohos")]
                        miniquad::native::set_interceptor_state(false);
                    }
                    Some(0) => {
                        reset!(self, res, tm);
                        crate::mirror::send_reset();
                        if self.mode == GameMode::Exercise {
                            self.judge.advance_to(&mut self.chart, self.exercise_range.start);
                        }
                        #[cfg(target_env = "ohos")]
                        miniquad::native::set_interceptor_state(true);
                    }
                    Some(1) => {
                        if self.mode == GameMode::Exercise && (tm.now() > self.exercise_range.end || tm.now() < self.exercise_range.start) {
                            tm.seek_to(self.exercise_range.start);
                            self.music.seek_to(self.exercise_range.start)?;
                            pos = self.exercise_range.start;
                        }
                        self.music.play()?;
                        res.time -= 3.;
                        let dst = pos - 3.;
                        if dst < 0. {
                            self.music.pause()?;
                            self.state = State::BeforeMusic;
                        } else {
                            self.music.seek_to(dst)?;
                        }
                        let now = tm.now();
                        tm.speed = res.config.speed as _;
                        tm.resume();
                        tm.seek_to(now - 3.);
                        self.pause_rewind = Some(tm.now() - 0.2);
                        #[cfg(target_env = "ohos")]
                        miniquad::native::set_interceptor_state(true);
                    }
                    _ => {}
                }
            }
            if self.mode == GameMode::Exercise {
                let asp = self.touch_scale();
                for touch in ui.ensure_touches() {
                    touch.position *= asp;
                }
                ui.scope(|ui| {
                    ui.dx(0.3);
                    ui.dy(-0.3);
                    ui.slider(tl!("speed"), 0.5..2.0, 0.05, &mut self.res.config.speed, Some(0.5));
                });
                ui.dy(0.06);
                let hw = 0.7;
                let h = 0.06;
                let eh = 0.12;
                let rad = 0.03;
                let sp = self.offset().min(0.) as f64;
                ui.fill_rect(Rect::new(-hw, -h, hw * 2., h * 2.), GRAY);
                let st = -hw + ((self.exercise_range.start - sp) / (self.res.track_length - sp)) as f32 * hw * 2.;
                let en = -hw + ((self.exercise_range.end - sp) / (self.res.track_length - sp)) as f32 * hw * 2.;
                let t = tm.now();
                let cur = -hw + ((t - sp) / (self.res.track_length - sp)) as f32 * hw * 2.;
                ui.fill_rect(Rect::new(st, -h, en - st, h * 2.), WHITE);
                ui.fill_rect(Rect::new(st, -eh, 0., eh + h).feather(0.005), BLUE);
                ui.fill_circle(st, -eh, rad, BLUE);
                if self.exercise_press.is_none() {
                    let r = ui.rect_to_global(Rect::new(st, -eh, 0., 0.).feather(rad));
                    self.exercise_press = Judge::get_touches()
                        .iter()
                        .find(|it| it.phase == TouchPhase::Started && r.contains(it.position))
                        .map(|it| (-1, it.id));
                }
                ui.fill_rect(Rect::new(en, -h, 0., eh + h).feather(0.005), RED);
                ui.fill_circle(en, eh, rad, RED);
                if self.exercise_press.is_none() {
                    let r = ui.rect_to_global(Rect::new(en, eh, 0., 0.).feather(rad));
                    self.exercise_press = Judge::get_touches()
                        .iter()
                        .find(|it| it.phase == TouchPhase::Started && r.contains(it.position))
                        .map(|it| (1, it.id));
                }
                ui.fill_rect(Rect::new(cur, -h, 0., h * 2.).feather(0.005), GREEN);
                ui.fill_circle(cur, 0., rad, GREEN);
                if self.exercise_press.is_none() {
                    let r = ui.rect_to_global(Rect::new(cur, 0., 0., 0.).feather(rad));
                    self.exercise_press = Judge::get_touches()
                        .iter()
                        .find(|it| it.phase == TouchPhase::Started && r.contains(it.position))
                        .map(|it| (0, it.id));
                }
                ui.text(fmt_time(t as f32)).pos(0., -0.23).anchor(0.5, 0.).size(0.8).draw();
                if let Some((ctrl, id)) = &self.exercise_press {
                    if let Some(touch) = Judge::get_touches().iter().rfind(|it| it.id == *id) {
                        let x = touch.position.x;
                        let p = (x + hw) as f64 / (hw * 2.) as f64 * (self.res.track_length - sp) + sp;
                        let p = if self.res.track_length - sp <= 3. || *ctrl == 0 {
                            p.clamp(sp, self.res.track_length)
                        } else {
                            p.clamp(
                                if *ctrl == -1 { sp } else { self.exercise_range.start + 3. },
                                if *ctrl == -1 {
                                    self.exercise_range.end - 3.
                                } else {
                                    self.res.track_length
                                },
                            )
                        };
                        if *ctrl == 0 {
                            tm.seek_to(p);
                            self.music.seek_to(p)?;
                            self.bad_notes.clear();
                            self.judge.reset();
                            self.chart.reset();
                            self.res.judge_line_color = self.res.res_pack.info.color_perfect();
                        } else {
                            *(if *ctrl == -1 {
                                &mut self.exercise_range.start
                            } else {
                                &mut self.exercise_range.end
                            }) = p;
                        }
                        if matches!(touch.phase, TouchPhase::Cancelled | TouchPhase::Ended) {
                            self.exercise_press = None;
                        }
                    }
                }
                ui.dy(0.2);
                let r = ui.text(tl!("to")).size(0.8).anchor(0.5, 0.).draw();
                let mut tx = ui
                    .text(fmt_time(self.exercise_range.start as f32))
                    .pos(r.x - 0.02, 0.)
                    .anchor(1., 0.)
                    .size(0.8)
                    .color(BLACK);
                let re = tx.measure();
                self.exercise_btns.0.set(tx.ui, re);
                tx.ui
                    .fill_rect(re.feather(0.01), Color::new(1., 1., 1., if self.exercise_btns.0.touching() { 0.5 } else { 1. }));
                tx.draw();

                let mut tx = ui
                    .text(fmt_time(self.exercise_range.end as f32))
                    .pos(r.right() + 0.02, 0.)
                    .size(0.8)
                    .color(BLACK);
                let re = tx.measure();
                self.exercise_btns.1.set(tx.ui, re);
                tx.ui
                    .fill_rect(re.feather(0.01), Color::new(1., 1., 1., if self.exercise_btns.1.touching() { 0.5 } else { 1. }));
                tx.draw();
                for touch in ui.ensure_touches() {
                    touch.position /= asp;
                }
            }
        }
        if let Some(time) = self.pause_rewind {
            let dt = tm.now() - time;
            let t = 3 - dt.floor() as i32;
            if t <= 0 {
                self.pause_rewind = None;
            } else {
                let a = (1. - dt as f32 / 3.) * 1.;
                let h = 1. / self.res.aspect_ratio;
                draw_rectangle(-1., -h, 2., h * 2., Color::new(0., 0., 0., a));
                ui.text(t.to_string()).anchor(0.5, 0.5).size(1.).color(c).draw();
            }
        }
        if self.res.config.touch_debug {
            for touch in Judge::get_touches() {
                ui.fill_circle(touch.position.x, touch.position.y, 0.04, Color { a: 0.4, ..RED });
            }
        }
        for pos in &self.touch_points {
            ui.fill_circle(pos.0, pos.1, 0.04, Color { a: 0.4, ..BLUE });
        }
        Ok(())
    }

    fn interactive(res: &Resource, state: &State) -> bool {
        res.config.interactive && matches!(state, State::Playing)
    }

    fn offset(&self) -> f32 {
        self.chart.offset + self.res.config.offset + self.info_offset
    }

    fn tweak_offset(&mut self, ui: &mut Ui, ita: bool) {
        let labels = OffsetPanelLabels {
            adjust_offset: tl!("adjust-offset"),
            auto_offset: tl!("auto-offset-btn"),
            analysis_prompt: tl!("analysis-prompt"),
            analysis_computing: tl!("analysis-computing"),
            cancel: tl!("offset-cancel"),
            reset: tl!("offset-reset"),
            save: tl!("offset-save"),
        };
        match self.offset_analysis.render(ui, &self.chart, &mut self.info_offset, ita, &labels) {
            Some(OffsetPanelAction::Cancel) => self.next_scene = Some(NextScene::PopWithResult(Box::new(None::<f32>))),
            Some(OffsetPanelAction::Reset) => self.info_offset = 0.,
            Some(OffsetPanelAction::Save(offset)) => self.next_scene = Some(NextScene::PopWithResult(Box::new(Some(offset)))),
            None => {}
        }
    }
    pub fn get_avg_fps(&self) -> Option<f32> {
        if self.fps_frame_count > 0 && self.fps_total_time > 0.0 {
            Some(self.fps_frame_count as f32 / self.fps_total_time as f32)
        } else {
            None
        }
    }

    pub fn force_playing_for_offline(&mut self) {
        self.state = State::Playing;
        self.res.alpha = 1.0;
    }

    fn swap_slot_view(&mut self, idx: usize) {
        let extra = &mut self.tournament_extra_views[idx];
        for ((line, saved_notes), saved_cache) in self
            .chart
            .lines
            .iter_mut()
            .zip(extra.note_judges.iter_mut())
            .zip(extra.line_caches.iter_mut())
        {
            std::mem::swap(&mut line.cache, saved_cache);
            for (note, saved_j) in line.notes.iter_mut().zip(saved_notes.iter_mut()) {
                std::mem::swap(&mut note.judge, saved_j);
            }
        }
        std::mem::swap(&mut self.judge, &mut extra.judge);
        std::mem::swap(&mut self.res.emitter, &mut extra.emitter);
        std::mem::swap(&mut self.bad_notes, &mut extra.bad_notes);
        std::mem::swap(&mut self.touch_points, &mut extra.touches);
        std::mem::swap(&mut self.res.chart_target, &mut extra.chart_target);
        std::mem::swap(&mut self.res.last_vp, &mut extra.last_vp);
        std::mem::swap(&mut self.res.camera.viewport, &mut extra.camera_vp);
        std::mem::swap(&mut self.res.camera.zoom.y, &mut extra.camera_zoom_y);
        std::mem::swap(&mut self.res.aspect_ratio, &mut extra.aspect_ratio);
    }

    fn refresh_judge_line_color(&mut self) {
        let counts = self.judge.counts();
        self.res.judge_line_color = if counts[2] + counts[3] == 0 && self.res.config.ap_fc_indicator {
            if counts[1] == 0 {
                self.res.res_pack.info.color_perfect()
            } else {
                self.res.res_pack.info.color_good()
            }
        } else {
            WHITE
        };
        self.res.judge_line_color.a *= self.res.alpha;
    }

    fn update_chart_lines_for_swapped_slot(&mut self) {
        for line in &mut self.chart.lines {
            line.object.set_time(self.res.time);
        }
        let trs: Vec<_> = self
            .chart
            .lines
            .iter()
            .map(|it| it.now_transform(&self.res, &self.chart.lines))
            .collect();
        let rotations: Vec<_> = self
            .chart
            .lines
            .iter()
            .map(|it| it.fetch_rot(&self.chart.lines))
            .collect();
        for ((line, tr), rot) in self.chart.lines.iter_mut().zip(trs).zip(rotations) {
            line.update(&mut self.res, tr, rot);
        }
    }

    fn replay_slot_history_silently(&mut self, slot: u8, unified_t: f64) -> (usize, Vec<crate::mirror::MirrorJudgeEvent>) {
        self.judge.reset();
        self.bad_notes.clear();
        for line in &mut self.chart.lines {
            for note in &mut line.notes {
                note.judge = crate::judge::JudgeStatus::NotJudged;
            }
            line.cache.reset(&line.notes);
        }
        for (_, st) in &mut self.judge.notes {
            *st = 0;
        }
        let (new_cursor, hist_events) = crate::mirror::get_slot_judgements_up_to(slot, unified_t);
        for jev in &hist_events {
            match *jev {
                crate::mirror::MirrorJudgeEvent::HoldStart {
                    time: jt,
                    line_id,
                    note_id,
                    perfect,
                } => {
                    if let Some(line) = self.chart.lines.get_mut(line_id as usize) {
                        if let Some(note) = line.notes.get_mut(note_id as usize) {
                            let hdiff = (jt - note.time).clamp(-0.5, 0.5);
                            self.judge.record_timed_diff(hdiff);
                            note.judge = crate::judge::JudgeStatus::Hold(perfect, jt, 0.0, false, f64::INFINITY);
                        }
                    }
                }
                crate::mirror::MirrorJudgeEvent::Judged {
                    time: jt,
                    line_id,
                    note_id,
                    kind,
                    diff,
                } => {
                    let tj = crate::mirror::MirrorJudgeEvent::to_judgement(kind);
                    if (line_id as usize) < self.chart.lines.len()
                        && (note_id as usize) < self.chart.lines[line_id as usize].notes.len()
                    {
                        self.chart.lines[line_id as usize].notes[note_id as usize].judge =
                            crate::judge::JudgeStatus::Judged;
                        self.judge.commit(jt, tj, line_id, note_id, diff);
                    }
                }
            }
        }
        for (line, (idx, st)) in self.chart.lines.iter().zip(self.judge.notes.iter_mut()) {
            while idx.get(*st).is_some_and(|id| {
                matches!(line.notes[*id as usize].judge, crate::judge::JudgeStatus::Judged)
            }) {
                *st += 1;
            }
        }
        (new_cursor, hist_events)
    }

    fn apply_due_mirror_events(
        &mut self,
        due_events: Vec<crate::mirror::MirrorJudgeEvent>,
        play_audio: bool,
    ) {
        for jev in due_events {
            match jev {
                crate::mirror::MirrorJudgeEvent::HoldStart {
                    time: jt,
                    line_id,
                    note_id,
                    perfect,
                } => {
                    if let Some(line) = self.chart.lines.get_mut(line_id as usize) {
                        if let Some(note) = line.notes.get_mut(note_id as usize) {
                            if matches!(note.judge, crate::judge::JudgeStatus::NotJudged) {
                                let hdiff = (jt - note.time).clamp(-0.5, 0.5);
                                self.judge.record_timed_diff(hdiff);
                                if play_audio {
                                    note.hitsound.play(&mut self.res);
                                }
                                note.judge = crate::judge::JudgeStatus::Hold(perfect, jt, 0.0, false, f64::INFINITY);
                            }
                        }
                    }
                }
                crate::mirror::MirrorJudgeEvent::Judged {
                    time: jt,
                    line_id,
                    note_id,
                    kind,
                    diff,
                } => {
                    let tj = crate::mirror::MirrorJudgeEvent::to_judgement(kind);
                    if (line_id as usize) < self.chart.lines.len()
                        && (note_id as usize) < self.chart.lines[line_id as usize].notes.len()
                        && !matches!(
                            self.chart.lines[line_id as usize].notes[note_id as usize].judge,
                            crate::judge::JudgeStatus::Judged
                        )
                    {
                        {
                            let line = &mut self.chart.lines[line_id as usize];
                            line.object.set_time(jt);
                            let note = &mut line.notes[note_id as usize];
                            note.object.set_time(jt);
                            note.judge = crate::judge::JudgeStatus::Judged;
                        }
                        let line = &self.chart.lines[line_id as usize];
                        let note = &line.notes[note_id as usize];
                        let is_hold = matches!(note.kind, crate::core::NoteKind::Hold { .. });
                        let line_tr = line.now_transform(&self.res, &self.chart.lines);
                        self.judge.commit(jt, tj, line_id, note_id, diff);
                        let play_sfx = match tj {
                            crate::judge::Judgement::Perfect => {
                                let rot = note.rotation(line);
                                let color = note
                                    .fx_color
                                    .unwrap_or_else(|| self.res.res_pack.info.fx_perfect());
                                let model = line_tr * note.object.now(&self.res);
                                self.res.with_model(model, |res| res.emit_at_origin(rot, color));
                                !is_hold
                            }
                            crate::judge::Judgement::Good => {
                                let rot = note.rotation(line);
                                let color = note
                                    .fx_color
                                    .unwrap_or_else(|| self.res.res_pack.info.fx_good());
                                let model = line_tr * note.object.now(&self.res);
                                self.res.with_model(model, |res| res.emit_at_origin(rot, color));
                                !is_hold
                            }
                            crate::judge::Judgement::Bad => {
                                if !is_hold {
                                    let mut mat = line_tr;
                                    if !note.above {
                                        mat.append_nonuniform_scaling_mut(&Vector::new(1., -1.));
                                    }
                                    let incline_sin = line
                                        .incline
                                        .now_opt()
                                        .map(|it| it.to_radians().sin())
                                        .unwrap_or_default();
                                    mat *= note.now_transform(
                                        &self.res,
                                        &line.ctrl_obj.borrow_mut(),
                                        ((note.height - line.height.now() as f64)
                                            / self.res.aspect_ratio as f64
                                            * note.speed)
                                            as f32,
                                        incline_sin,
                                    );
                                    self.bad_notes.push(BadNote {
                                        time: jt,
                                        kind: note.kind.clone(),
                                        matrix: mat,
                                    });
                                }
                                false
                            }
                            crate::judge::Judgement::Miss => false,
                        };
                        if play_audio && play_sfx {
                            let hs = self.chart.lines[line_id as usize].notes[note_id as usize]
                                .hitsound
                                .clone();
                            hs.play(&mut self.res);
                        }
                    }
                }
            }
        }
        for (line, (idx, st)) in self.chart.lines.iter().zip(self.judge.notes.iter_mut()) {
            while idx.get(*st).is_some_and(|id| {
                matches!(line.notes[*id as usize].judge, crate::judge::JudgeStatus::Judged)
            }) {
                *st += 1;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_single_viewport(
        &mut self,
        tm: &mut TimeManager,
        ui: &mut Ui,
        sub_vp: (i32, i32, i32, i32),
        full_h: i32,
        dt: f32,
        is_sub_viewport: bool,
        hide_bottom_meta: bool,
        emit_weblive: bool,
    ) -> Result<()> {
        let saved_vp = ui.viewport;
        let saved_top = ui.top;
        ui.viewport = sub_vp;
        ui.top = sub_vp.3 as f32 / sub_vp.2.max(1) as f32;

        self.refresh_judge_line_color();

        let res = &mut self.res;
        if !crate::rephi::is_offline_rendering() {
            if let Some(global_rt) = crate::ui::get_global_ui_render_target() {
                res.camera.render_target = Some(global_rt);
            }
        }
        let asp = ui.viewport.2 as f32 / ui.viewport.3.max(1) as f32;
        res.update_size(ui.viewport);
        set_camera(&res.camera);

        #[cfg(target_env = "ohos")]
        if !is_sub_viewport {
            crate::mirror::set_local_screen_size(ui.viewport.2.max(1) as u32, ui.viewport.3.max(1) as u32);
        }

        let msaa = res.config.sample_count > 1;
        let has_active_effect = !res.no_effect
            && (self.chart.extra.effects.iter().any(|e| e.is_active())
                || self.effects.iter().any(|e| e.is_active()));
        let use_target = res.chart_target.is_some() && (msaa || has_active_effect);

        let sub_scissor = if is_sub_viewport && !use_target {
            let top_y = (full_h - (sub_vp.1 + sub_vp.3)).max(0);
            Some((sub_vp.0, top_y, sub_vp.2, sub_vp.3))
        } else {
            None
        };

        let chart_onto = if use_target {
            res.chart_target
                .as_ref()
                .map(|it| if msaa { it.input() } else { it.output() })
                .or(res.camera.render_target)
        } else {
            res.camera.render_target
        };
        push_camera_state();
        set_camera(&Camera2D {
            zoom: vec2(1., -asp),
            viewport: if use_target { None } else { Some(ui.viewport) },
            render_target: chart_onto,
            ..Default::default()
        });
        self.gl.quad_gl.scissor(sub_scissor);
        if use_target || !is_sub_viewport {
            clear_background(BLACK);
        } else {
            let sh = 1.0 / asp.max(0.01);
            draw_rectangle(-1.0, -sh, 2.0, sh * 2.0, BLACK);
        }
        draw_background(*res.background);
        pop_camera_state();

        let chart_target_vp = if use_target {
            let vp = res.camera.viewport.unwrap();
            let (fw, fh) = res.chart_target.as_ref().unwrap().dim();
            let sx = fw as f32 / ui.viewport.2.max(1) as f32;
            let sy = fh as f32 / ui.viewport.3.max(1) as f32;
            Some((
                ((vp.0 - ui.viewport.0) as f32 * sx).round() as i32,
                ((vp.1 - ui.viewport.1) as f32 * sy).round() as i32,
                (vp.2 as f32 * sx).round() as i32,
                (vp.3 as f32 * sy).round() as i32,
            ))
        } else {
            res.camera.viewport
        };
        self.gl.quad_gl.render_pass(chart_onto.map(|it| it.render_pass));
        self.gl.quad_gl.viewport(chart_target_vp);
        self.gl.quad_gl.scissor(sub_scissor);

        let h = 1. / res.aspect_ratio;
        draw_rectangle(-1., -h, 2., h * 2., Color::new(0., 0., 0., res.alpha * res.info.background_dim));

        self.chart.render(ui, res);

        if emit_weblive && crate::weblive::has_clients() {
            let mut wl_lines = Vec::with_capacity(self.chart.lines.len().min(64));
            let mut wl_notes = Vec::with_capacity(128);
            let flip_x = if res.config.flip_x() { -1.0f32 } else { 1.0f32 };
            for line in &self.chart.lines {
                let pos = line.fetch_pos(res, &self.chart.lines);
                let rot_rad = line.fetch_rot(&self.chart.lines).to_radians();
                let alpha = line.object.alpha.now_opt().unwrap_or(1.0).clamp(0.0, 1.0);
                let col = line.color.now_opt().unwrap_or(res.judge_line_color);
                if alpha > 0.01 {
                    wl_lines.push(crate::weblive::WebJudgeLine {
                        x: pos.x * flip_x,
                        y: pos.y,
                        rot: rot_rad * flip_x,
                        alpha,
                        r: (col.r * 255.0).clamp(0.0, 255.0) as u8,
                        g: (col.g * 255.0).clamp(0.0, 255.0) as u8,
                        b: (col.b * 255.0).clamp(0.0, 255.0) as u8,
                    });
                }
                let line_h = line.height.now() as f64;
                let cos_r = rot_rad.cos();
                let sin_r = rot_rad.sin();
                for note in &line.notes {
                    if matches!(note.judge, crate::judge::JudgeStatus::Judged) {
                        continue;
                    }
                    if note.fake && note.time <= res.time {
                        continue;
                    }
                    let dy = (note.height - line_h) as f32 * note.speed as f32;
                    let (kind_u8, hold_len) = match note.kind {
                        crate::core::NoteKind::Click => (0u8, 0.0f32),
                        crate::core::NoteKind::Hold { end_height, end_time } => {
                            if end_time <= res.time {
                                continue;
                            }
                            let eff_h = line_h.max(note.height);
                            (1u8, ((end_height - eff_h).max(0.0) as f32) * note.speed as f32)
                        }
                        crate::core::NoteKind::Drag => (2u8, 0.0f32),
                        crate::core::NoteKind::Flick => (3u8, 0.0f32),
                    };
                    if dy < -0.05 && hold_len <= 0.001 {
                        continue;
                    }
                    if dy > 2.4 {
                        continue;
                    }
                    let lx = note.object.translation.0.now();
                    let ly = dy.max(0.0) * if note.above { 1.0 } else { -1.0 };
                    let wx = (pos.x + lx * cos_r - ly * sin_r) * flip_x;
                    let wy = pos.y + lx * sin_r + ly * cos_r;
                    let n_alpha = note.object.alpha.now_opt().unwrap_or(1.0).clamp(0.0, 1.0);
                    wl_notes.push(crate::weblive::WebNote {
                        x: wx,
                        y: wy,
                        rot: (rot_rad + if note.above { 0.0 } else { std::f32::consts::PI }) * flip_x,
                        kind: kind_u8,
                        multi: note.multiple_hint,
                        hold_len,
                        alpha: n_alpha,
                    });
                    if wl_notes.len() >= 240 {
                        break;
                    }
                }
            }
            crate::weblive::push_prpr_frame(crate::weblive::WebPrprFrame {
                aspect: res.aspect_ratio,
                bg_dim: res.alpha * res.info.background_dim,
                combo: self.judge.combo(),
                score: self.judge.score(),
                lines: wl_lines,
                notes: wl_notes,
                fx: Vec::new(),
            });
        }

        self.gl.quad_gl.render_pass(if use_target {
            res.chart_target
                .as_ref()
                .map(|it| it.output().render_pass)
                .or_else(|| res.camera.render_pass())
        } else {
            res.camera.render_pass()
        });
        self.gl.quad_gl.scissor(sub_scissor);

        self.bad_notes.retain(|dummy| dummy.render(res));
        if res.config.particle {
            res.emitter.draw(dt);
        }
        Judge::set_touch_viewport(self.res.camera.viewport);
        let ui_res = self.ui(ui, tm, hide_bottom_meta).and_then(|_| self.overlay_ui(ui, tm));
        Judge::set_touch_viewport(None);
        self.gl.quad_gl.scissor(None);
        if let Err(err) = ui_res {
            ui.viewport = saved_vp;
            ui.top = saved_top;
            return Err(err);
        }

        if !is_sub_viewport && self.mode == GameMode::TweakOffset {
            push_camera_state();
            self.gl.quad_gl.viewport(None);
            set_camera(&Camera2D {
                zoom: vec2(1., -screen_aspect()),
                render_target: if use_target {
                    self.res.chart_target.as_ref().map(|it| it.output()).or(self.res.camera.render_target)
                } else {
                    self.res.camera.render_target
                },
                ..Default::default()
            });
            Judge::set_touch_viewport(Some(ui.viewport));
            self.tweak_offset(ui, Self::interactive(&self.res, &self.state));
            Judge::set_touch_viewport(None);
            pop_camera_state();
        }

        if use_target && !self.res.no_effect && !self.effects.is_empty() {
            push_camera_state();
            set_camera(&Camera2D {
                zoom: vec2(1., asp),
                ..Default::default()
            });
            for e in &self.effects {
                e.render(&mut self.res);
            }
            pop_camera_state();
        }
        if use_target {
            if let Some(target) = &self.res.chart_target {
                self.gl.flush();
                push_camera_state();
                self.gl.quad_gl.viewport(None);
                set_camera(&Camera2D {
                    zoom: vec2(1., asp),
                    render_target: self.res.camera.render_target,
                    viewport: Some(ui.viewport),
                    ..Default::default()
                });
                draw_texture_ex(
                    target.output().texture,
                    -1.,
                    -ui.top,
                    WHITE,
                    DrawTextureParams {
                        dest_size: Some(vec2(2., ui.top * 2.)),
                        ..Default::default()
                    },
                );
                pop_camera_state();
            }
        }

        ui.viewport = saved_vp;
        ui.top = saved_top;
        Ok(())
    }

    fn render_slot_into_rect(
        &mut self,
        tm: &mut TimeManager,
        ui: &mut Ui,
        slot: u8,
        active_slot: u8,
        rect: Rect,
        full_vp: (i32, i32, i32, i32),
        full_top: f32,
        dt: f32,
        is_sub_viewport: bool,
        hide_bottom_meta: bool,
    ) -> Result<(u32, f32, u32, [u32; 4])> {
        let (fx, fy, fw, fh) = full_vp;
        let sub_vp = if !is_sub_viewport {
            full_vp
        } else {
            let vx = fx + (((rect.x + 1.0) * 0.5) * fw as f32).round() as i32;
            let vw = (((rect.w * 0.5) * fw as f32).round() as i32).max(16);
            let top_px = (((rect.y + full_top) / (2.0 * full_top).max(1e-4)) * fh as f32).round() as i32;
            let vh = (((rect.h / (2.0 * full_top).max(1e-4)) * fh as f32).round() as i32).max(16);
            let vy = (fy + fh - top_px - vh).max(fy);
            (vx, vy, vw, vh)
        };

        if slot == active_slot {
            self.render_single_viewport(
                tm,
                ui,
                sub_vp,
                fh,
                dt,
                is_sub_viewport,
                hide_bottom_meta,
                true,
            )?;
            let sc = self.judge.score();
            let acc = (self.judge.real_time_accuracy() * 100.0) as f32;
            let combo = self.judge.combo();
            let counts = self.judge.counts();
            Ok((sc, acc, combo, counts))
        } else if let Some(idx) = self.tournament_extra_views.iter().position(|v| v.slot == slot) {
            self.swap_slot_view(idx);
            let res = self.render_single_viewport(
                tm,
                ui,
                sub_vp,
                fh,
                dt,
                is_sub_viewport,
                hide_bottom_meta,
                false,
            );
            let stats = (
                self.judge.score(),
                (self.judge.real_time_accuracy() * 100.0) as f32,
                self.judge.combo(),
                self.judge.counts(),
            );
            self.swap_slot_view(idx);
            res?;
            Ok(stats)
        } else {
            self.render_single_viewport(
                tm,
                ui,
                sub_vp,
                fh,
                dt,
                is_sub_viewport,
                hide_bottom_meta,
                false,
            )?;
            Ok((0, 100.0, 0, [0; 4]))
        }
    }
}

impl Scene for GameScene {
    fn enter(&mut self, tm: &mut TimeManager, target: Option<RenderTarget>) -> Result<()> {
        self.judge
            .set_challenge_mode(self.res.config.judge_mode == crate::config::JudgeMode::Challenge);
        let _ = self.gl;
        crate::mirror::set_in_game_scene(true);
        if crate::mirror::sender_enabled() {
            crate::mirror::notify_tablet_chart_ready();
        } else if crate::mirror::receiver_enabled() && !crate::rephi::is_offline_rendering() {
            let mut chart_notes = Vec::new();
            let mut note_meta: Vec<Vec<(f64, u8)>> = Vec::with_capacity(self.chart.lines.len());
            for line in &self.chart.lines {
                let mut line_meta = Vec::with_capacity(line.notes.len());
                for note in &line.notes {
                    let (kind, end_time) = match note.kind {
                        crate::core::NoteKind::Click => (0u8, note.time),
                        crate::core::NoteKind::Hold { end_time, .. } => (1u8, end_time),
                        crate::core::NoteKind::Drag => (2u8, note.time),
                        crate::core::NoteKind::Flick => (3u8, note.time),
                    };
                    line_meta.push((note.time, kind));
                    if !note.fake {
                        chart_notes.push(crate::track_window::ChartNoteEntry {
                            time: note.time,
                            end_time,
                            kind,
                        });
                    }
                }
                note_meta.push(line_meta);
            }
            crate::track_window::set_chart_notes(
                self.res.info.name.clone(),
                self.res.info.id,
                self.res.info.level.clone(),
                self.res.info.difficulty,
                self.res.track_length,
                chart_notes,
            );
            crate::meta_window::remove_matching_queue_item(self.res.info.id, &self.res.info.name);
            crate::mirror::set_tournament_chart_note_meta(
                self.judge.result().num_of_notes,
                self.res.track_length,
                note_meta,
            );
            crate::smtc::set_paused_track(
                self.res.info.name.clone(),
                self.res.info.composer.clone(),
                self.res.info.level.clone(),
                crate::mirror::get_preview_cover_path(),
                self.res.track_length,
            );
            self.tournament_rendered_slot = None;
            self.tournament_judge_cursor = 0;
            self.tournament_extra_views.clear();
            crate::mirror::notify_pc_chart_ready();
        }
        #[cfg(target_arch = "wasm32")]
        on_game_start();
        #[cfg(target_env = "ohos")]
        miniquad::native::set_interceptor_state(true);
        self.music = Self::new_music(&mut self.res)?;
        self.res.camera.render_target = target;
        tm.speed = self.res.config.speed as _;
        tm.adjust_time = self.res.config.adjust_time;
        reset!(self, self.res, tm);
        if crate::mirror::tablet_tournament_mode() && !crate::mirror::is_sync_start_ready() {
            // Tournament mode: preload chart and hold paused cleanly at timeline 0 until host issues StartAt!
            self.tournament_waiting_start = true;
            self.state = State::BeforeMusic;
            self.res.alpha = 1.0;
            self.res.time = 0.0;
            tm.seek_to(0.0);
            tm.pause();
            let _ = self.music.pause();
        } else {
            self.tournament_waiting_start = false;
        }
        set_camera(&self.res.camera);
        self.first_in = true;
        Ok(())
    }

    fn pause(&mut self, tm: &mut TimeManager) -> Result<()> {
        if !tm.paused() {
            self.pause_rewind = None;
            self.music.pause()?;
            tm.pause();
        }
        #[cfg(target_env = "ohos")]
        miniquad::native::set_interceptor_state(false);
        Ok(())
    }

    fn resume(&mut self, tm: &mut TimeManager) -> Result<()> {
        if self.tournament_waiting_start {
            return Ok(());
        }
        if !matches!(self.state, State::Playing) {
            tm.resume();
        }
        Ok(())
    }

    fn update(&mut self, tm: &mut TimeManager) -> Result<()> {
        self.offset_analysis
            .update(&self.chart, &self.res, self.info_offset, tm.real_time() as f32);

        self.res.audio.recover_if_needed()?;
        if matches!(self.state, State::Playing) && !self.audio_offloaded {
            tm.update(self.music.position());
        }
        if self.mode == GameMode::Exercise && tm.now() > self.exercise_range.end && !tm.paused() {
            let state = self.state.clone();
            reset!(self, self.res, tm);
            self.state = state;
            tm.seek_to(self.exercise_range.start);
            tm.pause();
            self.music.pause()?;
            #[cfg(target_env = "ohos")]
            miniquad::native::set_interceptor_state(false);
        }
        let offset = self.offset();
        // Tournament mode hard hold at timeline 0: NEVER auto-start on timeout!
        // Only unlock when host broadcasts TournamentStartAt and synchronized clock reaches target.
        if self.tournament_waiting_start {
            let tm_jm = crate::mirror::tablet_tournament_judge_mode();
            if self.res.config.judge_mode != tm_jm {
                self.res.config.judge_mode = tm_jm;
                self.judge
                    .set_challenge_mode(tm_jm == crate::config::JudgeMode::Challenge);
            }
            if crate::mirror::has_tablet_tournament_launch()
                || !crate::mirror::tablet_tournament_mode()
                || crate::mirror::take_tablet_tournament_abort()
            {
                self.should_exit = true;
                return Ok(());
            }
            if crate::mirror::is_sync_start_ready() {
                self.tournament_waiting_start = false;
                self.state = State::BeforeMusic;
                self.res.alpha = 1.0;
                tm.reset();
                tm.seek_to(offset.min(0.) as f64);
                self.last_update_time = tm.real_time();
            } else {
                if !tm.paused() {
                    tm.pause();
                }
                let _ = self.music.pause();
                self.res.alpha = 1.0;
                self.res.time = 0.0;
                self.chart.update(&mut self.res);
                if crate::mirror::sender_enabled() {
                    crate::mirror::send_frame(1, 0.0, 0.0, true, &[], &[]);
                }
                return Ok(());
            }
        }
        if crate::mirror::tablet_tournament_mode() && !self.tournament_waiting_start {
            if crate::mirror::take_tablet_tournament_abort() || crate::mirror::has_tablet_tournament_launch() {
                let _ = self.music.pause();
                tm.pause();
                self.should_exit = true;
                return Ok(());
            }
            let host_paused = crate::mirror::tablet_tournament_paused();
            if host_paused && !tm.paused() {
                let _ = self.music.pause();
                tm.pause();
                self.pause_rewind = None;
            } else if !host_paused && tm.paused() {
                // Standard Phira 3-second rewind pre-roll on tournament resume
                let pos = self.music.position();
                let dst = pos - 3.0;
                self.res.time -= 3.0;
                if dst < 0.0 {
                    let _ = self.music.pause();
                    self.state = State::BeforeMusic;
                } else {
                    let _ = self.music.seek_to(dst);
                    let _ = self.music.play();
                }
                let now = tm.now();
                tm.speed = self.res.config.speed as _;
                tm.resume();
                tm.seek_to(now - 3.0);
                self.pause_rewind = Some(tm.now() - 0.2);
            }
            if host_paused {
                return Ok(());
            }
        }
        // High-precision NTP/RTT clock sync barrier (normal single-tablet mode): both sides wait until scheduled future start timestamp!
        if matches!(self.state, State::Starting) && !crate::rephi::is_offline_rendering() && !cfg!(target_arch = "wasm32") {
            let connected = crate::mirror::get_connected_peer().is_some();
            if connected
                && !crate::mirror::tablet_tournament_mode()
                && (crate::mirror::sender_enabled() || crate::mirror::receiver_enabled())
                && !crate::mirror::is_sync_start_ready()
                && tm.real_time() < 4.5
            {
                tm.reset();
                return Ok(());
            }
        }
        let time = tm.now();
        let time = match self.state {
            State::Starting => {
                if time >= Self::BEFORE_TIME {
                    self.res.alpha = 1.;
                    self.state = State::BeforeMusic;
                    tm.reset();
                    tm.seek_to(if self.mode == GameMode::Exercise {
                        self.exercise_range.start
                    } else {
                        offset.min(0.) as f64
                    });
                    self.last_update_time = tm.real_time();
                    if self.first_in && self.mode == GameMode::Exercise {
                        tm.pause();
                        self.first_in = false;
                    }
                    tm.now()
                } else {
                    #[cfg(target_os = "windows")]
                    {
                        // wtf bro. why must particles exist on Windows?
                        let emitter_config = self.res.emitter.emitter.config.clone();
                        let emitter_square_config = self.res.emitter.emitter_square.config.clone();
                        self.res.emitter.emitter.config.size = 0.0;
                        self.res.emitter.emitter_square.config.size = 0.0;
                        self.res.emitter.emitter.emit(vec2(0.0, 0.0), 1);
                        self.res.emitter.emitter_square.emit(vec2(0.0, 0.0), 1);
                        self.res.emitter.emitter.config = emitter_config;
                        self.res.emitter.emitter_square.config = emitter_square_config;
                    }
                    self.res.alpha = (1. - (1. - time / Self::BEFORE_TIME).powi(3)) as f32;
                    if self.mode == GameMode::Exercise {
                        self.exercise_range.start
                    } else {
                        offset as f64
                    }
                }
            }
            State::BeforeMusic => {
                if time >= 0.0 {
                    self.music.seek_to(time)?;
                    if !tm.paused() {
                        self.music.play()?;
                    }
                    self.state = State::Playing;
                }
                time
            }
            State::Playing => {
                if time > self.res.track_length + WAIT_TIME {
                    self.state = State::Ending;
                    #[cfg(target_env = "ohos")]
                    miniquad::native::set_interceptor_state(false);
                }
                time
            }
            State::Ending => {
                let t = time - self.res.track_length - WAIT_TIME;
                if t >= AFTER_TIME + 0.3 {
                    let mut record_data = None;
                    // TODO strengthen the protection
                    #[cfg(closed)]
                    if let Some(upload_fn) = &self.upload_fn {
                        if !self.res.config.offline_mode
                            && !self.res.config.mods.intersects(Mods::UNRATED)
                            && !self.res.config.use_keyboard
                            && self.res.config.speed >= 1.0 - 1e-3
                        {
                            if let Some(player) = &self.player {
                                if let Some(chart) = &self.res.info.id {
                                    record_data = Some(encode_record(self, player.id, *chart));
                                }
                            }
                        }
                    }
                    let result = self.judge.result();
                    let record = if self.res.config.mods.intersects(Mods::UNRATED) || self.res.config.speed < 1.0 - 1e-3 {
                        None
                    } else {
                        Some(SimpleRecord {
                            score: result.score as _,
                            accuracy: result.accuracy as _,
                            full_combo: result.max_combo == result.num_of_notes,
                        })
                    };
                    self.next_scene = match self.mode {
                        GameMode::Normal | GameMode::NoRetry | GameMode::View => {
                            let historic_best = self.player.as_ref().map_or(0, |it| it.historic_best);
                            if let Some(new_rec) = &record {
                                if let Some(f) = &self.save_fn {
                                    f(new_rec.clone())?;
                                }
                                if let Some(best) = &mut self.best_record {
                                    best.update(new_rec);
                                } else {
                                    self.best_record = record.clone();
                                }
                                if let Some(best) = &self.best_record {
                                    if let Some(player) = &mut self.player {
                                        player.historic_best = player.historic_best.max(best.score as _);
                                    }
                                }
                            }
                            if crate::mirror::receiver_enabled() {
                                crate::mirror::set_in_game_scene(false);
                                if crate::mirror::host_tournament_mode() {
                                    crate::mirror::notify_tournament_round_ended();
                                }
                                let res_summary = self.judge.result();
                                crate::track_window::enter_ending_summary(
                                    res_summary.score,
                                    res_summary.accuracy as f32,
                                    res_summary.max_combo,
                                    res_summary.num_of_notes,
                                    res_summary.counts,
                                    res_summary.early,
                                    res_summary.late,
                                );
                                crate::weblive::clear_prpr_frame();
                                crate::smtc::pause_at_end(self.res.track_length);
                            }
                            Some(NextScene::Overlay(Box::new(EndingScene::new(
                                self.res.background.clone(),
                                self.res.illustration.clone(),
                                self.res.player.clone(),
                                self.res.icons.clone(),
                                self.res.icon_retry.clone(),
                                self.res.icon_proceed.clone(),
                                self.res.mod_icons.clone(),
                                self.res.info.clone(),
                                self.judge.result(),
                                &self.res.config,
                                self.res.res_pack.ending.clone(),
                                self.upload_fn.as_ref().map(Arc::clone),
                                self.player.as_ref().map(|it| it.rks),
                                historic_best,
                                record_data,
                                self.best_record.clone(),
                                if self.res.config.show_avg_fps { self.get_avg_fps() } else { None },
                            )?)))
                        }
                        GameMode::TweakOffset => Some(NextScene::PopWithResult(Box::new(None::<f32>))),
                        GameMode::Exercise => None,
                    };
                }
                self.res.alpha = (1. - (t / AFTER_TIME).min(1.).powi(2)) as f32;
                self.res.track_length
            }
        };
        let time = (time - offset as f64).max(0.);
        self.res.time = time;
        if !tm.paused() && self.pause_rewind.is_none() && self.mode != GameMode::View {
            self.gl.quad_gl.viewport(self.res.camera.viewport);
            self.judge.update(&mut self.res, &mut self.chart, &mut self.bad_notes);
            self.gl.quad_gl.viewport(None);
        }
        if let Some(update) = &mut self.update_fn {
            update(self.res.time, &mut self.res, &mut self.judge);
        }
        if crate::mirror::sender_enabled() {
            let state_phase = match self.state {
                State::Starting => 0,
                State::BeforeMusic => 1,
                State::Playing => 2,
                State::Ending => 3,
            };
            let vp = crate::ext::get_viewport();
            let flip_x = self.res.config.flip_x();
            let active_touches: Vec<(f32, f32)> = touches()
                .into_iter()
                .filter(|t| !matches!(t.phase, TouchPhase::Ended | TouchPhase::Cancelled))
                .map(|t| {
                    let mut x = (t.position.x - vp.0 as f32) / vp.2 as f32 * 2. - 1.;
                    let y = ((t.position.y - (screen_height() - (vp.1 + vp.3) as f32)) / vp.3 as f32 * 2. - 1.)
                        / (vp.2 as f32 / vp.3 as f32);
                    if flip_x {
                        x *= -1.;
                    }
                    (x, y)
                })
                .collect();
            let mut mirror_judgements = Vec::new();
            {
                let mut j_guard = self.judge.judgements.borrow_mut();
                if self.mirror_judge_cursor > j_guard.len() {
                    self.mirror_judge_cursor = 0;
                }
                for &(jt, line_id, note_id, res_kind) in &j_guard[self.mirror_judge_cursor..] {
                    match res_kind {
                        Ok(tj) => {
                            let (note_time, is_timed_note) = self
                                .chart
                                .lines
                                .get(line_id as usize)
                                .and_then(|l| l.notes.get(note_id as usize))
                                .map(|n| (n.time, matches!(n.kind, crate::core::NoteKind::Click)))
                                .unwrap_or((jt, false));
                            // Only Click (Tap) has a real timing diff on Judged;
                            // Hold diff is captured at HoldStart, Drag/Flick are auto-Perfect sweep notes.
                            let diff = if matches!(tj, crate::judge::Judgement::Miss) || !is_timed_note {
                                0.0
                            } else {
                                (jt - note_time).clamp(-0.5, 0.5)
                            };
                            mirror_judgements.push(crate::mirror::MirrorJudgeEvent::Judged {
                                time: jt,
                                line_id,
                                note_id,
                                kind: crate::mirror::MirrorJudgeEvent::from_judgement(tj),
                                diff,
                            });
                        }
                        Err(perfect) => {
                            mirror_judgements.push(crate::mirror::MirrorJudgeEvent::HoldStart {
                                time: jt,
                                line_id,
                                note_id,
                                perfect,
                            });
                        }
                    }
                }
                if self.update_fn.is_none() {
                    j_guard.clear();
                    self.mirror_judge_cursor = 0;
                } else {
                    self.mirror_judge_cursor = j_guard.len();
                }
            }
            crate::mirror::send_frame(
                state_phase,
                tm.now(),
                self.res.time,
                tm.paused(),
                &active_touches,
                &mirror_judgements,
            );
        }
        if crate::mirror::receiver_enabled() {
            if crate::mirror::has_pending_launch() {
                self.should_exit = true;
            }
            let is_host_tournament = crate::mirror::host_tournament_mode();
            let mut tournament_unified_res_t: Option<f64> = None;
            let mut pushed_plt_this_frame = false;
            if is_host_tournament {
                if let Some(clock_opt) = crate::mirror::tournament_host_clock_sec() {
                    match clock_opt {
                        None => {
                            // Holding cleanly at 0.0 during the 1.5s + uniform delay pre-start window
                            self.res.alpha = 1.0;
                            self.state = State::BeforeMusic;
                            if !tm.paused() {
                                tm.pause();
                            }
                            let _ = self.music.pause();
                            tm.seek_to(0.0);
                            self.res.time = 0.0;
                            tournament_unified_res_t = Some(0.0);
                            crate::smtc::update_progress(0.0, self.res.track_length, true);
                        }
                        Some(host_t) => {
                            self.res.alpha = 1.0;
                            if !matches!(self.state, State::Playing | State::Ending) {
                                self.state = State::Playing;
                                tm.reset();
                                tm.seek_to(host_t);
                                let _ = self.music.seek_to(host_t);
                                let _ = self.music.play();
                            }
                            let host_paused = crate::mirror::host_tournament_is_paused();
                            if host_paused {
                                if !tm.paused() {
                                    tm.pause();
                                    let _ = self.music.pause();
                                    self.pause_rewind = None;
                                }
                            } else if tm.paused() {
                                tm.resume();
                                tm.seek_to(host_t);
                                if host_t < 0.0 {
                                    let _ = self.music.pause();
                                    self.state = State::BeforeMusic;
                                } else {
                                    let _ = self.music.seek_to(host_t);
                                    let _ = self.music.play();
                                }
                                self.pause_rewind = Some(tm.now() - 0.2);
                                self.tournament_rendered_slot = None;
                                self.tournament_extra_views.clear();
                            }
                            if (tm.now() - host_t).abs() > 0.015 {
                                tm.seek_to(host_t);
                            }
                            if !host_paused
                                && matches!(self.state, State::Playing)
                                && (self.music.position() - host_t).abs() > 0.08
                            {
                                let _ = self.music.seek_to(host_t);
                            }
                            let unified_res = (host_t - offset as f64).max(0.0);
                            self.res.time = unified_res;
                            tournament_unified_res_t = Some(unified_res);
                            crate::smtc::update_progress(unified_res, self.res.track_length, host_paused);
                        }
                    }
                }
            }
            let show_touches = std::env::var("PHIRA_MIRROR_HIDE_TOUCHES").ok().as_deref() != Some("1");
            for ev in crate::mirror::drain_game_events() {
                match ev {
                    crate::mirror::GameSyncEvent::Reset => {
                        if !is_host_tournament {
                            reset!(self, self.res, tm);
                        }
                    }
                    crate::mirror::GameSyncEvent::ChartEnd => {
                        let _ = self.music.pause();
                        tm.pause();
                        crate::track_window::clear_active_chart();
                        crate::weblive::clear_prpr_frame();
                        crate::weblive::set_cover(None);
                        crate::smtc::stop();
                        self.should_exit = true;
                    }
                    crate::mirror::GameSyncEvent::Frame {
                        state_phase,
                        tm_now,
                        res_time,
                        paused,
                        touches,
                        judgements,
                    } => {
                        let effective_res_time = if let Some(unified_t) = tournament_unified_res_t {
                            // Tournament mode: keep PL/PLT locked to the host's uniform-delay clock
                            // so switching cameras never causes chart or timeline jumps!
                            unified_t
                        } else {
                            if state_phase == 2 && !matches!(self.state, State::Playing | State::Ending) {
                                self.res.alpha = 1.0;
                                self.state = State::Playing;
                                tm.reset();
                                tm.seek_to(tm_now);
                                if tm_now >= 0.0 {
                                    let _ = self.music.seek_to(tm_now);
                                    if !paused {
                                        let _ = self.music.play();
                                    }
                                }
                            } else if state_phase == 1 && matches!(self.state, State::Starting) {
                                self.res.alpha = 1.0;
                                self.state = State::BeforeMusic;
                                tm.reset();
                                tm.seek_to(tm_now);
                            }
                            if paused && !tm.paused() {
                                tm.pause();
                                let _ = self.music.pause();
                            } else if !paused && tm.paused() {
                                tm.resume();
                                if matches!(self.state, State::Playing) {
                                    let _ = self.music.play();
                                }
                            }
                            if paused {
                                // Lock tm.now() to tablet's exact paused timestamp so PC never twitches!
                                if (tm.now() - tm_now).abs() > 1e-4 {
                                    tm.seek_to(tm_now);
                                }
                            } else {
                                if (tm.now() - tm_now).abs() > 0.04 {
                                    tm.seek_to(tm_now);
                                }
                                if matches!(self.state, State::Playing)
                                    && tm_now >= 0.0
                                    && (self.music.position() - tm_now).abs() > 0.08
                                {
                                    let _ = self.music.seek_to(tm_now);
                                }
                            }
                            self.res.time = res_time;
                            crate::smtc::update_progress(res_time, self.res.track_length, paused);
                            res_time
                        };
                        if crate::track_window::is_active() {
                            let mut track_j: Vec<(f64, u8, f64, bool, u8)> = Vec::new();
                            for j in &judgements {
                                match *j {
                                    crate::mirror::MirrorJudgeEvent::HoldStart {
                                        time,
                                        line_id,
                                        note_id,
                                        perfect,
                                    } => {
                                        let note_time = self
                                            .chart
                                            .lines
                                            .get(line_id as usize)
                                            .and_then(|l| l.notes.get(note_id as usize))
                                            .map(|n| n.time)
                                            .unwrap_or(time);
                                        let hdiff = (time - note_time).clamp(-0.5, 0.5);
                                        let kind = if perfect { 0 } else { 1 };
                                        track_j.push((time, kind, hdiff, true, 1));
                                    }
                                    crate::mirror::MirrorJudgeEvent::Judged {
                                        time,
                                        line_id,
                                        note_id,
                                        kind,
                                        diff,
                                    } => {
                                        let lane = self
                                            .chart
                                            .lines
                                            .get(line_id as usize)
                                            .and_then(|l| l.notes.get(note_id as usize))
                                            .map(|n| match n.kind {
                                                crate::core::NoteKind::Click => 0u8,
                                                crate::core::NoteKind::Hold { .. } => 1u8,
                                                crate::core::NoteKind::Drag => 2u8,
                                                crate::core::NoteKind::Flick => 3u8,
                                            })
                                            .unwrap_or(0);
                                        // Only Click (lane 0) carries real timing diff on Judged;
                                        // Hold tail (lane 1), Drag (2), Flick (3) count P/G/B/M without skewing diff!
                                        let d = if lane != 0 && kind != 3 { f64::NAN } else { diff };
                                        track_j.push((time, kind, d, false, lane));
                                    }
                                }
                            }
                            crate::track_window::push_frame(effective_res_time, self.judge.score(), &touches, &track_j);
                            pushed_plt_this_frame = true;
                        }
                        if show_touches {
                            self.touch_points = touches;
                        } else {
                            self.touch_points.clear();
                        }
                        for jev in judgements {
                            match jev {
                                crate::mirror::MirrorJudgeEvent::HoldStart {
                                    time: jt,
                                    line_id,
                                    note_id,
                                    perfect,
                                } => {
                                    if let Some(line) = self.chart.lines.get_mut(line_id as usize) {
                                        if let Some(note) = line.notes.get_mut(note_id as usize) {
                                            if matches!(note.judge, crate::judge::JudgeStatus::NotJudged) {
                                                note.hitsound.play(&mut self.res);
                                                note.judge = crate::judge::JudgeStatus::Hold(
                                                    perfect,
                                                    jt,
                                                    0.0,
                                                    false,
                                                    f64::INFINITY,
                                                );
                                            }
                                        }
                                    }
                                }
                                crate::mirror::MirrorJudgeEvent::Judged {
                                    time: jt,
                                    line_id,
                                    note_id,
                                    kind,
                                    diff,
                                } => {
                                    let tj = crate::mirror::MirrorJudgeEvent::to_judgement(kind);
                                    if (line_id as usize) < self.chart.lines.len()
                                        && (note_id as usize) < self.chart.lines[line_id as usize].notes.len()
                                        && !matches!(
                                            self.chart.lines[line_id as usize].notes[note_id as usize].judge,
                                            crate::judge::JudgeStatus::Judged
                                        )
                                    {
                                        {
                                            let line = &mut self.chart.lines[line_id as usize];
                                            line.object.set_time(jt);
                                            let note = &mut line.notes[note_id as usize];
                                            note.object.set_time(jt);
                                            note.judge = crate::judge::JudgeStatus::Judged;
                                        }
                                        let line = &self.chart.lines[line_id as usize];
                                        let note = &line.notes[note_id as usize];
                                        let is_hold = matches!(note.kind, crate::core::NoteKind::Hold { .. });
                                        let line_tr = line.now_transform(&self.res, &self.chart.lines);
                                        self.judge.commit(jt, tj, line_id, note_id, diff);
                                        let play_sfx = match tj {
                                            crate::judge::Judgement::Perfect => {
                                                let rot = note.rotation(line);
                                                let color = note
                                                    .fx_color
                                                    .unwrap_or_else(|| self.res.res_pack.info.fx_perfect());
                                                let model = line_tr * note.object.now(&self.res);
                                                self.res.with_model(model, |res| res.emit_at_origin(rot, color));
                                                !is_hold
                                            }
                                            crate::judge::Judgement::Good => {
                                                let rot = note.rotation(line);
                                                let color = note
                                                    .fx_color
                                                    .unwrap_or_else(|| self.res.res_pack.info.fx_good());
                                                let model = line_tr * note.object.now(&self.res);
                                                self.res.with_model(model, |res| res.emit_at_origin(rot, color));
                                                !is_hold
                                            }
                                            crate::judge::Judgement::Bad => {
                                                if !is_hold {
                                                    let mut mat = line_tr;
                                                    if !note.above {
                                                        mat.append_nonuniform_scaling_mut(&Vector::new(1., -1.));
                                                    }
                                                    let incline_sin = line
                                                        .incline
                                                        .now_opt()
                                                        .map(|it| it.to_radians().sin())
                                                        .unwrap_or_default();
                                                    mat *= note.now_transform(
                                                        &self.res,
                                                        &line.ctrl_obj.borrow_mut(),
                                                        ((note.height - line.height.now() as f64)
                                                            / self.res.aspect_ratio as f64
                                                            * note.speed)
                                                            as f32,
                                                        incline_sin,
                                                    );
                                                    self.bad_notes.push(BadNote {
                                                        time: jt,
                                                        kind: note.kind.clone(),
                                                        matrix: mat,
                                                    });
                                                }
                                                false
                                            }
                                            crate::judge::Judgement::Miss => false,
                                        };
                                        if play_sfx {
                                            let hs = self.chart.lines[line_id as usize].notes[note_id as usize]
                                                .hitsound
                                                .clone();
                                            hs.play(&mut self.res);
                                        }
                                    }
                                }
                            }
                        }
                        for (line, (idx, st)) in self.chart.lines.iter().zip(self.judge.notes.iter_mut()) {
                            while idx.get(*st).is_some_and(|id| {
                                matches!(line.notes[*id as usize].judge, crate::judge::JudgeStatus::Judged)
                            }) {
                                *st += 1;
                            }
                        }
                    }
                }
            }
            if let Some(unified_t) = tournament_unified_res_t {
                // Tournament Mode Broadcast Delay Line:
                // Render PL, PLT, touches, and hit effects strictly at `T_play = T_host - (max_rtt * 2 + 50ms)`.
                // On camera switch (slot change), instantaneously rebuild Judge, Chart note states, and PLT in 1 frame!
                let active_slot = crate::mirror::get_active_hub_slot();
                let show_touches = std::env::var("PHIRA_MIRROR_HIDE_TOUCHES").ok().as_deref() != Some("1");
                if show_touches {
                    self.touch_points = crate::mirror::get_slot_touches_at(active_slot, unified_t);
                } else {
                    self.touch_points.clear();
                }

                let map_track_j = |chart: &crate::core::Chart, events: &[crate::mirror::MirrorJudgeEvent]| {
                    let mut track_j: Vec<(f64, u8, f64, bool, u8)> = Vec::with_capacity(events.len());
                    for j in events {
                        match *j {
                            crate::mirror::MirrorJudgeEvent::HoldStart {
                                time,
                                line_id,
                                note_id,
                                perfect,
                            } => {
                                let note_time = chart
                                    .lines
                                    .get(line_id as usize)
                                    .and_then(|l| l.notes.get(note_id as usize))
                                    .map(|n| n.time)
                                    .unwrap_or(time);
                                let hdiff = (time - note_time).clamp(-0.5, 0.5);
                                let kind = if perfect { 0 } else { 1 };
                                track_j.push((time, kind, hdiff, true, 1));
                            }
                            crate::mirror::MirrorJudgeEvent::Judged {
                                time,
                                line_id,
                                note_id,
                                kind,
                                diff,
                            } => {
                                let lane = chart
                                    .lines
                                    .get(line_id as usize)
                                    .and_then(|l| l.notes.get(note_id as usize))
                                    .map(|n| match n.kind {
                                        crate::core::NoteKind::Click => 0u8,
                                        crate::core::NoteKind::Hold { .. } => 1u8,
                                        crate::core::NoteKind::Drag => 2u8,
                                        crate::core::NoteKind::Flick => 3u8,
                                    })
                                    .unwrap_or(0);
                                let d = if lane != 0 && kind != 3 { f64::NAN } else { diff };
                                track_j.push((time, kind, d, false, lane));
                            }
                        }
                    }
                    track_j
                };

                if self.tournament_rendered_slot != Some(active_slot) {
                    // Instant 1-frame camera switch: silently replay this slot's full timeline up to `unified_t`
                    let (new_cursor, hist_events) = self.replay_slot_history_silently(active_slot, unified_t);
                    if crate::track_window::is_active() {
                        let track_j = map_track_j(&self.chart, &hist_events);
                        crate::track_window::rebuild_from_judgements(unified_t, self.judge.score(), &track_j);
                    }
                    self.tournament_rendered_slot = Some(active_slot);
                    self.tournament_judge_cursor = new_cursor;
                    pushed_plt_this_frame = true;
                } else {
                    // Steady jitter-free delayed playback: release only events whose hit_time <= unified_t
                    let (new_cursor, due_events) = crate::mirror::get_slot_judgements_from(
                        active_slot,
                        self.tournament_judge_cursor,
                        unified_t,
                    );
                    self.tournament_judge_cursor = new_cursor;
                    let track_j = if crate::track_window::is_active() && !due_events.is_empty() {
                        map_track_j(&self.chart, &due_events)
                    } else {
                        Vec::new()
                    };
                    self.apply_due_mirror_events(due_events, true);
                    if crate::track_window::is_active() {
                        crate::track_window::push_frame(unified_t, self.judge.score(), &self.touch_points, &track_j);
                        pushed_plt_this_frame = true;
                    }
                }
                if !pushed_plt_this_frame && crate::track_window::is_active() {
                    crate::track_window::push_frame(unified_t, self.judge.score(), &[], &[]);
                }
            }
        }
        let counts = self.judge.counts();
        self.res.judge_line_color = if counts[2] + counts[3] == 0 && self.res.config.ap_fc_indicator {
            if counts[1] == 0 {
                self.res.res_pack.info.color_perfect()
            } else {
                self.res.res_pack.info.color_good()
            }
        } else {
            WHITE
        };
        if !self.dead
            && matches!(self.state, State::Playing)
            && (self.res.config.mods.contains(Mods::INSTANT_DEATH_AP) && counts[1] + counts[2] + counts[3] > 0
                || self.res.config.mods.contains(Mods::INSTANT_DEATH_FC) && counts[2] + counts[3] > 0)
        {
            if !self.music.paused() {
                self.music.pause()?;
            }
            tm.pause();
            self.dead = true;
            #[cfg(target_env = "ohos")]
            miniquad::native::set_interceptor_state(false);
            show_message(tl!("game-over")).error();
        }
        self.res.judge_line_color.a *= self.res.alpha;
        self.chart.update(&mut self.res);

        // Advance secondary multi-view slots (2P / 4P) at the exact same broadcast delay timestamp `unified_t` without double-playing audio SFX!
        if crate::mirror::receiver_enabled() && crate::mirror::host_tournament_mode() {
            if let Some(unified_t) = crate::mirror::tournament_host_clock_sec().flatten() {
                let unified_res = (unified_t - offset as f64).max(0.0);
                let active_slot = crate::mirror::get_active_hub_slot();
                let (_vmode, vslots) = crate::mirror::resolve_tournament_view_slots();
                let extra_slots: Vec<u8> = vslots.into_iter().filter(|&s| s != active_slot).collect();
                self.tournament_extra_views.retain(|v| extra_slots.contains(&v.slot));
                let show_touches = std::env::var("PHIRA_MIRROR_HIDE_TOUCHES").ok().as_deref() != Some("1");

                for eslot in extra_slots {
                    if let Some(idx) = self.tournament_extra_views.iter().position(|v| v.slot == eslot) {
                        self.swap_slot_view(idx);
                        if show_touches {
                            self.touch_points = crate::mirror::get_slot_touches_at(eslot, unified_res);
                        } else {
                            self.touch_points.clear();
                        }
                        let cur = self.tournament_extra_views[idx].cursor;
                        let (new_cursor, due_events) =
                            crate::mirror::get_slot_judgements_from(eslot, cur, unified_res);
                        self.tournament_extra_views[idx].cursor = new_cursor;
                        self.apply_due_mirror_events(due_events, false);
                        self.update_chart_lines_for_swapped_slot();
                        self.swap_slot_view(idx);
                    } else if let Ok(emitter) = crate::core::ParticleEmitter::new(
                        &self.res.res_pack,
                        self.res.config.note_scale,
                        self.res.res_pack.info.hide_particles,
                    ) {
                        let note_judges = self
                            .chart
                            .lines
                            .iter()
                            .map(|l| vec![crate::judge::JudgeStatus::NotJudged; l.notes.len()])
                            .collect();
                        let line_caches = self
                            .chart
                            .lines
                            .iter()
                            .map(|l| {
                                let mut c = l.cache.clone();
                                c.reset(&l.notes);
                                c
                            })
                            .collect();
                        let mut j = Judge::new(&self.chart);
                        j.set_challenge_mode(
                            self.res.config.judge_mode == crate::config::JudgeMode::Challenge,
                        );
                        self.tournament_extra_views.push(ExtraSlotView {
                            slot: eslot,
                            cursor: 0,
                            note_judges,
                            line_caches,
                            judge: j,
                            emitter,
                            bad_notes: Vec::new(),
                            touches: Vec::new(),
                            chart_target: None,
                            last_vp: (0, 0, 0, 0),
                            camera_vp: None,
                            camera_zoom_y: -self.res.aspect_ratio,
                            aspect_ratio: self.res.aspect_ratio,
                        });
                        let idx = self.tournament_extra_views.len() - 1;
                        self.swap_slot_view(idx);
                        if show_touches {
                            self.touch_points = crate::mirror::get_slot_touches_at(eslot, unified_res);
                        }
                        let (new_cursor, _) = self.replay_slot_history_silently(eslot, unified_res);
                        self.tournament_extra_views[idx].cursor = new_cursor;
                        self.update_chart_lines_for_swapped_slot();
                        self.swap_slot_view(idx);
                    }
                }
            }
        }
        let res = &mut self.res;
        if res.config.interactive && !crate::mirror::tablet_tournament_mode() && is_key_pressed(KeyCode::Space) {
            if tm.paused() {
                if matches!(self.state, State::Playing) {
                    self.music.play()?;
                    tm.resume();
                }
            } else if matches!(self.state, State::Playing | State::BeforeMusic) {
                if !self.music.paused() {
                    self.music.pause()?;
                }
                tm.pause();
            }
        }
        if Self::interactive(res, &self.state) && !crate::mirror::tablet_tournament_mode() {
            if is_key_pressed(KeyCode::Left) && res.config.use_keyboard {
                res.time -= 1.;
                let dst = (self.music.position() - 1.).max(0.);
                self.music.seek_to(dst)?;
                tm.seek_to(dst);
            }
            if is_key_pressed(KeyCode::Right) && res.config.use_keyboard {
                res.time += 5.;
                let dst = (self.music.position() + 5.).min(res.track_length);
                self.music.seek_to(dst)?;
                tm.seek_to(dst);
            }
            if is_key_pressed(KeyCode::Q) {
                self.should_exit = true;
            }
        }
        for e in &mut self.effects {
            e.update(&self.res);
        }
        if let Some((id, text)) = take_input() {
            let offset = self.offset().min(0.);
            match id.as_str() {
                "exercise_start" => {
                    if let Some(t) = parse_time(&text) {
                        if !(offset as f64..self.res.track_length.min(self.exercise_range.end - 3.).max(offset as f64)).contains(&t) {
                            show_message(tl!("ex-time-out-of-range")).error();
                        } else {
                            self.exercise_range.start = t;
                            show_message(tl!("ex-time-set")).ok();
                        }
                    } else {
                        show_message(tl!("ex-invalid-format")).error();
                    }
                }
                "exercise_end" => {
                    if let Some(t) = parse_time(&text) {
                        if !((self.exercise_range.start + 3.).max(offset as f64).min(self.res.track_length)..self.res.track_length).contains(&t) {
                            show_message(tl!("ex-time-out-of-range")).error();
                        } else {
                            self.exercise_range.end = t;
                            show_message(tl!("ex-time-set")).ok();
                        }
                    } else {
                        show_message(tl!("ex-invalid-format")).error();
                    }
                }
                _ => return_input(id, text),
            }
        }
        Ok(())
    }

    fn touch(&mut self, tm: &mut TimeManager, touch: &Touch) -> Result<bool> {
        if self.mode == GameMode::TweakOffset {
            self.offset_analysis.touch(touch, tm.real_time() as f32);
        }
        if self.mode == GameMode::Exercise && tm.paused() {
            let touch = Touch {
                position: touch.position * self.touch_scale(),
                ..touch.clone()
            };
            if self.exercise_btns.0.touch(&touch) {
                request_input("exercise_start", InputBox::new().default_text(fmt_time(self.exercise_range.start as f32)));
                return Ok(true);
            }
            if self.exercise_btns.1.touch(&touch) {
                request_input("exercise_end", InputBox::new().default_text(fmt_time(self.exercise_range.end as f32)));
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn render(&mut self, tm: &mut TimeManager, ui: &mut Ui) -> Result<()> {
        if self.res.config.show_avg_fps {
            let current_time = tm.real_time();
            if matches!(self.state, State::Playing) && !tm.paused() {
                let frame_delta = current_time - self.fps_last_frame_time;
                self.fps_total_time += frame_delta;
                self.fps_frame_count += 1;
            }
            self.fps_last_frame_time = current_time;
        }

        let t_real = tm.real_time();
        let dt = (t_real - std::mem::replace(&mut self.last_update_time, t_real)) as f32;
        let full_vp = ui.viewport;
        let full_top = ui.top;

        if !crate::mirror::receiver_enabled() || !crate::mirror::host_tournament_mode() {
            return self.render_single_viewport(
                tm,
                ui,
                full_vp,
                full_vp.3,
                dt,
                false,
                false,
                true,
            );
        }

        let active_slot = crate::mirror::get_active_hub_slot();
        let (view_mode, view_slots) = crate::mirror::resolve_tournament_view_slots();
        let delayed_clients = crate::mirror::list_hub_clients_delayed();
        let match_sum = crate::tournament::get_match_summary();

        let slot_meta = |slot: u8| -> (char, String, u8, u64) {
            let seat = (b'A' + (slot % 26)) as char;
            if let Some(c) = delayed_clients.iter().find(|c| c.slot == slot) {
                (seat, c.display_label(), c.team, c.total_score)
            } else {
                (seat, format!("席位 {seat}"), 0, 0)
            }
        };
        let team_accent = |team: u8, fallback_idx: usize| -> Color {
            match team {
                1 => Color::from_rgba(255, 92, 114, 245),
                2 => Color::from_rgba(78, 186, 255, 245),
                _ => match fallback_idx % 4 {
                    0 => Color::from_rgba(78, 214, 255, 245),
                    1 => Color::from_rgba(255, 198, 88, 245),
                    2 => Color::from_rgba(98, 238, 168, 245),
                    _ => Color::from_rgba(198, 146, 255, 245),
                },
            }
        };

        if matches!(view_mode, crate::tournament::TournamentViewMode::Single) || view_slots.len() < 2 {
            let full_rect = Rect::new(-1.0, -full_top, 2.0, full_top * 2.0);
            self.render_slot_into_rect(
                tm,
                ui,
                active_slot,
                active_slot,
                full_rect,
                full_vp,
                full_top,
                dt,
                false,
                false,
            )?;
            // Draw compact player seat/name badge at top-left (replaces disabled pause icon in tournament broadcast)
            self.gl.quad_gl.viewport(None);
            set_camera(&ui.camera());
            let (seat, pname, team, _) = slot_meta(active_slot);
            let acc_col = team_accent(team, 0);
            let label = format!("{seat}  ·  {pname}");
            let tw = ui
                .text(&label)
                .size(0.40)
                .measure_using(&crate::core::BOLD_FONT)
                .w;
            let pw = (tw + 0.085).clamp(0.22, 0.72);
            let ph = 0.072;
            let px = -0.968;
            let py = -full_top + 0.036;
            ui.fill_rect(Rect::new(px, py, pw, ph), Color::from_rgba(8, 13, 22, 204));
            ui.fill_rect(Rect::new(px, py, 0.008, ph), acc_col);
            ui.fill_rect(
                Rect::new(px, py + ph - 0.003, pw, 0.003),
                Color::from_rgba(255, 255, 255, 32),
            );
            ui.text(label)
                .pos(px + 0.026, py + ph * 0.5)
                .anchor(0.0, 0.5)
                .no_baseline()
                .max_width(pw - 0.036)
                .size(0.40)
                .color(Color::from_rgba(244, 248, 255, 250))
                .draw_using(&crate::core::BOLD_FONT);
            return Ok(());
        }

        // ==================== MULTI-VIEW (2P DUAL & 4P QUAD) WITHIN SINGLE SPOUT2 ====================
        let target_rt = if !crate::rephi::is_offline_rendering() {
            crate::ui::get_global_ui_render_target().or(self.res.camera.render_target)
        } else {
            self.res.camera.render_target
        };
        let full_asp = full_vp.2 as f32 / full_vp.3.max(1) as f32;
        push_camera_state();
        self.gl.quad_gl.scissor(None);
        set_camera(&Camera2D {
            zoom: vec2(1.0, -full_asp),
            viewport: Some(full_vp),
            render_target: target_rt,
            ..Default::default()
        });
        clear_background(Color::from_rgba(6, 10, 18, 255));
        draw_background(*self.res.background);
        draw_rectangle(
            -1.0,
            -full_top,
            2.0,
            full_top * 2.0,
            Color::from_rgba(6, 10, 18, 208),
        );
        pop_camera_state();

        match view_mode {
            crate::tournament::TournamentViewMode::Dual => {
                let slot_l = view_slots[0];
                let slot_r = view_slots[1];
                let sub_w = 0.948f32;
                let sub_h = (sub_w * (full_vp.3 as f32 / full_vp.2.max(1) as f32)).min(full_top * 1.02);
                let vp_y = -0.506f32;
                let rect_l = Rect::new(-0.968, vp_y, sub_w, sub_h);
                let rect_r = Rect::new(0.020, vp_y, sub_w, sub_h);

                let stats_l = self.render_slot_into_rect(
                    tm,
                    ui,
                    slot_l,
                    active_slot,
                    rect_l,
                    full_vp,
                    full_top,
                    dt,
                    true,
                    true,
                )?;
                let stats_r = self.render_slot_into_rect(
                    tm,
                    ui,
                    slot_r,
                    active_slot,
                    rect_r,
                    full_vp,
                    full_top,
                    dt,
                    true,
                    true,
                )?;

                self.gl.quad_gl.viewport(None);
                self.gl.quad_gl.scissor(None);
                set_camera(&ui.camera());

                let (seat_l, name_l, team_l, tot_l) = slot_meta(slot_l);
                let (seat_r, name_r, team_r, tot_r) = slot_meta(slot_r);
                let col_l = team_accent(if team_l > 0 { team_l } else { 1 }, 0);
                let col_r = team_accent(if team_r > 0 { team_r } else { 2 }, 1);

                // Frame borders around both 4:3 viewports
                let draw_vp_frame = |ui: &mut Ui, r: Rect, col: Color, is_primary: bool| {
                    let b = if is_primary { 0.0055 } else { 0.0035 };
                    let c = if is_primary {
                        col
                    } else {
                        Color::new(col.r, col.g, col.b, 0.58)
                    };
                    ui.fill_rect(Rect::new(r.x - b, r.y - b, r.w + b * 2.0, b), c);
                    ui.fill_rect(Rect::new(r.x - b, r.bottom(), r.w + b * 2.0, b), c);
                    ui.fill_rect(Rect::new(r.x - b, r.y, b, r.h), c);
                    ui.fill_rect(Rect::new(r.right(), r.y, b, r.h), c);
                };
                draw_vp_frame(ui, rect_l, col_l, slot_l == active_slot);
                draw_vp_frame(ui, rect_r, col_r, slot_r == active_slot);

                // Top Battle Scoreboard + Live Tug-of-War Score Lead Bar
                let hdr_r = Rect::new(-0.968, -full_top + 0.028, 1.936, 0.198);
                ui.fill_rect(hdr_r, Color::from_rgba(9, 14, 24, 224));
                ui.fill_rect(Rect::new(hdr_r.x, hdr_r.y, 0.008, hdr_r.h), col_l);
                ui.fill_rect(Rect::new(hdr_r.right() - 0.008, hdr_r.y, 0.008, hdr_r.h), col_r);
                ui.fill_rect(
                    Rect::new(hdr_r.x, hdr_r.bottom() - 0.003, hdr_r.w, 0.003),
                    Color::from_rgba(255, 255, 255, 26),
                );

                let top_row_y = hdr_r.y + 0.068;
                let left_title = format!("{seat_l}  ·  {name_l}");
                ui.text(left_title)
                    .pos(hdr_r.x + 0.032, top_row_y)
                    .anchor(0.0, 0.5)
                    .no_baseline()
                    .max_width(0.66)
                    .size(0.50)
                    .color(WHITE)
                    .draw_using(&crate::core::BOLD_FONT);

                let right_title = format!("{name_r}  ·  {seat_r}");
                ui.text(right_title)
                    .pos(hdr_r.right() - 0.032, top_row_y)
                    .anchor(1.0, 0.5)
                    .no_baseline()
                    .max_width(0.66)
                    .size(0.50)
                    .color(WHITE)
                    .draw_using(&crate::core::BOLD_FONT);

                let center_txt = if match_sum.format.is_bo() {
                    format!(
                        "{}   {}  :  {}",
                        match_sum.format.label(),
                        match_sum.red_wins,
                        match_sum.blue_wins
                    )
                } else {
                    "双人同屏对战".to_string()
                };
                ui.fill_rect(
                    Rect::new(-0.23, top_row_y - 0.038, 0.46, 0.076),
                    Color::from_rgba(16, 24, 40, 235),
                );
                ui.text(center_txt)
                    .pos(0.0, top_row_y)
                    .anchor(0.5, 0.5)
                    .no_baseline()
                    .size(0.46)
                    .color(Color::from_rgba(245, 214, 118, 252))
                    .draw_using(&crate::core::BOLD_FONT);

                // Tug-of-war live score lead bar
                let bar_w = 1.46f32;
                let bar_h = 0.024f32;
                let bar_y = hdr_r.bottom() - 0.048;
                ui.fill_rect(
                    Rect::new(-bar_w * 0.5, bar_y, bar_w, bar_h),
                    Color::from_rgba(20, 28, 44, 235),
                );
                let diff = stats_l.0 as i64 - stats_r.0 as i64;
                let norm = (diff as f32 / 25000.0).clamp(-1.0, 1.0);
                if norm > 0.002 {
                    let w = (bar_w * 0.5) * norm;
                    ui.fill_rect(Rect::new(-w, bar_y, w, bar_h), col_l);
                } else if norm < -0.002 {
                    let w = (bar_w * 0.5) * (-norm);
                    ui.fill_rect(Rect::new(0.0, bar_y, w, bar_h), col_r);
                }
                ui.fill_rect(
                    Rect::new(-0.003, bar_y - 0.006, 0.006, bar_h + 0.012),
                    WHITE,
                );
                let diff_txt = if diff > 0 {
                    format!("← +{:06}", diff)
                } else if diff < 0 {
                    format!("+{:06} →", -diff)
                } else {
                    "EVEN".to_string()
                };
                let diff_col = if diff > 0 {
                    col_l
                } else if diff < 0 {
                    col_r
                } else {
                    Color::from_rgba(196, 210, 230, 230)
                };
                ui.text(diff_txt)
                    .pos(hdr_r.right() - 0.032, bar_y + bar_h * 0.5)
                    .anchor(1.0, 0.5)
                    .no_baseline()
                    .size(0.32)
                    .color(diff_col)
                    .draw_using(&PGR_FONT);

                // Bottom Dual Live Telemetry Cards
                let card_y = rect_l.bottom() + 0.026;
                let card_h = (full_top - 0.030 - card_y).max(0.18);
                let draw_tele_card = |ui: &mut Ui,
                                      x: f32,
                                      w: f32,
                                      accent: Color,
                                      seat: char,
                                      pname: &str,
                                      total_sc: u64,
                                      st: (u32, f32, u32, [u32; 4])| {
                    let cr = Rect::new(x, card_y, w, card_h);
                    ui.fill_rect(cr, Color::from_rgba(9, 14, 24, 224));
                    ui.fill_rect(Rect::new(cr.x, cr.y, cr.w, 0.006), accent);
                    ui.fill_rect(
                        Rect::new(cr.x, cr.bottom() - 0.003, cr.w, 0.003),
                        Color::from_rgba(255, 255, 255, 26),
                    );

                    let pad = 0.034;
                    let r1_y = cr.y + card_h * 0.28;
                    ui.text(format!("{:07}", st.0))
                        .pos(cr.x + pad, r1_y)
                        .anchor(0.0, 0.5)
                        .no_baseline()
                        .size(0.86)
                        .color(WHITE)
                        .draw_using(&PGR_FONT);

                    let lamp = if st.3[2] + st.3[3] == 0 {
                        if st.3[1] == 0 {
                            ("AP", Color::from_rgba(255, 222, 112, 250))
                        } else {
                            ("FC", Color::from_rgba(96, 220, 255, 250))
                        }
                    } else {
                        ("LIVE", Color::from_rgba(164, 180, 204, 215))
                    };
                    ui.text(format!("{:.2}%", st.1))
                        .pos(cr.right() - pad, r1_y - 0.022)
                        .anchor(1.0, 0.5)
                        .no_baseline()
                        .size(0.54)
                        .color(Color::from_rgba(244, 248, 255, 248))
                        .draw_using(&PGR_FONT);
                    ui.text(format!("{}  ·  {} COMBO", lamp.0, st.2))
                        .pos(cr.right() - pad, r1_y + 0.044)
                        .anchor(1.0, 0.5)
                        .no_baseline()
                        .size(0.32)
                        .color(lamp.1)
                        .draw_using(&PGR_FONT);

                    ui.fill_rect(
                        Rect::new(cr.x + pad, cr.y + card_h * 0.55, cr.w - pad * 2.0, 0.0025),
                        Color::from_rgba(255, 255, 255, 22),
                    );

                    let r2_y = cr.y + card_h * 0.77;
                    let cols = [
                        ("PERFECT", st.3[0], Color::from_rgba(255, 222, 118, 245)),
                        ("GOOD", st.3[1], Color::from_rgba(104, 214, 255, 245)),
                        ("BAD", st.3[2], Color::from_rgba(246, 158, 98, 245)),
                        ("MISS", st.3[3], Color::from_rgba(255, 108, 124, 245)),
                    ];
                    let step = (cr.w - pad * 2.0) / 4.35;
                    for (ci, (lbl, val, cc)) in cols.iter().enumerate() {
                        let cx = cr.x + pad + ci as f32 * step;
                        ui.text(*lbl)
                            .pos(cx, r2_y - 0.032)
                            .anchor(0.0, 0.5)
                            .no_baseline()
                            .size(0.24)
                            .color(Color::from_rgba(148, 163, 184, 215))
                            .draw_using(&PGR_FONT);
                        ui.text(val.to_string())
                            .pos(cx, r2_y + 0.022)
                            .anchor(0.0, 0.5)
                            .no_baseline()
                            .size(0.42)
                            .color(*cc)
                            .draw_using(&PGR_FONT);
                    }
                    ui.text(format!("{seat} · {pname}"))
                        .pos(cr.right() - pad, r2_y - 0.032)
                        .anchor(1.0, 0.5)
                        .no_baseline()
                        .max_width(0.26)
                        .size(0.25)
                        .color(Color::from_rgba(172, 188, 212, 225))
                        .draw();
                    ui.text(format!("Σ {:07}", total_sc))
                        .pos(cr.right() - pad, r2_y + 0.022)
                        .anchor(1.0, 0.5)
                        .no_baseline()
                        .size(0.34)
                        .color(Color::from_rgba(216, 228, 246, 238))
                        .draw_using(&PGR_FONT);
                };
                draw_tele_card(ui, rect_l.x, rect_l.w, col_l, seat_l, &name_l, tot_l, stats_l);
                draw_tele_card(ui, rect_r.x, rect_r.w, col_r, seat_r, &name_r, tot_r, stats_r);
            }
            crate::tournament::TournamentViewMode::Quad => {
                let qw = 0.954f32;
                let qh = (qw * (full_vp.3 as f32 / full_vp.2.max(1) as f32)).min(full_top - 0.028);
                let gx0 = -0.967f32;
                let gx1 = 0.013f32;
                let gy0 = -full_top + 0.018;
                let gy1 = gy0 + qh + 0.022;
                let quads = [
                    Rect::new(gx0, gy0, qw, qh),
                    Rect::new(gx1, gy0, qw, qh),
                    Rect::new(gx0, gy1, qw, qh),
                    Rect::new(gx1, gy1, qw, qh),
                ];

                let mut quad_stats: Vec<(u8, Rect, (u32, f32, u32, [u32; 4]))> = Vec::new();
                for (qi, &slot) in view_slots.iter().take(4).enumerate() {
                    let st = self.render_slot_into_rect(
                        tm,
                        ui,
                        slot,
                        active_slot,
                        quads[qi],
                        full_vp,
                        full_top,
                        dt,
                        true,
                        true,
                    )?;
                    quad_stats.push((slot, quads[qi], st));
                }

                self.gl.quad_gl.viewport(None);
                self.gl.quad_gl.scissor(None);
                set_camera(&ui.camera());

                for (qi, &(slot, qr, st)) in quad_stats.iter().enumerate() {
                    let (seat, pname, team, _) = slot_meta(slot);
                    let col = team_accent(team, qi);
                    let is_pri = slot == active_slot;
                    let b = if is_pri { 0.005 } else { 0.003 };
                    let bc = if is_pri {
                        col
                    } else {
                        Color::new(col.r, col.g, col.b, 0.55)
                    };
                    ui.fill_rect(Rect::new(qr.x - b, qr.y - b, qr.w + b * 2.0, b), bc);
                    ui.fill_rect(Rect::new(qr.x - b, qr.bottom(), qr.w + b * 2.0, b), bc);
                    ui.fill_rect(Rect::new(qr.x - b, qr.y, b, qr.h), bc);
                    ui.fill_rect(Rect::new(qr.right(), qr.y, b, qr.h), bc);

                    // Top-left corner nameplate pill inside quadrant
                    let badge = format!("{seat} · {pname}   {:.2}%", st.1);
                    let tw = ui
                        .text(&badge)
                        .size(0.31)
                        .measure_using(&crate::core::BOLD_FONT)
                        .w;
                    let pw = (tw + 0.056).clamp(0.20, qr.w * 0.62);
                    let ph = 0.056;
                    let px = qr.x + 0.016;
                    let py = qr.y + 0.016;
                    ui.fill_rect(Rect::new(px, py, pw, ph), Color::from_rgba(8, 13, 22, 212));
                    ui.fill_rect(Rect::new(px, py, 0.007, ph), col);
                    ui.text(badge)
                        .pos(px + 0.020, py + ph * 0.5)
                        .anchor(0.0, 0.5)
                        .no_baseline()
                        .max_width(pw - 0.028)
                        .size(0.31)
                        .color(WHITE)
                        .draw_using(&crate::core::BOLD_FONT);
                }

                // When fewer than 4 devices are in Quad view (e.g. 2 or 3 players), render clean live standings card in remaining quadrants
                for empty_q in quads.iter().skip(quad_stats.len()) {
                    ui.fill_rect(*empty_q, Color::from_rgba(9, 14, 24, 220));
                    ui.fill_rect(
                        Rect::new(empty_q.x, empty_q.y, empty_q.w, 0.005),
                        Color::from_rgba(78, 214, 255, 165),
                    );
                    ui.text(&self.res.info.name)
                        .pos(empty_q.x + 0.04, empty_q.y + 0.08)
                        .anchor(0.0, 0.5)
                        .no_baseline()
                        .max_width(empty_q.w - 0.08)
                        .size(0.52)
                        .color(WHITE)
                        .draw_using(&crate::core::BOLD_FONT);
                    ui.text(&self.res.info.level)
                        .pos(empty_q.x + 0.04, empty_q.y + 0.15)
                        .anchor(0.0, 0.5)
                        .no_baseline()
                        .size(0.36)
                        .color(Color::from_rgba(132, 214, 255, 235))
                        .draw();
                    let mut ranked = quad_stats.clone();
                    ranked.sort_by(|a, b| b.2 .0.cmp(&a.2 .0));
                    for (ri, &(rslot, _, rst)) in ranked.iter().enumerate() {
                        let (rseat, rname, _, _) = slot_meta(rslot);
                        let ry = empty_q.y + 0.27 + ri as f32 * 0.11;
                        ui.text(format!("#{}  {} · {}", ri + 1, rseat, rname))
                            .pos(empty_q.x + 0.04, ry)
                            .anchor(0.0, 0.5)
                            .no_baseline()
                            .max_width(empty_q.w * 0.58)
                            .size(0.36)
                            .color(Color::from_rgba(228, 238, 252, 245))
                            .draw_using(&crate::core::BOLD_FONT);
                        ui.text(format!("{:07}", rst.0))
                            .pos(empty_q.right() - 0.04, ry)
                            .anchor(1.0, 0.5)
                            .no_baseline()
                            .size(0.40)
                            .color(WHITE)
                            .draw_using(&PGR_FONT);
                    }
                }
            }
            crate::tournament::TournamentViewMode::Single => {}
        }

        Ok(())
    }

    fn next_scene(&mut self, tm: &mut TimeManager) -> NextScene {
        if self.should_exit {
            if tm.paused() {
                tm.resume();
            }
            tm.speed = 1.0;
            tm.adjust_time = false;
            match self.mode {
                // return result to update score and refresh
                GameMode::Normal => {
                    if let Some(rec) = &self.best_record {
                        NextScene::PopWithResult(Box::new(rec.clone()))
                    } else {
                        NextScene::Pop
                    }
                }
                // not sure if they need result. just keep it
                GameMode::Exercise | GameMode::NoRetry | GameMode::View => NextScene::Pop,
                GameMode::TweakOffset => NextScene::PopWithResult(Box::new(None::<f32>)),
            }
        } else if let Some(next_scene) = self.next_scene.take() {
            if !matches!(next_scene, NextScene::None) && tm.paused() {
                tm.resume();
            }
            tm.speed = 1.0;
            tm.adjust_time = false;
            next_scene
        } else {
            NextScene::None
        }
    }
}
