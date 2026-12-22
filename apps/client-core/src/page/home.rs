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
    core::BOLD_FONT,
    ext::{poll_future, semi_black, semi_white, LocalTask, RectExt, SafeTexture, ScaleType},
    fs,
    info::ChartInfo,
    scene::{request_input, return_input, show_error, show_message, take_input, GameMode, LoadingScene, NextScene},
    task::Task,
    ui::{button_hit_large, clip_rounded_rect, DRectButton, Dialog, Ui},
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

    fn render_tournament_ready(&self, ui: &mut Ui, s: &mut SharedState) {
        s.render_fader(ui, |ui| {
            ui.text("Phira Live 赛事模式准备阶段")
                .pos(0.0, -0.05)
                .anchor(0.5, 0.5)
                .no_baseline()
                .size(0.88)
                .color(WHITE)
                .draw_using(&BOLD_FONT);

            let (sub_text, sub_color) = if let Some(peer) = prpr::mirror::get_connected_peer() {
                (format!("已连接到 {peer}"), Color::from_rgba(105, 245, 155, 255))
            } else if let Some(target) = prpr::mirror::tablet_tournament_host() {
                (format!("正在连接到 {target}..."), Color::from_rgba(255, 214, 105, 255))
            } else {
                ("未配置赛事服务器 IP".to_string(), Color::from_rgba(255, 140, 120, 255))
            };

            ui.text(sub_text)
                .pos(0.0, 0.08)
                .anchor(0.5, 0.5)
                .no_baseline()
                .size(0.46)
                .color(sub_color)
                .draw();

            if let Some(status) = prpr::mirror::tablet_tournament_status() {
                let is_warn = status.starts_with("连接被拒绝") || status.starts_with("电脑已切换");
                ui.text(status)
                    .pos(0.0, 0.20)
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
            if touch.phase == TouchPhase::Started {
                if t - self.tournament_last_tap_t > TOURNAMENT_TAP_WINDOW {
                    self.tournament_tap_count = 0;
                }
                self.tournament_tap_count += 1;
                self.tournament_last_tap_t = t;
                if self.tournament_tap_count >= TOURNAMENT_TAP_COUNT {
                    self.tournament_tap_count = 0;
                    let confirmed = Arc::clone(&self.tournament_exit_confirmed);
                    Dialog::plain("退出赛事模式", "确认退出赛事模式并返回普通模式？")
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
            return Ok(true);
        }

        // Normal mode: 9 consecutive taps on the left half enter Tournament Mode
        if touch.phase == TouchPhase::Started && touch.position.x < 0.0 {
            if t - self.tournament_last_tap_t > TOURNAMENT_TAP_WINDOW {
                self.tournament_tap_count = 0;
            }
            self.tournament_tap_count += 1;
            self.tournament_last_tap_t = t;
            if self.tournament_tap_count >= TOURNAMENT_TAP_COUNT {
                self.tournament_tap_count = 0;
                let def_ip = prpr::mirror::tablet_tournament_host().unwrap_or_default();
                request_input(
                    "tournament_ip",
                    InputBox::new()
                        .title("进入赛事模式")
                        .prompt("请输入赛事 PC 的局域网 IP 地址")
                        .default_text(&def_ip),
                );
                return Ok(true);
            }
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
        if let Some((id, text)) = take_input() {
            if id == "tournament_ip" {
                let ip = text.trim();
                if ip.is_empty() {
                    show_message("IP 地址不能为空").warn();
                } else {
                    prpr::mirror::enter_tablet_tournament_mode(ip.to_string());
                    show_message(format!("已进入赛事模式，正在连接 {ip}")).ok();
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
