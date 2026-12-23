//! Judgement system

use crate::{
    config::Config,
    core::{BadNote, Chart, NoteKind, Point, Resource, Vector, NOTE_WIDTH_RATIO_BASE},
    ext::{get_viewport, NotNanExt},
};
use macroquad::prelude::{
    utils::{register_input_subscriber, repeat_all_miniquad_input},
    *,
};
use miniquad::{EventHandler, MouseButton};
use once_cell::sync::Lazy;
use sasa::{PlaySfxParams, Sfx};
use serde::Serialize;
use std::{cell::RefCell, collections::{HashMap, VecDeque}, mem, num::FpCategory};
use tracing::debug;

pub const FLICK_SPEED_THRESHOLD: f32 = 0.8;
pub const LIMIT_PERFECT: f64 = 0.08;
pub const LIMIT_GOOD: f64 = 0.16;
pub const LIMIT_BAD: f64 = 0.22;
pub const UP_TOLERANCE: f64 = 0.05;
pub const DIST_FACTOR: f64 = 0.2;

const EARLY_OFFSET: f64 = 0.07;

#[derive(Debug, Clone)]
pub enum HitSound {
    None,
    Click,
    Flick,
    Drag,
    Custom(String),
}

impl HitSound {
    pub fn play(&self, res: &mut Resource) {
        if crate::mirror::tablet_audio_offload_active() {
            return;
        }
        match self {
            HitSound::None => {}
            HitSound::Click => play_sfx(&mut res.sfx_click, &res.config),
            HitSound::Flick => play_sfx(&mut res.sfx_flick, &res.config),
            HitSound::Drag => play_sfx(&mut res.sfx_drag, &res.config),
            HitSound::Custom(s) => {
                if let Some(sfx) = res.extra_sfxs.get_mut(s) {
                    play_sfx(sfx, &res.config);
                }
            }
        }
    }

    pub fn default_from_kind(kind: &NoteKind) -> Self {
        match kind {
            NoteKind::Click => HitSound::Click,
            NoteKind::Flick => HitSound::Flick,
            NoteKind::Drag => HitSound::Drag,
            NoteKind::Hold { .. } => HitSound::Click,
        }
    }
}

pub fn play_sfx(sfx: &mut Sfx, config: &Config) {
    if config.volume_sfx <= 1e-2 {
        return;
    }
    let _ = sfx.play(PlaySfxParams {
        amplifier: config.volume_sfx,
    });
}

#[cfg(all(not(target_os = "windows"), not(target_os = "ios"), not(target_arch = "wasm32")))]
fn get_uptime() -> f64 {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    let ret = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) };
    assert!(ret == 0);
    time.tv_sec as f64 + time.tv_nsec as f64 * 1e-9
}

#[cfg(target_arch = "wasm32")]
fn get_uptime() -> f64 {
    miniquad::date::now()
}

#[cfg(target_os = "ios")]
fn get_uptime() -> f64 {
    objc2_foundation::NSProcessInfo::processInfo().systemUptime()
}

#[cfg(target_os = "windows")]
fn get_uptime() -> f64 {
    miniquad::native::windows::get_uptime()
}

pub struct FlickTracker {
    threshold: f32,
    last_point: Point,
    last_delta: Option<Vector>,
    last_time: f32,
    flicked: bool,
    stopped: bool,
}

impl FlickTracker {
    pub fn new(_dpi: u32, time: f32, point: Point) -> Self {
        // TODO maybe a better approach?
        let dpi = 275;
        Self {
            threshold: FLICK_SPEED_THRESHOLD * dpi as f32 / 386.,
            last_point: point,
            last_delta: None,
            last_time: time,
            flicked: false,
            stopped: true,
        }
    }

    pub fn push(&mut self, time: f32, position: Point) {
        let delta = position - self.last_point;
        self.last_point = position;
        if let Some(last_delta) = &self.last_delta {
            let dt = time - self.last_time;
            let speed = delta.dot(last_delta) / dt;
            if speed < self.threshold {
                self.stopped = true;
            }
            if self.stopped && !self.flicked {
                self.flicked = delta.magnitude() / dt >= self.threshold * 2.;
            }
            // if speed < self.threshold || self.stopped {
            // self.stopped = delta.magnitude() / dt < self.threshold * 5.;
            // self.flicked = self.threshold <= speed;
            // if self.flicked {
            // warn!("new flick!");
            // }
            // }
        }
        self.last_delta = Some(delta.normalize());
        self.last_time = time;
    }
}

#[derive(Debug, Clone)]
pub enum JudgeStatus {
    NotJudged,
    PreJudge,
    Judged,
    Hold(bool, f64, f64, bool, f64), // perfect, at, diff, pre-judge, up-time
}

#[repr(u8)]
#[derive(Debug, Copy, Clone, Serialize)]
pub enum Judgement {
    Perfect,
    Good,
    Bad,
    Miss,
}

#[cfg(not(closed))]
#[derive(Default)]
pub(crate) struct JudgeInner {
    diffs: Vec<f64>,
    timed_diffs: Vec<f64>,

    combo: u32,
    max_combo: u32,
    counts: [u32; 4],
    num_of_notes: u32,
    early_kind: [u32; 4],
    late_kind: [u32; 4],
    challenge_mode: bool,
}

#[cfg(not(closed))]
impl JudgeInner {
    pub fn new(num_of_notes: u32) -> Self {
        Self {
            diffs: Vec::new(),
            timed_diffs: Vec::new(),

            combo: 0,
            max_combo: 0,
            counts: [0; 4],
            num_of_notes,
            early_kind: [0; 4],
            late_kind: [0; 4],
            challenge_mode: false,
        }
    }

    pub fn set_challenge_mode(&mut self, challenge: bool) {
        self.challenge_mode = challenge;
    }

    pub fn record_timed_diff(&mut self, diff: f64) {
        if diff.is_finite() && diff.abs() > 1e-6 {
            self.timed_diffs.push(diff);
        }
    }

    pub fn commit(&mut self, what: Judgement, diff: f64) {
        use Judgement::*;
        if matches!(what, Judgement::Good) {
            self.diffs.push(diff);
        }
        if matches!(what, Perfect | Good | Bad) && diff.is_finite() && diff.abs() > 1e-6 {
            self.timed_diffs.push(diff);
        }
        if diff < 0. {
            self.early_kind[what as usize] += 1;
        } else if diff > 0. {
            self.late_kind[what as usize] += 1;
        }
        self.counts[what as usize] += 1;
        match what {
            Perfect | Good => {
                self.combo += 1;
                if self.combo > self.max_combo {
                    self.max_combo = self.combo;
                }
            }
            _ => {
                self.combo = 0;
            }
        }
    }

    pub fn reset(&mut self) {
        self.combo = 0;
        self.max_combo = 0;
        self.counts = [0; 4];
        self.diffs.clear();
        self.timed_diffs.clear();
        self.early_kind = [0; 4];
        self.late_kind = [0; 4];
    }

    pub fn accuracy(&self) -> f64 {
        (self.counts[0] as f64 + self.counts[1] as f64 * 0.65) / self.num_of_notes as f64
    }

    pub fn real_time_accuracy(&self) -> f64 {
        let cnt = self.counts.iter().sum::<u32>();
        if cnt == 0 {
            return 1.;
        }
        (self.counts[0] as f64 + self.counts[1] as f64 * 0.65) / cnt as f64
    }

    pub fn score(&self) -> u32 {
        const TOTAL: u32 = 1000000;
        if self.counts[0] == self.num_of_notes {
            TOTAL
        } else if self.challenge_mode {
            (self.accuracy() * TOTAL as f64).round() as u32
        } else {
            let score = (0.9 * self.accuracy() + self.max_combo as f64 / self.num_of_notes as f64 * 0.1) * TOTAL as f64;
            score.round() as u32
        }
    }

    pub fn result(&self) -> PlayResult {
        let early = self.diffs.iter().filter(|it| **it < 0.).count() as u32;
        let std = if self.timed_diffs.is_empty() {
            0.0
        } else {
            let n = self.timed_diffs.len() as f64;
            let mean = self.timed_diffs.iter().sum::<f64>() / n;
            let var = self
                .timed_diffs
                .iter()
                .map(|d| {
                    let v = d - mean;
                    v * v
                })
                .sum::<f64>()
                / n;
            var.sqrt() as f32
        };
        PlayResult {
            score: self.score(),
            accuracy: self.accuracy(),
            max_combo: self.max_combo,
            num_of_notes: self.num_of_notes,
            counts: self.counts,
            early,
            late: self.diffs.len() as u32 - early,
            std,
            early_kind: self.early_kind,
            late_kind: self.late_kind,
        }
    }

    pub fn combo(&self) -> u32 {
        self.combo
    }

    pub fn counts(&self) -> [u32; 4] {
        self.counts
    }
}

#[rustfmt::skip]
#[cfg(closed)]
pub mod inner;
#[cfg(closed)]
use inner::*;

type Judgements = Vec<(f64, u32, u32, Result<Judgement, bool>)>;

pub struct PhigrosFlickState {
    pub last_pos: Vec2,
    pub is_new_flick: bool,
    pub stopped: bool,
}

#[repr(C)]
pub struct Judge {
    // notes of each line in order
    // LinkedList::drain_filter is unstable...
    pub notes: Vec<(Vec<u32>, usize)>,
    pub trackers: HashMap<u64, FlickTracker>,
    pub last_time: f64,

    key_down_count: u32,

    pub(crate) inner: JudgeInner,
    pub judgements: RefCell<Judgements>,
    frame_deltas: VecDeque<f64>,
    last_frame_uptime: f64,
    phigros_flick: HashMap<u64, PhigrosFlickState>,
}

#[derive(Default)]
struct TouchStatus {
    touches: Vec<Touch>,
    key_delta: i32,
    keys_down: u32,
}

static SUBSCRIBER_ID: Lazy<usize> = Lazy::new(register_input_subscriber);
thread_local! {
    static TOUCHES: RefCell<TouchStatus> = RefCell::default();
    static WHEEL: RefCell<(f32, f32)> = RefCell::default();
}

pub fn take_wheel() -> (f32, f32) {
    WHEEL.with(|it| mem::take(&mut *it.borrow_mut()))
}

thread_local! {
    static TOUCH_VP: std::cell::Cell<Option<(i32, i32, i32, i32)>> = const { std::cell::Cell::new(None) };
}

impl Judge {
    pub fn new(chart: &Chart) -> Self {
        let notes = chart
            .lines
            .iter()
            .map(|line| {
                let mut idx: Vec<u32> = (0..(line.notes.len() as u32)).filter(|it| !line.notes[*it as usize].fake).collect();
                idx.sort_by_key(|id| line.notes[*id as usize].time.not_nan());
                (idx, 0)
            })
            .collect();
        Self {
            notes,
            trackers: HashMap::new(),
            last_time: 0.,

            key_down_count: 0,

            inner: JudgeInner::new(chart.lines.iter().map(|it| it.notes.iter().filter(|it| !it.fake).count() as u32).sum()),
            judgements: RefCell::new(Vec::new()),
            frame_deltas: VecDeque::with_capacity(10),
            last_frame_uptime: 0.,
            phigros_flick: HashMap::new(),
        }
    }

    pub fn set_challenge_mode(&mut self, challenge: bool) {
        #[cfg(not(closed))]
        self.inner.set_challenge_mode(challenge);
        #[cfg(closed)]
        let _ = challenge;
    }

    pub fn reset(&mut self) {
        self.notes.iter_mut().for_each(|it| it.1 = 0);
        self.trackers.clear();
        self.inner.reset();
        self.judgements.borrow_mut().clear();
        self.frame_deltas.clear();
        self.last_frame_uptime = 0.;
        self.phigros_flick.clear();
    }

    /// Advance note pointers past notes before time `t`, marking them as judged.
    /// Used in exercise mode to skip notes before the exercise range start.
    pub fn advance_to(&mut self, chart: &mut Chart, t: f64) {
        for (line, (idx, st)) in chart.lines.iter_mut().zip(self.notes.iter_mut()) {
            while *st < idx.len() {
                let note = &mut line.notes[idx[*st] as usize];
                if note.time >= t {
                    break;
                }
                note.judge = JudgeStatus::Judged;
                *st += 1;
            }
        }
        self.last_time = t;
    }

    pub fn commit(&mut self, t: f64, what: Judgement, line_id: u32, note_id: u32, diff: f64) {
        self.judgements.borrow_mut().push((t, line_id, note_id, Ok(what)));
        self.inner.commit(what, diff);
    }

    #[inline]
    pub fn accuracy(&self) -> f64 {
        self.inner.accuracy()
    }

    #[inline]
    pub fn real_time_accuracy(&self) -> f64 {
        self.inner.real_time_accuracy()
    }

    #[inline]
    pub fn score(&self) -> u32 {
        self.inner.score()
    }

    pub(crate) fn on_new_frame() {
        let mut handler = Handler {
            status: TouchStatus::default(),
            wheel: (0., 0.),
        };
        repeat_all_miniquad_input(&mut handler, *SUBSCRIBER_ID);
        handler.finalize();
        TOUCHES.with(|it| {
            *it.borrow_mut() = handler.status;
        });
        WHEEL.with(|it| {
            *it.borrow_mut() = handler.wheel;
        });
    }

    pub fn set_touch_viewport(vp: Option<(i32, i32, i32, i32)>) {
        TOUCH_VP.with(|c| c.set(vp));
    }

    fn touch_transform(flip_x: bool) -> impl Fn(&mut Touch) {
        let vp = TOUCH_VP.with(|c| c.get()).unwrap_or_else(get_viewport);
        move |touch| {
            let p = touch.position;
            touch.position = vec2(
                (p.x - vp.0 as f32) / vp.2 as f32 * 2. - 1.,
                ((p.y - (screen_height() - (vp.1 + vp.3) as f32)) / vp.3 as f32 * 2. - 1.) / (vp.2 as f32 / vp.3 as f32),
            );
            if flip_x {
                touch.position.x *= -1.;
            }
        }
    }

    pub fn get_touches() -> Vec<Touch> {
        TOUCHES.with(|it| {
            let guard = it.borrow();
            let tr = Self::touch_transform(false);
            guard
                .touches
                .iter()
                .cloned()
                .map(|mut it| {
                    tr(&mut it);
                    it
                })
                .collect()
        })
    }

    pub fn update(&mut self, res: &mut Resource, chart: &mut Chart, bad_notes: &mut Vec<BadNote>) {
        let is_challenge = res.config.judge_mode == crate::config::JudgeMode::Challenge;
        self.set_challenge_mode(is_challenge);
        if res.config.autoplay() {
            self.auto_play_update(res, chart);
            return;
        }
        if matches!(
            res.config.judge_mode,
            crate::config::JudgeMode::Phigros | crate::config::JudgeMode::Challenge
        ) {
            self.phigros_update(res, chart, bad_notes, is_challenge);
            return;
        }
        const X_DIFF_MAX: f64 = 0.21 / (16. / 9.) * 2.;
        let spd = res.config.speed as f64;

        let uptime = get_uptime();

        let t = res.time;
        // TODO optimize
        let mut touches: HashMap<u64, Touch> = {
            let mut touches = touches();
            let btn = MouseButton::Left;
            let id = button_to_id(btn);
            if is_mouse_button_pressed(btn) {
                let p = mouse_position();
                touches.push(Touch {
                    id,
                    phase: TouchPhase::Started,
                    position: vec2(p.0, p.1),
                    time: f64::NEG_INFINITY,
                });
            } else if is_mouse_button_down(btn) {
                let p = mouse_position();
                touches.push(Touch {
                    id,
                    phase: TouchPhase::Moved,
                    position: vec2(p.0, p.1),
                    time: f64::NEG_INFINITY,
                });
            } else if is_mouse_button_released(btn) {
                let p = mouse_position();
                touches.push(Touch {
                    id,
                    phase: TouchPhase::Ended,
                    position: vec2(p.0, p.1),
                    time: f64::NEG_INFINITY,
                });
            }
            let tr = Self::touch_transform(res.config.flip_x());
            touches
                .into_iter()
                .map(|mut it| {
                    tr(&mut it);
                    (it.id, it)
                })
                .collect()
        };
        let (events, keys_down, key_delta) = TOUCHES.with(|it| {
            let guard = it.borrow();
            let events = guard.touches.clone();
            if res.config.use_keyboard {
                (events, guard.keys_down, guard.key_delta)
            } else {
                (events, 0, 0)
            }
        });
        self.key_down_count = self.key_down_count.saturating_add_signed(key_delta);
        {
            fn to_local(Vec2 { x, y }: Vec2) -> Point {
                Point::new(x / screen_width() * 2. - 1., y / screen_height() * 2. - 1.)
            }
            let delta = (t / spd - self.last_time) / (events.len() + 1) as f64;
            let mut t = self.last_time;
            for Touch {
                id,
                phase,
                position: p,
                time,
            } in events.into_iter()
            {
                t += delta;
                let t = t as f32;
                let p = to_local(p);
                match phase {
                    TouchPhase::Started => {
                        self.trackers.insert(id, FlickTracker::new(res.dpi, t, p));
                        touches
                            .entry(id)
                            .or_insert_with(|| Touch {
                                id,
                                phase: TouchPhase::Started,
                                position: vec2(p.x, p.y),
                                time,
                            })
                            .phase = TouchPhase::Started;
                    }
                    TouchPhase::Moved | TouchPhase::Stationary => {
                        if let Some(tracker) = self.trackers.get_mut(&id) {
                            tracker.push(t, p);
                        }
                    }
                    TouchPhase::Ended | TouchPhase::Cancelled => {
                        self.trackers.remove(&id);
                    }
                }
            }
        }
        let touches: Vec<Touch> = touches
            .into_values()
            .map(|mut it| {
                it.time = if it.time.is_infinite() {
                    f64::NEG_INFINITY
                } else {
                    t - (uptime - it.time) * spd
                };
                it
            })
            .collect();
        // pos[line][touch]
        let mut pos = Vec::<Vec<Option<Point>>>::with_capacity(chart.lines.len());
        for id in 0..chart.lines.len() {
            chart.lines[id].object.set_time(t);
            let inv = chart.lines[id].now_transform(res, &chart.lines).try_inverse().unwrap();
            pos.push(
                touches
                    .iter()
                    .map(|touch| {
                        let p = touch.position;
                        let p = inv.transform_point(&Point::new(p.x, -p.y));
                        fn ok(f: f32) -> bool {
                            matches!(f.classify(), FpCategory::Zero | FpCategory::Subnormal | FpCategory::Normal)
                        }
                        if ok(p.x) && ok(p.y) {
                            Some(p)
                        } else {
                            None
                        }
                    })
                    .collect(),
            );
        }
        let time_of = |touch: &Touch| {
            if touch.time.is_infinite() {
                t
            } else {
                touch.time
            }
        };
        let mut judgements = Vec::new();
        // clicks & flicks
        for (id, touch) in touches.iter().enumerate() {
            let click = touch.phase == TouchPhase::Started;
            let flick =
                matches!(touch.phase, TouchPhase::Moved | TouchPhase::Stationary) && self.trackers.get_mut(&touch.id).is_some_and(|it| it.flicked);
            if !(click || flick) {
                continue;
            }
            let t = time_of(touch);
            let mut closest = (None, X_DIFF_MAX, LIMIT_BAD, LIMIT_BAD + (X_DIFF_MAX / NOTE_WIDTH_RATIO_BASE - 1.).max(0.) * DIST_FACTOR);
            for (line_id, ((line, pos), (idx, st))) in chart.lines.iter_mut().zip(pos.iter()).zip(self.notes.iter_mut()).enumerate() {
                let Some(pos) = pos[id] else {
                    continue;
                };
                for id in &idx[*st..] {
                    let note = &mut line.notes[*id as usize];
                    if !matches!(note.judge, JudgeStatus::NotJudged | JudgeStatus::PreJudge) {
                        continue;
                    }
                    if !click && matches!(note.kind, NoteKind::Click | NoteKind::Hold { .. }) {
                        continue;
                    }
                    let dt = (note.time - t) / spd;
                    if dt >= closest.3 {
                        break;
                    }
                    let dt = if dt < 0. { (dt + EARLY_OFFSET).min(0.).abs() } else { dt };
                    let x = &mut note.object.translation.0;
                    x.set_time(t);
                    let dist = (x.now() - pos.x).abs() as f64 / note.judge_area as f64;
                    if dist > X_DIFF_MAX {
                        continue;
                    }
                    if dt
                        > if matches!(note.kind, NoteKind::Click) {
                            LIMIT_BAD - LIMIT_PERFECT * (dist - 0.9).max(0.)
                        } else {
                            LIMIT_GOOD
                        }
                    {
                        continue;
                    }
                    let dt = if matches!(note.kind, NoteKind::Flick | NoteKind::Drag) {
                        dt + LIMIT_GOOD
                    } else {
                        dt
                    };
                    let key = dt + (dist / NOTE_WIDTH_RATIO_BASE - 1.).max(0.) * DIST_FACTOR;
                    if key < closest.3 {
                        closest = (Some((line_id, *id)), dist, dt, key);
                    }
                }
            }
            if let (Some((line_id, id)), _, dt, _) = closest {
                let line = &mut chart.lines[line_id];
                if matches!(line.notes[id as usize].kind, NoteKind::Drag) {
                    debug!("reject by drag");
                    continue;
                }
                if click {
                    // click & hold
                    let note = &mut line.notes[id as usize];
                    if matches!(note.kind, NoteKind::Flick) {
                        continue; // to next loop
                    }
                    if dt <= LIMIT_GOOD || matches!(note.kind, NoteKind::Hold { .. }) {
                        match note.kind {
                            NoteKind::Click => {
                                note.judge = JudgeStatus::Judged;
                                judgements.push((if dt <= LIMIT_PERFECT { Judgement::Perfect } else { Judgement::Good }, line_id, id, Some(t)));
                            }
                            NoteKind::Hold { .. } => {
                                note.hitsound.play(res);
                                self.judgements.borrow_mut().push((t, line_id as _, id, Err(dt <= LIMIT_PERFECT)));
                                note.judge = JudgeStatus::Hold(dt <= LIMIT_PERFECT, t, t, false, f64::INFINITY);
                            }
                            _ => unreachable!(),
                        };
                    } else {
                        // prevent extra judgements
                        if matches!(note.judge, JudgeStatus::NotJudged) {
                            // keep the note after bad judgement
                            line.notes[id as usize].judge = JudgeStatus::PreJudge;
                            judgements.push((Judgement::Bad, line_id, id, None));
                        }
                    }
                } else {
                    // flick
                    line.notes[id as usize].judge = JudgeStatus::PreJudge;
                    if let Some(tracker) = self.trackers.get_mut(&touch.id) {
                        tracker.flicked = false;
                    }
                }
            }
        }
        for _ in 0..keys_down {
            // find the earliest not judged click / hold note
            if let Some((line_id, id)) = chart
                .lines
                .iter()
                .zip(self.notes.iter())
                .enumerate()
                .filter_map(|(line_id, (line, (idx, st)))| {
                    idx[*st..]
                        .iter()
                        .cloned()
                        .find(|id| {
                            let note = &line.notes[*id as usize];
                            matches!(note.judge, JudgeStatus::NotJudged) && matches!(note.kind, NoteKind::Click | NoteKind::Hold { .. })
                        })
                        .map(|id| (line_id, id))
                })
                .min_by_key(|(line_id, id)| chart.lines[*line_id].notes[*id as usize].time.not_nan())
            {
                let note = &mut chart.lines[line_id].notes[id as usize];
                let dt = (t - note.time).abs() / spd;
                if dt <= if matches!(note.kind, NoteKind::Click) { LIMIT_BAD } else { LIMIT_GOOD } {
                    match note.kind {
                        NoteKind::Click => {
                            note.judge = JudgeStatus::Judged;
                            judgements.push((
                                if dt <= LIMIT_PERFECT {
                                    Judgement::Perfect
                                } else if dt <= LIMIT_GOOD {
                                    Judgement::Good
                                } else {
                                    Judgement::Bad
                                },
                                line_id,
                                id,
                                None,
                            ));
                        }
                        NoteKind::Hold { .. } => {
                            note.hitsound.play(res);
                            self.judgements.borrow_mut().push((t, line_id as _, id, Err(dt <= LIMIT_PERFECT)));
                            note.judge = JudgeStatus::Hold(dt <= LIMIT_PERFECT, t, t, false, f64::INFINITY);
                        }
                        _ => unreachable!(),
                    };
                }
            } else {
                break;
            }
        }
        for (line_id, ((line, pos), (idx, st))) in chart.lines.iter_mut().zip(pos.iter()).zip(self.notes.iter()).enumerate() {
            line.object.set_time(t);
            for id in &idx[*st..] {
                let note = &mut line.notes[*id as usize];
                if let NoteKind::Hold { end_time, .. } = &note.kind {
                    if let JudgeStatus::Hold(.., ref mut pre_judge, ref mut up_time) = note.judge {
                        if (*end_time - t) / spd <= LIMIT_BAD {
                            *pre_judge = true;
                            continue;
                        }
                        let x = &mut note.object.translation.0;
                        x.set_time(t);
                        let x = x.now();
                        if self.key_down_count == 0
                            && !pos
                                .iter()
                                .any(|it| it.is_some_and(|it| (it.x - x).abs() as f64 / note.judge_area as f64 <= X_DIFF_MAX))
                        {
                            if t > *up_time + UP_TOLERANCE {
                                note.judge = JudgeStatus::Judged;
                                judgements.push((Judgement::Miss, line_id, *id, None));
                            } else if up_time.is_infinite() {
                                *up_time = t;
                            }
                        } else {
                            *up_time = f64::INFINITY;
                        }
                        continue;
                    }
                }
                if !matches!(note.judge, JudgeStatus::NotJudged) {
                    continue;
                }
                // process miss
                let dt = (t - note.time) / spd;
                if dt > LIMIT_BAD {
                    note.judge = JudgeStatus::Judged;
                    judgements.push((Judgement::Miss, line_id, *id, None));
                    continue;
                }
                if -dt > LIMIT_BAD {
                    break;
                }
                if !matches!(note.kind, NoteKind::Drag) && (self.key_down_count == 0 || !matches!(note.kind, NoteKind::Flick)) {
                    continue;
                }
                let dt = dt.abs();
                let x = &mut note.object.translation.0;
                x.set_time(t);
                let x = x.now();
                if self.key_down_count != 0
                    || pos.iter().any(|it| {
                        it.is_some_and(|it| {
                            let dx = (it.x - x).abs() as f64 / note.judge_area as f64;
                            dx <= X_DIFF_MAX && dt <= (LIMIT_BAD - LIMIT_PERFECT * (dx - 0.9).max(0.))
                        })
                    })
                {
                    note.judge = JudgeStatus::PreJudge;
                }
            }
        }
        // process pre-judge
        for (line_id, (line, (idx, st))) in chart.lines.iter_mut().zip(self.notes.iter()).enumerate() {
            line.object.set_time(t);
            for id in &idx[*st..] {
                let note = &mut line.notes[*id as usize];
                if let JudgeStatus::Hold(perfect, .., diff, true, _) = note.judge {
                    if let NoteKind::Hold { end_time, .. } = &note.kind {
                        if *end_time <= t {
                            note.judge = JudgeStatus::Judged;
                            judgements.push((if perfect { Judgement::Perfect } else { Judgement::Good }, line_id, *id, Some(diff)));
                            continue;
                        }
                    }
                }
                // TODO adjust
                let ghost_t = t + LIMIT_GOOD;
                if matches!(note.kind, NoteKind::Click) {
                    if ghost_t < note.time {
                        break;
                    }
                } else if t < note.time {
                    continue;
                }
                if matches!(note.judge, JudgeStatus::PreJudge) {
                    let diff = if let JudgeStatus::Hold(.., diff, _, _) = note.judge {
                        Some(diff)
                    } else {
                        None
                    };
                    note.judge = JudgeStatus::Judged;
                    if !matches!(note.kind, NoteKind::Click) {
                        judgements.push((Judgement::Perfect, line_id, *id, diff));
                    }
                }
            }
        }
        for (judgement, line_id, id, diff) in judgements {
            let line = &mut chart.lines[line_id];
            let note = &mut line.notes[id as usize];
            line.object.set_time(t);
            note.object.set_time(t);
            let line = &chart.lines[line_id];
            let note = &line.notes[id as usize];
            let line_tr = line.now_transform(res, &chart.lines);
            self.commit(
                t,
                judgement,
                line_id as _,
                id,
                if matches!(judgement, Judgement::Miss) {
                    0.25
                } else if matches!(note.kind, NoteKind::Drag | NoteKind::Flick) {
                    0.
                } else {
                    (diff.unwrap_or(t) - note.time) / spd
                },
            );
            if matches!(note.kind, NoteKind::Hold { .. }) {
                continue;
            }
            if match judgement {
                Judgement::Perfect => {
                    res.with_model(line_tr * note.object.now(res), |res| {
                        res.emit_at_origin(note.rotation(line), note.fx_color.unwrap_or_else(|| res.res_pack.info.fx_perfect()))
                    });
                    true
                }
                Judgement::Good => {
                    res.with_model(line_tr * note.object.now(res), |res| {
                        res.emit_at_origin(note.rotation(line), note.fx_color.unwrap_or_else(|| res.res_pack.info.fx_good()))
                    });
                    true
                }
                Judgement::Bad => {
                    if !matches!(note.kind, NoteKind::Hold { .. }) {
                        bad_notes.push(BadNote {
                            time: t,
                            kind: note.kind.clone(),
                            matrix: {
                                let mut mat = line_tr;
                                if !note.above {
                                    mat.append_nonuniform_scaling_mut(&Vector::new(1., -1.));
                                }
                                let incline_sin = line.incline.now_opt().map(|it| it.to_radians().sin()).unwrap_or_default();
                                mat *= note.now_transform(
                                    res,
                                    &line.ctrl_obj.borrow_mut(),
                                    ((note.height - line.height.now() as f64) / res.aspect_ratio as f64 * note.speed) as f32,
                                    incline_sin,
                                );
                                mat
                            },
                        });
                    }
                    false
                }
                _ => false,
            } {
                note.hitsound.play(res);
            }
        }
        for (line, (idx, st)) in chart.lines.iter().zip(self.notes.iter_mut()) {
            while idx
                .get(*st)
                .is_some_and(|id| matches!(line.notes[*id as usize].judge, JudgeStatus::Judged))
            {
                *st += 1;
            }
        }
        self.last_time = t / spd;
    }

    /// Official Phigros 3.19.3 judgement engine (Normal & Challenge modes).
    fn phigros_update(&mut self, res: &mut Resource, chart: &mut Chart, bad_notes: &mut Vec<BadNote>, challenge: bool) {
        let spd = res.config.speed as f64;
        let uptime = get_uptime();
        let frame_dt = if self.last_frame_uptime > 0.0 {
            (uptime - self.last_frame_uptime).clamp(0.001, 0.1)
        } else {
            1.0 / 60.0
        };
        self.last_frame_uptime = uptime;
        if self.frame_deltas.len() >= 10 {
            self.frame_deltas.pop_front();
        }
        self.frame_deltas.push_back(frame_dt);
        let frame_comp = if challenge && !self.frame_deltas.is_empty() {
            (self.frame_deltas.iter().sum::<f64>() / self.frame_deltas.len() as f64) * 0.5
        } else {
            0.0
        };

        let (perfect_range, good_range, bad_range) = if challenge {
            (0.04 + frame_comp, 0.09 + frame_comp, 0.14 + frame_comp)
        } else {
            (0.08, 0.18, 0.22)
        };
        let flick_range = 1.75 * perfect_range;
        const SETTLE_LEAD: f64 = 0.005; // +5ms Drag/Flick settle lead
        const DRAG_ARM_RANGE: f64 = 0.1; // ±100ms Drag arm window
        const HOLD_TAIL_FALLBACK: f64 = 0.25; // tail + 250ms fallback miss
        const TAP_HOLD_HALF_NDC: f64 = 1.9 * 0.1125;
        const DRAG_FLICK_HALF_NDC: f64 = 2.1 * 0.1125;

        let vp = TOUCH_VP.with(|c| c.get()).unwrap_or_else(get_viewport);
        let screen_asp = (vp.2.max(1) as f64) / (vp.3.max(1) as f64);
        let k_scale = (screen_asp / (16.0 / 9.0)).min(1.0);
        let dpi = if res.dpi >= 72 && res.dpi <= 1000 { res.dpi as f32 } else { 275.0 };
        let flick_v_threshold = (18.0 / 380.0) * dpi;

        let t = res.time;

        // Collect raw touches (screen pixels for Flick speed, transformed for line-local X)
        let mut raw_touches = touches();
        let btn = MouseButton::Left;
        let mouse_id = button_to_id(btn);
        if is_mouse_button_pressed(btn) {
            let p = mouse_position();
            raw_touches.push(Touch { id: mouse_id, phase: TouchPhase::Started, position: vec2(p.0, p.1), time: f64::NEG_INFINITY });
        } else if is_mouse_button_down(btn) {
            let p = mouse_position();
            raw_touches.push(Touch { id: mouse_id, phase: TouchPhase::Moved, position: vec2(p.0, p.1), time: f64::NEG_INFINITY });
        } else if is_mouse_button_released(btn) {
            let p = mouse_position();
            raw_touches.push(Touch { id: mouse_id, phase: TouchPhase::Ended, position: vec2(p.0, p.1), time: f64::NEG_INFINITY });
        }

        // Update 360-degree omnidirectional DPI-scaled Flick speed per finger
        let mut active_ids = Vec::with_capacity(raw_touches.len());
        for rt in &raw_touches {
            if matches!(rt.phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                self.phigros_flick.remove(&rt.id);
                continue;
            }
            active_ids.push(rt.id);
            let entry = self.phigros_flick.entry(rt.id).or_insert(PhigrosFlickState {
                last_pos: rt.position,
                is_new_flick: false,
                stopped: true,
            });
            if matches!(rt.phase, TouchPhase::Started) {
                entry.last_pos = rt.position;
                entry.is_new_flick = false;
                entry.stopped = true;
            } else {
                let d = rt.position - entry.last_pos;
                entry.last_pos = rt.position;
                let v = (d.x * d.x + d.y * d.y).sqrt() / (frame_dt as f32).max(1e-4);
                entry.is_new_flick = v >= flick_v_threshold;
                entry.stopped = v < flick_v_threshold;
            }
        }
        self.phigros_flick.retain(|id, _| active_ids.contains(id));

        let tr = Self::touch_transform(res.config.flip_x());
        let mut touch_map: HashMap<u64, Touch> = raw_touches
            .into_iter()
            .filter(|it| !matches!(it.phase, TouchPhase::Ended | TouchPhase::Cancelled))
            .map(|mut it| {
                tr(&mut it);
                (it.id, it)
            })
            .collect();

        let (events, _keys_down, key_delta) = TOUCHES.with(|it| {
            let guard = it.borrow();
            let events = guard.touches.clone();
            if res.config.use_keyboard {
                (events, guard.keys_down, guard.key_delta)
            } else {
                (events, 0, 0)
            }
        });
        self.key_down_count = self.key_down_count.saturating_add_signed(key_delta);
        for ev in events {
            if matches!(ev.phase, TouchPhase::Started) {
                let mut t_ev = ev;
                tr(&mut t_ev);
                touch_map.entry(t_ev.id).or_insert(t_ev).phase = TouchPhase::Started;
            }
        }

        let touches: Vec<Touch> = touch_map
            .into_values()
            .map(|mut it| {
                it.time = if it.time.is_infinite() {
                    f64::NEG_INFINITY
                } else {
                    t - (uptime - it.time) * spd
                };
                it
            })
            .collect();

        let mut pos = Vec::<Vec<Option<Point>>>::with_capacity(chart.lines.len());
        for id in 0..chart.lines.len() {
            chart.lines[id].object.set_time(t);
            let inv = chart.lines[id].now_transform(res, &chart.lines).try_inverse().unwrap();
            pos.push(
                touches
                    .iter()
                    .map(|touch| {
                        let p = inv.transform_point(&Point::new(touch.position.x, -touch.position.y));
                        fn ok(f: f32) -> bool {
                            matches!(f.classify(), FpCategory::Zero | FpCategory::Subnormal | FpCategory::Normal)
                        }
                        if ok(p.x) && ok(p.y) { Some(p) } else { None }
                    })
                    .collect(),
            );
        }

        let time_of = |touch: &Touch| if touch.time.is_infinite() { t } else { touch.time };
        let mut judgements: Vec<(Judgement, usize, u32, Option<f64>)> = Vec::new();

        // 1. Sequential per-finger processing (TouchPhase::Started -> Tap/Hold, isNewFlick -> Flick)
        for (tid, touch) in touches.iter().enumerate() {
            let tt = time_of(touch);
            if touch.phase == TouchPhase::Started {
                let mut best: Option<(usize, u32, f64, f64)> = None; // (line_id, note_id, abs_delta, delta)
                for (line_id, ((line, line_pos), (idx, st))) in chart.lines.iter_mut().zip(pos.iter()).zip(self.notes.iter()).enumerate() {
                    let Some(fp) = line_pos[tid] else { continue; };
                    for &nid in &idx[*st..] {
                        let note = &mut line.notes[nid as usize];
                        if !matches!(note.judge, JudgeStatus::NotJudged) {
                            continue;
                        }
                        if !matches!(note.kind, NoteKind::Click | NoteKind::Hold { .. }) {
                            continue;
                        }
                        let delta = (note.time - tt) / spd;
                        if delta >= bad_range {
                            break;
                        }
                        if delta <= -good_range {
                            continue;
                        }
                        let x = &mut note.object.translation.0;
                        x.set_time(tt);
                        let dist_k = ((x.now() - fp.x).abs() as f64) * k_scale;
                        if dist_k >= TAP_HOLD_HALF_NDC * note.judge_area as f64 {
                            continue;
                        }
                        let ad = delta.abs();
                        if best.is_none_or(|b| ad < b.2) {
                            best = Some((line_id, nid, ad, delta));
                        }
                    }
                }
                if let Some((line_id, nid, ad, delta)) = best {
                    let note = &mut chart.lines[line_id].notes[nid as usize];
                    let judge_time = -delta; // >0 late, <0 early
                    match note.kind {
                        NoteKind::Click => {
                            note.judge = JudgeStatus::Judged;
                            let j = if ad < perfect_range {
                                Judgement::Perfect
                            } else if ad < good_range {
                                Judgement::Good
                            } else {
                                Judgement::Bad
                            };
                            judgements.push((j, line_id, nid, Some(judge_time)));
                        }
                        NoteKind::Hold { .. } => {
                            let is_perfect = ad < perfect_range;
                            if ad < good_range {
                                note.hitsound.play(res);
                                self.judgements.borrow_mut().push((tt, line_id as _, nid, Err(is_perfect)));
                                // Store safeFrame = 2.0 in the 5th slot
                                note.judge = JudgeStatus::Hold(is_perfect, tt, judge_time, false, 2.0);
                            }
                        }
                        _ => {}
                    }
                }
            }

            let is_new_flick = self.phigros_flick.get(&touch.id).is_some_and(|s| s.is_new_flick);
            if is_new_flick {
                for ((line, line_pos), (idx, st)) in chart.lines.iter_mut().zip(pos.iter()).zip(self.notes.iter()) {
                    let Some(fp) = line_pos[tid] else { continue; };
                    for &nid in &idx[*st..] {
                        let note = &mut line.notes[nid as usize];
                        if !matches!(note.judge, JudgeStatus::NotJudged) || !matches!(note.kind, NoteKind::Flick) {
                            continue;
                        }
                        let delta = (note.time - tt) / spd;
                        if delta >= flick_range {
                            break;
                        }
                        if delta <= -flick_range {
                            continue;
                        }
                        let x = &mut note.object.translation.0;
                        x.set_time(tt);
                        let dist_k = ((x.now() - fp.x).abs() as f64) * k_scale;
                        if dist_k < DRAG_FLICK_HALF_NDC * note.judge_area as f64 {
                            note.judge = JudgeStatus::PreJudge;
                        }
                    }
                }
            }
        }

        // 2. Per-note state machine: Hold safeFrame & early tail settle, Drag arm/settle, Flick settle, timeouts
        for (line_id, ((line, line_pos), (idx, st))) in chart.lines.iter_mut().zip(pos.iter()).zip(self.notes.iter()).enumerate() {
            line.object.set_time(t);
            for &nid in &idx[*st..] {
                let note = &mut line.notes[nid as usize];
                if let NoteKind::Hold { end_time, .. } = note.kind {
                    if let JudgeStatus::Hold(is_perfect, _at, diff, ref mut pre_judge, ref mut safe_frame) = note.judge {
                        // Early irreversible tail lock: once t > end_time - bad_range * spd, lock pre_judge = true
                        // (finger can lift freely without missing) and keep JudgeStatus::Hold until end_time
                        // so note.rs does not dim the Hold bar to 0.5 alpha (miss visual) before the tail ends.
                        if t >= end_time {
                            note.judge = JudgeStatus::Judged;
                            judgements.push((if is_perfect { Judgement::Perfect } else { Judgement::Good }, line_id, nid, Some(diff)));
                            continue;
                        }
                        if *pre_judge || t > end_time - bad_range * spd {
                            *pre_judge = true;
                            continue;
                        }
                        let x = &mut note.object.translation.0;
                        x.set_time(t);
                        let nx = x.now();
                        let in_contact = self.key_down_count > 0
                            || line_pos.iter().any(|fp| {
                                fp.is_some_and(|p| ((p.x - nx).abs() as f64) * k_scale < TAP_HOLD_HALF_NDC * note.judge_area as f64)
                            });
                        if in_contact {
                            *safe_frame = 2.0;
                        } else {
                            *safe_frame -= 1.0;
                            if *safe_frame < 0.0 {
                                note.judge = JudgeStatus::Judged;
                                judgements.push((Judgement::Miss, line_id, nid, None));
                            }
                        }
                        continue;
                    }
                    // Unhit Hold fallback timeout (tail + 250ms)
                    if matches!(note.judge, JudgeStatus::NotJudged) && t > end_time + HOLD_TAIL_FALLBACK * spd {
                        note.judge = JudgeStatus::Judged;
                        judgements.push((Judgement::Miss, line_id, nid, None));
                        continue;
                    }
                }

                let delta = (note.time - t) / spd;
                match note.kind {
                    NoteKind::Click | NoteKind::Hold { .. } => {
                        if matches!(note.judge, JudgeStatus::NotJudged) && delta <= -good_range {
                            note.judge = JudgeStatus::Judged;
                            judgements.push((Judgement::Miss, line_id, nid, None));
                        }
                    }
                    NoteKind::Drag => {
                        if matches!(note.judge, JudgeStatus::NotJudged) {
                            if delta <= -good_range {
                                note.judge = JudgeStatus::Judged;
                                judgements.push((Judgement::Miss, line_id, nid, None));
                            } else if delta.abs() <= DRAG_ARM_RANGE {
                                let x = &mut note.object.translation.0;
                                x.set_time(t);
                                let nx = x.now();
                                let hit = self.key_down_count > 0
                                    || line_pos.iter().any(|fp| {
                                        fp.is_some_and(|p| ((p.x - nx).abs() as f64) * k_scale < DRAG_FLICK_HALF_NDC * note.judge_area as f64)
                                    });
                                if hit {
                                    note.judge = JudgeStatus::PreJudge;
                                }
                            }
                        }
                        if matches!(note.judge, JudgeStatus::PreJudge) && delta < SETTLE_LEAD {
                            note.judge = JudgeStatus::Judged;
                            judgements.push((Judgement::Perfect, line_id, nid, Some(0.0)));
                        }
                    }
                    NoteKind::Flick => {
                        if matches!(note.judge, JudgeStatus::NotJudged) && delta <= -flick_range {
                            note.judge = JudgeStatus::Judged;
                            judgements.push((Judgement::Miss, line_id, nid, None));
                        } else if matches!(note.judge, JudgeStatus::PreJudge) && delta < SETTLE_LEAD {
                            note.judge = JudgeStatus::Judged;
                            judgements.push((Judgement::Perfect, line_id, nid, Some(0.0)));
                        }
                    }
                }
            }
        }

        // 3. Commit judgements, emit FX, play hitsounds, push BadNotes
        for (judgement, line_id, id, diff) in judgements {
            let line = &mut chart.lines[line_id];
            let note = &mut line.notes[id as usize];
            line.object.set_time(t);
            note.object.set_time(t);
            let jt = if let Some(d) = diff {
                note.time + d * spd
            } else {
                t
            };
            self.commit(jt, judgement, line_id as _, id, diff.unwrap_or(0.0));
            let line = &chart.lines[line_id];
            let note = &line.notes[id as usize];
            if match judgement {
                Judgement::Perfect => {
                    res.with_model(line.now_transform(res, &chart.lines) * note.object.now(res), |res| {
                        res.emit_at_origin(note.rotation(line), note.fx_color.unwrap_or_else(|| res.res_pack.info.fx_perfect()));
                    });
                    !matches!(note.kind, NoteKind::Hold { .. })
                }
                Judgement::Good => {
                    res.with_model(line.now_transform(res, &chart.lines) * note.object.now(res), |res| {
                        res.emit_at_origin(note.rotation(line), note.fx_color.unwrap_or_else(|| res.res_pack.info.fx_good()));
                    });
                    !matches!(note.kind, NoteKind::Hold { .. })
                }
                Judgement::Bad => {
                    if !matches!(note.kind, NoteKind::Hold { .. }) {
                        bad_notes.push(BadNote {
                            time: t,
                            kind: note.kind.clone(),
                            matrix: {
                                let mut mat = line.now_transform(res, &chart.lines);
                                if !note.above {
                                    mat.append_nonuniform_scaling_mut(&Vector::new(1., -1.));
                                }
                                let incline_sin = line.incline.now_opt().map(|it| it.to_radians().sin()).unwrap_or_default();
                                mat *= note.now_transform(
                                    res,
                                    &line.ctrl_obj.borrow_mut(),
                                    ((note.height - line.height.now() as f64) / res.aspect_ratio as f64 * note.speed) as f32,
                                    incline_sin,
                                );
                                mat
                            },
                        });
                    }
                    false
                }
                Judgement::Miss => false,
            } {
                note.hitsound.play(res);
            }
        }
        for (line, (idx, st)) in chart.lines.iter().zip(self.notes.iter_mut()) {
            while idx.get(*st).is_some_and(|id| matches!(line.notes[*id as usize].judge, JudgeStatus::Judged)) {
                *st += 1;
            }
        }
        self.last_time = t / spd;
    }

    fn auto_play_update(&mut self, res: &mut Resource, chart: &mut Chart) {
        let t = res.time;
        let spd = res.config.speed as f64;
        let mut judgements = Vec::new();
        for (line_id, (line, (idx, st))) in chart.lines.iter_mut().zip(self.notes.iter_mut()).enumerate() {
            for id in &idx[*st..] {
                let note = &mut line.notes[*id as usize];
                if let JudgeStatus::Hold(..) = note.judge {
                    if let NoteKind::Hold { end_time, .. } = note.kind {
                        if t >= end_time {
                            note.judge = JudgeStatus::Judged;
                            judgements.push((line_id, *id));
                            continue;
                        }
                    }
                }
                if !matches!(note.judge, JudgeStatus::NotJudged) {
                    continue;
                }
                if note.time > t {
                    break;
                }
                note.judge = if matches!(note.kind, NoteKind::Hold { .. }) {
                    note.hitsound.play(res);
                    self.judgements.borrow_mut().push((t, line_id as _, *id, Err(true)));
                    JudgeStatus::Hold(true, t, (t - note.time) / spd, false, f64::INFINITY)
                } else {
                    judgements.push((line_id, *id));
                    JudgeStatus::Judged
                };
            }
            while idx
                .get(*st)
                .is_some_and(|id| matches!(line.notes[*id as usize].judge, JudgeStatus::Judged))
            {
                *st += 1;
            }
        }
        for (line_id, id) in judgements.into_iter() {
            self.commit(t, Judgement::Perfect, line_id as _, id, 0.);
            let (note_transform, note_hitsound) = {
                let line = &mut chart.lines[line_id];
                let note = &mut line.notes[id as usize];
                let nt = if matches!(note.kind, NoteKind::Hold { .. }) { t } else { note.time };
                line.object.set_time(nt);
                note.object.set_time(nt);
                (note.object.now(res), note.hitsound.clone())
            };
            let line = &chart.lines[line_id];
            let note = &line.notes[id as usize];
            res.with_model(line.now_transform(res, &chart.lines) * note_transform, |res| {
                res.emit_at_origin(note.rotation(line), note.fx_color.unwrap_or_else(|| res.res_pack.info.fx_perfect()))
            });
            if !matches!(note.kind, NoteKind::Hold { .. }) {
                note_hitsound.play(res);
            }
        }
    }

    pub fn record_timed_diff(&mut self, diff: f64) {
        self.inner.record_timed_diff(diff);
    }

    #[inline]
    pub fn result(&self) -> PlayResult {
        self.inner.result()
    }

    #[inline]
    pub fn combo(&self) -> u32 {
        self.inner.combo()
    }

    #[inline]
    pub fn counts(&self) -> [u32; 4] {
        self.inner.counts()
    }
}

struct Handler {
    status: TouchStatus,
    wheel: (f32, f32),
}
impl Handler {
    fn finalize(&mut self) {
        if is_mouse_button_down(MouseButton::Left) {
            self.status.touches.push(Touch {
                id: button_to_id(MouseButton::Left),
                phase: TouchPhase::Moved,
                position: mouse_position().into(),
                time: f64::NEG_INFINITY,
            });
        }
    }
}

fn button_to_id(button: MouseButton) -> u64 {
    u64::MAX
        - match button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
            MouseButton::Unknown => 3,
        }
}

impl EventHandler for Handler {
    fn update(&mut self, _: &mut miniquad::Context) {}
    fn draw(&mut self, _: &mut miniquad::Context) {}
    fn touch_event(&mut self, _: &mut miniquad::Context, phase: miniquad::TouchPhase, id: u64, x: f32, y: f32, time: f64) {
        self.status.touches.push(Touch {
            id,
            phase: phase.into(),
            position: vec2(x, y),
            time,
        });
    }

    fn mouse_wheel_event(&mut self, _ctx: &mut miniquad::Context, x: f32, y: f32) {
        self.wheel.0 += x;
        self.wheel.1 += y;
    }

    fn mouse_button_down_event(&mut self, _ctx: &mut miniquad::Context, button: MouseButton, x: f32, y: f32) {
        self.status.touches.push(Touch {
            id: button_to_id(button),
            phase: TouchPhase::Started,
            position: vec2(x, y),
            time: f64::NEG_INFINITY,
        });
    }

    fn mouse_button_up_event(&mut self, _ctx: &mut miniquad::Context, button: MouseButton, x: f32, y: f32) {
        self.status.touches.push(Touch {
            id: button_to_id(button),
            phase: TouchPhase::Ended,
            position: vec2(x, y),
            time: f64::NEG_INFINITY,
        });
    }

    fn key_down_event(&mut self, _ctx: &mut miniquad::Context, _keycode: KeyCode, _keymods: miniquad::KeyMods, repeat: bool) {
        if !repeat {
            self.status.key_delta += 1;
            self.status.keys_down += 1;
        }
    }

    fn key_up_event(&mut self, _ctx: &mut miniquad::Context, _keycode: KeyCode, _keymods: miniquad::KeyMods) {
        self.status.key_delta -= 1;
    }
}

#[derive(Default)]
pub struct PlayResult {
    pub score: u32,
    pub accuracy: f64,
    pub max_combo: u32,
    pub num_of_notes: u32,
    pub counts: [u32; 4],
    pub early: u32,
    pub late: u32,
    pub std: f32,
    pub early_kind: [u32; 4],
    pub late_kind: [u32; 4],
}

pub fn icon_index(score: u32, full_combo: bool) -> usize {
    match (score, full_combo) {
        (x, _) if x < 700000 => 0,
        (x, _) if x < 820000 => 1,
        (x, _) if x < 880000 => 2,
        (x, _) if x < 920000 => 3,
        (x, _) if x < 960000 => 4,
        (1000000, _) => 7,
        (_, false) => 5,
        (_, true) => 6,
    }
}
