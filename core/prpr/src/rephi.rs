use crate::{
    config::{Config, Mods},
    core::{BadNote, NoteKind, Vector},
    ext::{poll_future, semi_white, LocalTask},
    fs,
    info::ChartInfo,
    judge::{JudgeStatus, Judgement},
    mirror::{decode_fast_frame, GameSyncEvent, MirrorJudgeEvent},
    scene::{show_error, GameMode, GameScene, LoadingScene, NextScene, Scene},
    time::TimeManager,
    ui::{RectButton, Ui},
};
use anyhow::{anyhow, Context, Result};
#[cfg(not(target_arch = "wasm32"))]
use chrono::Local;
use macroquad::prelude::*;
use once_cell::sync::OnceCell;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Instant,
};
use walkdir::WalkDir;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

#[derive(Clone, Serialize, Deserialize)]
pub struct RephiManifest {
    pub version: u32,
    pub chart_hash: String,
    pub chart_name: String,
    pub recorded_at: String,
    pub info: ChartInfo,
    pub config: Config,
}

#[derive(Clone, Copy, Debug)]
pub struct OfflineHudFlags {
    pub show_pause: bool,
    pub show_score: bool,
    pub show_combo: bool,
    pub show_acc: bool,
    pub show_name: bool,
    pub show_level: bool,
    pub show_progress_bar: bool,
}

impl Default for OfflineHudFlags {
    fn default() -> Self {
        Self {
            show_pause: true,
            show_score: true,
            show_combo: true,
            show_acc: true,
            show_name: true,
            show_level: true,
            show_progress_bar: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    H265,
    Av1,
}

impl Default for VideoCodec {
    fn default() -> Self {
        Self::H265
    }
}

#[derive(Clone, Debug)]
pub struct OfflineRenderConfig {
    pub rephi_path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub output_path: PathBuf,
    pub show_touches: bool,
    pub skip_pause: bool,
    pub no_shader: bool,
    pub disable_ap_fc: bool,
    pub flip_x: bool,
    pub fade_out: bool,
    pub fade_in: bool,
    pub nightcore: bool,
    pub rainbow: bool,
    pub hud: OfflineHudFlags,
    pub codec: VideoCodec,
    pub exit_on_finish: bool,
}

static OFFLINE_RENDER_CFG: OnceCell<Mutex<Option<OfflineRenderConfig>>> = OnceCell::new();
static OFFLINE_HUD_ACTIVE: OnceCell<Mutex<Option<OfflineHudFlags>>> = OnceCell::new();
static OFFLINE_RENDERING: AtomicBool = AtomicBool::new(false);
static IN_OFFLINE_SETUP: AtomicBool = AtomicBool::new(false);

pub fn is_offline_rendering() -> bool {
    OFFLINE_RENDERING.load(Ordering::Relaxed)
}

pub fn is_offline_ui_active() -> bool {
    is_offline_rendering() || IN_OFFLINE_SETUP.load(Ordering::Relaxed)
}

pub fn offline_hud_flags() -> Option<OfflineHudFlags> {
    OFFLINE_HUD_ACTIVE
        .get()
        .and_then(|c| c.lock().ok().and_then(|g| *g))
}

fn set_offline_hud_flags(flags: Option<OfflineHudFlags>) {
    let cell = OFFLINE_HUD_ACTIVE.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = cell.lock() {
        *g = flags;
    }
}

pub fn set_offline_render_config(cfg: OfflineRenderConfig) {
    let cell = OFFLINE_RENDER_CFG.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = cell.lock() {
        *g = Some(cfg);
    }
}

pub fn take_offline_render_config() -> Option<OfflineRenderConfig> {
    OFFLINE_RENDER_CFG
        .get()
        .and_then(|c| c.lock().ok().and_then(|mut g| g.take()))
}

fn replays_dir_path() -> PathBuf {
    #[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos", target_arch = "wasm32")))]
    {
        crate::embedded_assets::desktop_app_dir("server").join("replays")
    }
    #[cfg(any(target_os = "android", target_os = "ios", target_env = "ohos", target_arch = "wasm32"))]
    {
        PathBuf::from("replays")
    }
}

pub fn save_rephi(
    chart_dir: &Path,
    chart_hash: &str,
    info: &ChartInfo,
    config: &Config,
    raw_frames: &[Vec<u8>],
) -> Result<PathBuf> {
    let replays_dir = replays_dir_path();
    std::fs::create_dir_all(&replays_dir)?;
    #[cfg(not(target_arch = "wasm32"))]
    let ts = Local::now().format("%Y%m%d_%H%M%S").to_string();
    #[cfg(target_arch = "wasm32")]
    let ts = "wasm".to_string();
    let safe_name: String = info
        .name
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .take(40)
        .collect();
    let out_path = replays_dir.join(format!("{ts}_{safe_name}.rephi"));
    let file = File::create(&out_path)?;
    let mut zip = ZipWriter::new(file);
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);

    let manifest = RephiManifest {
        version: 1,
        chart_hash: chart_hash.to_string(),
        chart_name: info.name.clone(),
        #[cfg(not(target_arch = "wasm32"))]
        recorded_at: Local::now().to_rfc3339(),
        #[cfg(target_arch = "wasm32")]
        recorded_at: String::new(),
        info: info.clone(),
        config: config.clone(),
    };
    zip.start_file("manifest.json", stored)?;
    zip.write_all(&serde_json::to_vec_pretty(&manifest)?)?;

    zip.start_file("replay.bin", stored)?;
    for frame in raw_frames {
        let len = frame.len() as u32;
        zip.write_all(&len.to_le_bytes())?;
        zip.write_all(frame)?;
    }

    if chart_dir.exists() {
        for entry in WalkDir::new(chart_dir).follow_links(true) {
            let entry = entry?;
            if !entry.file_type().is_file() {
                continue;
            }
            let rel = entry
                .path()
                .strip_prefix(chart_dir)?
                .to_string_lossy()
                .replace('\\', "/");
            if rel == ".complete" {
                continue;
            }
            zip.start_file(format!("chart/{rel}"), stored)?;
            let data = std::fs::read(entry.path())?;
            zip.write_all(&data)?;
        }
    }

    zip.finish()?;
    Ok(out_path)
}

fn load_rephi(path: &Path) -> Result<(RephiManifest, Vec<GameSyncEvent>, PathBuf)> {
    let file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut zip = ZipArchive::new(file)?;

    let manifest: RephiManifest = {
        let mut f = zip.by_name("manifest.json").context("missing manifest.json in .rephi")?;
        let mut s = String::new();
        f.read_to_string(&mut s)?;
        serde_json::from_str(&s)?
    };

    let mut events = Vec::new();
    {
        let mut f = zip.by_name("replay.bin").context("missing replay.bin in .rephi")?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        let mut off = 0usize;
        while off + 4 <= buf.len() {
            let len = u32::from_le_bytes(buf[off..off + 4].try_into().unwrap()) as usize;
            off += 4;
            if off + len > buf.len() {
                break;
            }
            if let Some(ev) = decode_fast_frame(&buf[off..off + len]) {
                events.push(ev);
            }
            off += len;
        }
    }

    let work_dir = crate::embedded_assets::desktop_app_dir("server")
        .join("cache")
        .join("rephi_work")
        .join(&manifest.chart_hash);
    let _ = std::fs::remove_dir_all(&work_dir);
    std::fs::create_dir_all(&work_dir)?;

    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let name = entry.name().to_string();
        if let Some(rel) = name.strip_prefix("chart/") {
            if rel.is_empty() || rel.ends_with('/') {
                continue;
            }
            let out = work_dir.join(rel);
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut dst = File::create(&out)?;
            std::io::copy(&mut entry, &mut dst)?;
        }
    }

    Ok((manifest, events, work_dir))
}

pub struct OfflineRenderScene {
    cfg: OfflineRenderConfig,
    manifest: Option<RephiManifest>,
    work_dir: Option<PathBuf>,
    events: Vec<GameSyncEvent>,
    event_cursor: usize,
    load_task: LocalTask<Result<GameScene>>,
    game_scene: Option<GameScene>,
    sim_time: Arc<Mutex<f64>>,
    sim_tm: TimeManager,
    render_target: Option<RenderTarget>,
    render_size: (u32, u32),
    flip_target: Option<RenderTarget>,
    ffmpeg_tx: Option<SyncSender<Vec<u8>>>,
    ffmpeg_thread: Option<JoinHandle<()>>,
    encoder_name: String,
    frame_idx: u64,
    total_frames: u64,
    play_time: f64,
    pause_hold_remaining: u64,
    render_started_at: Option<Instant>,
    last_log_at: Instant,
    finished: bool,
    status_text: String,
    btn_back: RectButton,
    btn_abort: RectButton,
    pop_requested: bool,
}

impl Drop for OfflineRenderScene {
    fn drop(&mut self) {
        OFFLINE_RENDERING.store(false, Ordering::Relaxed);
        set_offline_hud_flags(None);
        self.finish_ffmpeg();
    }
}

fn write_wav_stereo_16(path: &Path, frames: &[sasa::Frame], sample_rate: u32) -> Result<()> {
    let num_samples = frames.len() * 2;
    let data_bytes = (num_samples * 2) as u32;
    let riff_size = 36 + data_bytes;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&2u16.to_le_bytes()); // stereo
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    buf.extend_from_slice(&4u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for f in frames {
        let l = (f.0.clamp(-1.0, 1.0) * 32767.0) as i16;
        let r = (f.1.clamp(-1.0, 1.0) * 32767.0) as i16;
        buf.extend_from_slice(&l.to_le_bytes());
        buf.extend_from_slice(&r.to_le_bytes());
    }
    std::fs::write(path, &buf)?;
    Ok(())
}

fn load_sfx_resampled(asset_name: &str, target_sr: u32) -> Option<Vec<sasa::Frame>> {
    let bytes = crate::embedded_assets::read_asset(asset_name)?;
    let (frames, sr) = sasa::AudioClip::decode(bytes).ok()?;
    if frames.is_empty() {
        return None;
    }
    if sr == target_sr {
        return Some(frames);
    }
    let ratio = sr as f64 / target_sr as f64;
    let out_len = ((frames.len() as f64) / ratio).ceil() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src = i as f64 * ratio;
        let idx = src as usize;
        if idx + 1 < frames.len() {
            let frac = (src - idx as f64) as f32;
            out.push(frames[idx].interpolate(&frames[idx + 1], frac));
        } else if idx < frames.len() {
            out.push(frames[idx]);
        }
    }
    Some(out)
}

fn mix_offline_audio(
    work_dir: &Path,
    music_path: &Path,
    gs: &GameScene,
    events: &[GameSyncEvent],
) -> Result<(PathBuf, u32)> {
    let bytes = std::fs::read(music_path)?;
    let (mut mix, sr) = sasa::AudioClip::decode(bytes)?;
    let sfx_click = load_sfx_resampled("click.ogg", sr);
    let sfx_drag = load_sfx_resampled("drag.ogg", sr);
    let sfx_flick = load_sfx_resampled("flick.ogg", sr);
    let chart_offset = gs.chart.offset as f64;

    let sfx_gain = 0.72f32;
    let mut overlay = |at_sec: f64, sfx: &Option<Vec<sasa::Frame>>| {
        let Some(clip) = sfx.as_ref() else {
            return;
        };
        let music_sec = at_sec + chart_offset;
        if music_sec < 0.0 {
            return;
        }
        let start = (music_sec * sr as f64).round() as usize;
        let needed = start + clip.len();
        if needed > mix.len() {
            mix.resize(needed, sasa::Frame(0.0, 0.0));
        }
        for (i, &sf) in clip.iter().enumerate() {
            mix[start + i].0 += sf.0 * sfx_gain;
            mix[start + i].1 += sf.1 * sfx_gain;
        }
    };

    for ev in events {
        if let GameSyncEvent::Frame { judgements, .. } = ev {
            for j in judgements {
                match *j {
                    MirrorJudgeEvent::HoldStart { time, .. } => {
                        overlay(time, &sfx_click);
                    }
                    MirrorJudgeEvent::Judged {
                        time,
                        line_id,
                        note_id,
                        kind,
                        ..
                    } => {
                        if kind <= 1 {
                            let sfx = gs
                                .chart
                                .lines
                                .get(line_id as usize)
                                .and_then(|l| l.notes.get(note_id as usize))
                                .map(|n| match n.kind {
                                    NoteKind::Drag => &sfx_drag,
                                    NoteKind::Flick => &sfx_flick,
                                    _ => &sfx_click,
                                })
                                .unwrap_or(&sfx_click);
                            overlay(time, sfx);
                        }
                    }
                }
            }
        }
    }

    let out_wav = work_dir.join("mixed_audio.wav");
    write_wav_stereo_16(&out_wav, &mix, sr)?;
    Ok((out_wav, sr))
}

fn has_ffmpeg_encoder(ffmpeg_bin: &Path, name: &str) -> bool {
    Command::new(ffmpeg_bin)
        .args(["-hide_banner", "-encoders"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains(name))
        .unwrap_or(false)
}

impl OfflineRenderScene {
    pub fn new(cfg: OfflineRenderConfig) -> Self {
        let sim_time = Arc::new(Mutex::new(0.0f64));
        let st_clone = Arc::clone(&sim_time);
        let sim_tm = TimeManager::manual(Box::new(move || *st_clone.lock().unwrap()));

        let mut scene = Self {
            cfg: cfg.clone(),
            manifest: None,
            work_dir: None,
            events: Vec::new(),
            event_cursor: 0,
            load_task: None,
            game_scene: None,
            sim_time,
            sim_tm,
            render_target: None,
            render_size: (cfg.width, cfg.height),
            flip_target: None,
            ffmpeg_tx: None,
            ffmpeg_thread: None,
            encoder_name: String::new(),
            frame_idx: 0,
            total_frames: 1,
            play_time: 0.0,
            pause_hold_remaining: 0,
            render_started_at: None,
            last_log_at: Instant::now(),
            finished: false,
            status_text: format!("正在解包回放文件: {}", cfg.rephi_path.display()),
            btn_back: RectButton::new(),
            btn_abort: RectButton::new(),
            pop_requested: false,
        };
        OFFLINE_RENDERING.store(true, Ordering::Relaxed);
        set_offline_hud_flags(Some(cfg.hud));

        match load_rephi(&cfg.rephi_path) {
            Ok((manifest, events, work_dir)) => {
                let max_t = events
                    .iter()
                    .filter_map(|e| match e {
                        GameSyncEvent::Frame { res_time, .. } => Some(*res_time),
                        _ => None,
                    })
                    .fold(0.0f64, f64::max);
                let paused_frames_extra = if cfg.skip_pause {
                    0u64
                } else {
                    let paused_ev_count = events
                        .iter()
                        .filter(|e| matches!(e, GameSyncEvent::Frame { paused: true, .. }))
                        .count() as u64;
                    (paused_ev_count * cfg.fps as u64) / 60
                };
                scene.total_frames = ((max_t + 2.0) * cfg.fps as f64).ceil().max(1.0) as u64
                    + paused_frames_extra;
                let mut render_config = manifest.config.clone();
                render_config.interactive = false;
                render_config.volume_music = 0.0;
                render_config.volume_sfx = 0.0;
                render_config.res_pack_path = None;
                render_config.offset = 0.0;
                if cfg.no_shader {
                    render_config.mods.insert(Mods::NO_SHADER);
                    render_config.disable_effect = true;
                }
                if cfg.disable_ap_fc {
                    render_config.ap_fc_indicator = false;
                }
                if cfg.flip_x {
                    render_config.mods.insert(Mods::FLIP_X);
                }
                if cfg.fade_out {
                    render_config.mods.remove(Mods::FADE_IN);
                    render_config.mods.insert(Mods::FADE_OUT);
                }
                if cfg.fade_in {
                    render_config.mods.remove(Mods::FADE_OUT);
                    render_config.mods.insert(Mods::FADE_IN);
                }
                if cfg.nightcore {
                    render_config.mods.insert(Mods::NIGHTCORE);
                }
                if cfg.rainbow {
                    render_config.mods.insert(Mods::RAINBOW);
                }
                let info = manifest.info.clone();
                let dir_clone = work_dir.clone();
                scene.manifest = Some(manifest);
                scene.events = events;
                scene.work_dir = Some(work_dir);
                scene.status_text = "正在加载谱面资源...".to_string();
                scene.load_task = Some(Box::pin(async move {
                    let fs = fs::fs_from_file(&dir_clone)?;
                    let loading = LoadingScene::new(
                        GameMode::View,
                        info,
                        render_config,
                        fs,
                        None,
                        None,
                        None,
                        None,
                        None,
                    )
                    .await?;
                    loading.load_task.unwrap().await
                }));
            }
            Err(err) => {
                scene.status_text = format!("加载 .rephi 失败: {err}");
                scene.finished = true;
                show_error(err);
            }
        }
        scene
    }

    fn finish_ffmpeg(&mut self) {
        self.ffmpeg_tx.take();
        if let Some(handle) = self.ffmpeg_thread.take() {
            let _ = handle.join();
        }
    }

    fn spawn_ffmpeg(&mut self, mixed_wav: Option<(&Path, u32)>) -> Result<()> {
        let manifest = self.manifest.as_ref().ok_or_else(|| anyhow!("no manifest"))?;
        let work_dir = self.work_dir.as_ref().ok_or_else(|| anyhow!("no work_dir"))?;
        let music_path = work_dir.join(&manifest.info.music);
        let audio_input = mixed_wav
            .filter(|(p, _)| p.exists())
            .map(|(p, sr)| (p.to_path_buf(), Some(sr)))
            .or_else(|| music_path.exists().then_some((music_path, None)));
        let size_arg = format!("{}x{}", self.cfg.width, self.cfg.height);
        let fps_arg = self.cfg.fps.to_string();

        let ffmpeg_bin = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("ffmpeg.exe")))
            .filter(|p| p.exists())
            .unwrap_or_else(|| PathBuf::from("ffmpeg"));

        let mut cmd = Command::new(&ffmpeg_bin);
        cmd.args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "warning",
            "-nostats",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            &size_arg,
            "-r",
            &fps_arg,
            "-i",
            "-",
        ]);
        if let Some((audio_p, _)) = &audio_input {
            cmd.args(["-i", &audio_p.to_string_lossy()]);
            cmd.args(["-map", "0:v:0", "-map", "1:a:0"]);
        }
        match self.cfg.codec {
            VideoCodec::Av1 => {
                if has_ffmpeg_encoder(&ffmpeg_bin, "av1_nvenc") {
                    self.encoder_name = "AV1 NVENC".to_string();
                    cmd.args([
                        "-c:v",
                        "av1_nvenc",
                        "-preset",
                        "p4",
                        "-rc",
                        "vbr",
                        "-cq",
                        "22",
                        "-b:v",
                        "0",
                        "-pix_fmt",
                        "yuv420p",
                    ]);
                } else if has_ffmpeg_encoder(&ffmpeg_bin, "libsvtav1") {
                    self.encoder_name = "AV1 SVT".to_string();
                    cmd.args([
                        "-c:v",
                        "libsvtav1",
                        "-preset",
                        "8",
                        "-crf",
                        "24",
                        "-pix_fmt",
                        "yuv420p",
                    ]);
                } else {
                    self.encoder_name = "H.265 Fallback".to_string();
                    cmd.args(["-c:v", "libx265", "-preset", "fast", "-crf", "18", "-pix_fmt", "yuv420p", "-tag:v", "hvc1"]);
                }
            }
            VideoCodec::H265 => {
                if has_ffmpeg_encoder(&ffmpeg_bin, "hevc_nvenc") {
                    self.encoder_name = "H.265 NVENC".to_string();
                    cmd.args([
                        "-c:v",
                        "hevc_nvenc",
                        "-preset",
                        "p2",
                        "-rc",
                        "vbr",
                        "-cq",
                        "18",
                        "-b:v",
                        "0",
                        "-pix_fmt",
                        "yuv420p",
                        "-tag:v",
                        "hvc1",
                    ]);
                } else {
                    self.encoder_name = "H.265 CPU".to_string();
                    cmd.args([
                        "-c:v",
                        "libx265",
                        "-pix_fmt",
                        "yuv420p",
                        "-crf",
                        "18",
                        "-preset",
                        "veryfast",
                        "-tag:v",
                        "hvc1",
                    ]);
                }
            }
        }
        if let Some((_, sr_opt)) = &audio_input {
            cmd.args(["-c:a", "aac", "-b:a", "320k"]);
            if let Some(sr) = sr_opt {
                cmd.args(["-ar", &sr.to_string()]);
            }
        }
        cmd.args([
            "-shortest",
            &self.cfg.output_path.to_string_lossy(),
        ]);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        let mut child: Child = cmd
            .spawn()
            .context("无法启动 ffmpeg，请确认 ffmpeg 已加入系统 PATH")?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("failed to open ffmpeg stdin"))?;

        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(16);
        let handle = thread::Builder::new()
            .name("phira-ffmpeg-writer".to_string())
            .spawn(move || {
                while let Ok(bytes) = rx.recv() {
                    if stdin.write_all(&bytes).is_err() {
                        break;
                    }
                }
                drop(stdin);
                let _ = child.wait();
            })?;
        self.ffmpeg_tx = Some(tx);
        self.ffmpeg_thread = Some(handle);
        self.render_started_at = Some(Instant::now());
        self.last_log_at = Instant::now();
        Ok(())
    }
}

fn apply_offline_judgement(scene: &mut GameScene, jev: &MirrorJudgeEvent) {
    match *jev {
        MirrorJudgeEvent::HoldStart {
            time: jt,
            line_id,
            note_id,
            perfect,
        } => {
            if let Some(line) = scene.chart.lines.get_mut(line_id as usize) {
                if let Some(note) = line.notes.get_mut(note_id as usize) {
                    note.judge = JudgeStatus::Hold(perfect, jt, 0.0, false, f64::INFINITY);
                }
            }
        }
        MirrorJudgeEvent::Judged {
            time: jt,
            line_id,
            note_id,
            kind,
            diff,
        } => {
            let tj = MirrorJudgeEvent::to_judgement(kind);
            if (line_id as usize) < scene.chart.lines.len()
                && (note_id as usize) < scene.chart.lines[line_id as usize].notes.len()
            {
                {
                    let line = &mut scene.chart.lines[line_id as usize];
                    line.object.set_time(jt);
                    let note = &mut line.notes[note_id as usize];
                    note.object.set_time(jt);
                    note.judge = JudgeStatus::Judged;
                }
                let line = &scene.chart.lines[line_id as usize];
                let note = &line.notes[note_id as usize];
                let is_hold = matches!(note.kind, NoteKind::Hold { .. });
                let line_tr = line.now_transform(&scene.res, &scene.chart.lines);
                scene.judge.commit(jt, tj, line_id, note_id, diff);
                match tj {
                    Judgement::Perfect => {
                        let rot = note.rotation(line);
                        let color = note
                            .fx_color
                            .unwrap_or_else(|| scene.res.res_pack.info.fx_perfect());
                        let model = line_tr * note.object.now(&scene.res);
                        scene.res.with_model(model, |res| res.emit_at_origin(rot, color));
                    }
                    Judgement::Good => {
                        let rot = note.rotation(line);
                        let color = note
                            .fx_color
                            .unwrap_or_else(|| scene.res.res_pack.info.fx_good());
                        let model = line_tr * note.object.now(&scene.res);
                        scene.res.with_model(model, |res| res.emit_at_origin(rot, color));
                    }
                    Judgement::Bad => {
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
                                &scene.res,
                                &line.ctrl_obj.borrow_mut(),
                                ((note.height - line.height.now() as f64)
                                    / scene.res.aspect_ratio as f64
                                    * note.speed)
                                    as f32,
                                incline_sin,
                            );
                            scene.bad_notes.push(BadNote {
                                time: jt,
                                kind: note.kind.clone(),
                                matrix: mat,
                            });
                        }
                    }
                    Judgement::Miss => {}
                }
            }
        }
    }
}

impl Scene for OfflineRenderScene {
    fn touch(&mut self, _tm: &mut TimeManager, touch: &Touch) -> Result<bool> {
        if self.finished && self.btn_back.touch(touch) {
            self.pop_requested = true;
            return Ok(true);
        }
        if !self.finished && self.btn_abort.touch(touch) {
            self.finished = true;
            self.finish_ffmpeg();
            OFFLINE_RENDERING.store(false, Ordering::Relaxed);
            set_offline_hud_flags(None);
            self.status_text = "离线渲染已手动中断".to_string();
            self.pop_requested = true;
            return Ok(true);
        }
        Ok(true)
    }

    fn update(&mut self, _tm: &mut TimeManager) -> Result<()> {
        if !self.finished && is_key_pressed(KeyCode::Escape) {
            self.finished = true;
            self.finish_ffmpeg();
            OFFLINE_RENDERING.store(false, Ordering::Relaxed);
            set_offline_hud_flags(None);
            self.pop_requested = true;
            return Ok(());
        }
        if let Some(task) = &mut self.load_task {
            if let Some(res) = poll_future(task.as_mut()) {
                self.load_task = None;
                match res {
                    Ok(mut gs) => {
                        // Default 2x supersampling (capped at 8K to prevent GPU OOM)
                        let ss_w = self.cfg.width.saturating_mul(2).min(7680);
                        let ss_h = self.cfg.height.saturating_mul(2).min(4320);
                        let rt = render_target(ss_w, ss_h);
                        rt.texture.set_filter(FilterMode::Linear);
                        let flip_rt = render_target(self.cfg.width, self.cfg.height);
                        flip_rt.texture.set_filter(FilterMode::Linear);
                        gs.enter(&mut self.sim_tm, Some(rt.clone()))?;
                        // Never block mouse clicks on OfflineRenderScene's Abort / Back buttons!
                        crate::mirror::set_in_game_scene(false);
                        gs.force_playing_for_offline();
                        let mixed_wav = self
                            .manifest
                            .as_ref()
                            .zip(self.work_dir.as_ref())
                            .and_then(|(m, wd)| {
                                let mp = wd.join(&m.info.music);
                                if mp.exists() {
                                    mix_offline_audio(wd, &mp, &gs, &self.events).ok()
                                } else {
                                    None
                                }
                            });
                        self.render_target = Some(rt);
                        self.render_size = (ss_w, ss_h);
                        self.flip_target = Some(flip_rt);
                        self.game_scene = Some(gs);
                        let wav_ref = mixed_wav.as_ref().map(|(p, sr)| (p.as_path(), *sr));
                        if let Err(err) = self.spawn_ffmpeg(wav_ref) {
                            self.status_text = format!("启动 ffmpeg 失败: {err}");
                            self.finished = true;
                            OFFLINE_RENDERING.store(false, Ordering::Relaxed);
                            set_offline_hud_flags(None);
                            show_error(err);
                            return Ok(());
                        }
                        self.status_text = format!(
                            "离线渲染中 ({}x{} 2xSSAA @ {}fps | {})...",
                            self.cfg.width, self.cfg.height, self.cfg.fps, self.encoder_name
                        );
                    }
                    Err(err) => {
                        self.status_text = format!("谱面加载失败: {err}");
                        self.finished = true;
                        show_error(err);
                    }
                }
            }
        }
        Ok(())
    }

    fn render(&mut self, _tm: &mut TimeManager, ui: &mut Ui) -> Result<()> {
        if !self.finished {
            let batch_start = Instant::now();
            let mut batch_count = 0u32;
            while !self.finished && batch_count < 16 && batch_start.elapsed().as_millis() < 100 {
                let (Some(gs), Some(rt), Some(flip_rt)) = (
                    self.game_scene.as_mut(),
                    self.render_target.as_ref(),
                    self.flip_target.as_ref(),
                ) else {
                    break;
                };
                let dt = 1.0 / self.cfg.fps as f64;
                if self.pause_hold_remaining > 0 {
                    self.pause_hold_remaining -= 1;
                } else {
                    self.play_time += dt;
                }
                let cur_t = self.play_time;
                // sim_tm = music_time (cur_t), so gs.res.time = (cur_t - chart.offset).max(0.0)
                // matching BOTH raw music track AND recorded judgement/touch res_time!
                *self.sim_time.lock().unwrap() = cur_t;
                self.sim_tm.seek_to(cur_t);
                let chart_t = (cur_t - gs.chart.offset as f64).max(0.0);

                // Apply recorded judgements and touches aligned to exact chart time
                while self.event_cursor < self.events.len() {
                    let ev = &self.events[self.event_cursor];
                    if let GameSyncEvent::Frame {
                        res_time,
                        paused,
                        touches,
                        judgements,
                        ..
                    } = ev
                    {
                        if *res_time > chart_t {
                            break;
                        }
                        if *paused && !self.cfg.skip_pause {
                            self.pause_hold_remaining += (self.cfg.fps as u64 / 60).max(1);
                        }
                        if self.cfg.show_touches {
                            gs.touch_points = touches.clone();
                        }
                        for j in judgements {
                            apply_offline_judgement(gs, j);
                        }
                    }
                    self.event_cursor += 1;
                }

                gs.update(&mut self.sim_tm)?;
                if chart_t < gs.res.track_length {
                    gs.res.alpha = 1.0;
                }
                let mut rt_ui = Ui::new(
                    ui.text_painter,
                    Some((0, 0, self.render_size.0 as i32, self.render_size.1 as i32)),
                );
                gs.render(&mut self.sim_tm, &mut rt_ui)?;
                // CRITICAL: Flush quad_gl batch so HUD (pause/score/combo/acc/name/level/bar) is committed to rt!
                {
                    let mut gl = unsafe { get_internal_gl() };
                    gl.flush();
                }

                // GPU vertical flip (rt -> flip_rt) so ffmpeg does NOT need slow CPU -vf vflip!
                set_camera(&Camera2D {
                    zoom: vec2(2.0 / self.cfg.width as f32, 2.0 / self.cfg.height as f32),
                    target: vec2(self.cfg.width as f32 * 0.5, self.cfg.height as f32 * 0.5),
                    render_target: Some(flip_rt.clone()),
                    viewport: Some((0, 0, self.cfg.width as i32, self.cfg.height as i32)),
                    ..Default::default()
                });
                draw_texture_ex(
                    rt.texture,
                    0.0,
                    0.0,
                    WHITE,
                    DrawTextureParams {
                        dest_size: Some(vec2(self.cfg.width as f32, self.cfg.height as f32)),
                        flip_y: true,
                        ..Default::default()
                    },
                );
                {
                    let mut gl = unsafe { get_internal_gl() };
                    gl.flush();
                }

                let img = flip_rt.texture.get_texture_data();
                if let Some(tx) = self.ffmpeg_tx.as_ref() {
                    let _ = tx.send(img.bytes);
                }

                self.frame_idx += 1;
                batch_count += 1;

                if self.last_log_at.elapsed().as_secs() >= 1 {
                    self.last_log_at = Instant::now();
                    let elapsed = self
                        .render_started_at
                        .map(|t| t.elapsed().as_secs_f64())
                        .unwrap_or(1.0)
                        .max(0.001);
                    let r_fps = self.frame_idx as f64 / elapsed;
                    let remain = self.total_frames.saturating_sub(self.frame_idx) as f64 / r_fps.max(0.1);
                    let pct = (self.frame_idx as f64 / self.total_frames.max(1) as f64) * 100.0;
                    tracing::info!(
                        "[OfflineRender {}] {}/{} ({:.1}%) | {:.1} fps | ETA {:.0}s",
                        self.encoder_name,
                        self.frame_idx,
                        self.total_frames,
                        pct,
                        r_fps,
                        remain
                    );
                }

                if self.frame_idx >= self.total_frames {
                    self.finished = true;
                    self.finish_ffmpeg();
                    OFFLINE_RENDERING.store(false, Ordering::Relaxed);
                    set_offline_hud_flags(None);
                    self.status_text = format!(
                        "离线渲染完成！已输出至: {}",
                        self.cfg.output_path.display()
                    );
                    tracing::info!("{}", self.status_text);
                }
            }
        }

        {
            let mut gl = unsafe { get_internal_gl() };
            gl.flush();
            gl.quad_gl.render_pass(None);
            gl.quad_gl.viewport(None);
        }
        set_camera(&ui.camera());
        ui.fill_rect(ui.screen_rect(), Color::from_rgba(16, 18, 24, 255));
        let pct = (self.frame_idx as f32 / self.total_frames.max(1) as f32 * 100.0).clamp(0.0, 100.0);
        ui.text(&self.status_text)
            .pos(0.0, -0.06)
            .anchor(0.5, 0.5)
            .size(0.46)
            .color(WHITE)
            .draw();
        ui.text(format!(
            "进度: {} / {} 帧 ({:.1}%)",
            self.frame_idx, self.total_frames, pct
        ))
        .pos(0.0, 0.06)
        .anchor(0.5, 0.5)
        .size(0.4)
        .color(semi_white(0.8))
        .draw();
        if self.finished && !self.cfg.exit_on_finish {
            let r_back = Rect::new(-0.18, 0.22, 0.36, 0.085);
            self.btn_back.set(ui, r_back);
            ui.fill_rect(r_back, Color::from_rgba(55, 115, 185, 225));
            ui.text("返回")
                .pos(r_back.center().x, r_back.center().y)
                .anchor(0.5, 0.5)
                .size(0.42)
                .color(WHITE)
                .draw();
        } else if !self.finished {
            let r_abort = Rect::new(-0.18, 0.22, 0.36, 0.085);
            self.btn_abort.set(ui, r_abort);
            ui.fill_rect(r_abort, Color::from_rgba(190, 58, 58, 225));
            ui.text("中断渲染 (Esc)")
                .pos(r_abort.center().x, r_abort.center().y)
                .anchor(0.5, 0.5)
                .size(0.40)
                .color(WHITE)
                .draw();
        }
        Ok(())
    }

    fn next_scene(&mut self, _tm: &mut TimeManager) -> NextScene {
        if self.pop_requested {
            return NextScene::Pop;
        }
        if self.finished && self.cfg.exit_on_finish && self.game_scene.is_some() {
            NextScene::Exit
        } else {
            NextScene::None
        }
    }
}

const RESOLUTIONS: &[(u32, u32, &str)] = &[
    (1280, 720, "1280x720"),
    (1920, 1080, "1920x1080"),
    (2560, 1440, "2560x1440"),
    (3840, 2160, "3840x2160"),
];

const FPS_OPTIONS: &[u32] = &[60, 120, 240];

fn latest_rephi_file() -> Option<PathBuf> {
    let dir = replays_dir_path();
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("rephi") {
                if let Ok(meta) = entry.metadata() {
                    if let Ok(mtime) = meta.modified() {
                        if best.as_ref().map(|(t, _)| mtime > *t).unwrap_or(true) {
                            best = Some((mtime, path));
                        }
                    }
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

pub struct OfflineRenderSetupScene {
    rephi_path: Option<PathBuf>,
    res_idx: usize,
    fps_idx: usize,
    custom_width: u32,
    custom_height: u32,
    custom_fps: u32,
    skip_pause: bool,
    no_shader: bool,
    disable_ap_fc: bool,
    flip_x: bool,
    fade_out: bool,
    fade_in: bool,
    nightcore: bool,
    rainbow: bool,
    hud: OfflineHudFlags,
    codec: VideoCodec,

    btn_pick: RectButton,
    btn_res_prev: RectButton,
    btn_res_next: RectButton,
    btn_res_edit: RectButton,
    btn_fps_prev: RectButton,
    btn_fps_next: RectButton,
    btn_fps_edit: RectButton,
    btn_skip_pause: RectButton,
    btn_no_shader: RectButton,
    btn_disable_ap_fc: RectButton,
    btn_flip_x: RectButton,
    btn_fade_out: RectButton,
    btn_fade_in: RectButton,
    btn_nightcore: RectButton,
    btn_rainbow: RectButton,
    btn_hud_pause: RectButton,
    btn_hud_score: RectButton,
    btn_hud_combo: RectButton,
    btn_hud_acc: RectButton,
    btn_hud_name: RectButton,
    btn_hud_level: RectButton,
    btn_hud_bar: RectButton,
    btn_codec: RectButton,
    btn_back: RectButton,
    btn_start: RectButton,
    next_scene: Option<NextScene>,
}

impl OfflineRenderSetupScene {
    pub fn new() -> Self {
        IN_OFFLINE_SETUP.store(true, Ordering::SeqCst);
        Self {
            rephi_path: latest_rephi_file(),
            res_idx: 1, // 1920x1080
            fps_idx: 0, // 60fps
            custom_width: 1920,
            custom_height: 1080,
            custom_fps: 60,
            skip_pause: true,
            no_shader: false,
            disable_ap_fc: false,
            flip_x: false,
            fade_out: false,
            fade_in: false,
            nightcore: false,
            rainbow: false,
            hud: OfflineHudFlags::default(),
            codec: VideoCodec::H265,
            btn_pick: RectButton::new(),
            btn_res_prev: RectButton::new(),
            btn_res_next: RectButton::new(),
            btn_res_edit: RectButton::new(),
            btn_fps_prev: RectButton::new(),
            btn_fps_next: RectButton::new(),
            btn_fps_edit: RectButton::new(),
            btn_skip_pause: RectButton::new(),
            btn_no_shader: RectButton::new(),
            btn_disable_ap_fc: RectButton::new(),
            btn_flip_x: RectButton::new(),
            btn_fade_out: RectButton::new(),
            btn_fade_in: RectButton::new(),
            btn_nightcore: RectButton::new(),
            btn_rainbow: RectButton::new(),
            btn_hud_pause: RectButton::new(),
            btn_hud_score: RectButton::new(),
            btn_hud_combo: RectButton::new(),
            btn_hud_acc: RectButton::new(),
            btn_hud_name: RectButton::new(),
            btn_hud_level: RectButton::new(),
            btn_hud_bar: RectButton::new(),
            btn_codec: RectButton::new(),
            btn_back: RectButton::new(),
            btn_start: RectButton::new(),
            next_scene: None,
        }
    }
}

impl Drop for OfflineRenderSetupScene {
    fn drop(&mut self) {
        IN_OFFLINE_SETUP.store(false, Ordering::SeqCst);
    }
}

impl Default for OfflineRenderSetupScene {
    fn default() -> Self {
        Self::new()
    }
}

impl Scene for OfflineRenderSetupScene {
    fn touch(&mut self, _tm: &mut TimeManager, touch: &Touch) -> Result<bool> {
        if self.btn_pick.touch(touch) {
            #[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos", target_arch = "wasm32")))]
            {
                let mut dialog = rfd::FileDialog::new().add_filter("Phira Replay", &["rephi"]);
                let replays_dir = replays_dir_path();
                if replays_dir.exists() {
                    dialog = dialog.set_directory(&replays_dir);
                }
                if let Some(p) = dialog.pick_file() {
                    self.rephi_path = Some(p);
                }
            }
            return Ok(true);
        }
        if self.btn_res_prev.touch(touch) {
            self.res_idx = (self.res_idx + RESOLUTIONS.len() - 1) % RESOLUTIONS.len();
            self.custom_width = RESOLUTIONS[self.res_idx].0;
            self.custom_height = RESOLUTIONS[self.res_idx].1;
            return Ok(true);
        }
        if self.btn_res_next.touch(touch) {
            self.res_idx = (self.res_idx + 1) % RESOLUTIONS.len();
            self.custom_width = RESOLUTIONS[self.res_idx].0;
            self.custom_height = RESOLUTIONS[self.res_idx].1;
            return Ok(true);
        }
        if self.btn_res_edit.touch(touch) {
            #[cfg(not(target_arch = "wasm32"))]
            crate::scene::request_input(
                "offline_res",
                inputbox::InputBox::new().default_text(format!("{}x{}", self.custom_width, self.custom_height)),
            );
            return Ok(true);
        }
        if self.btn_fps_prev.touch(touch) {
            self.fps_idx = (self.fps_idx + FPS_OPTIONS.len() - 1) % FPS_OPTIONS.len();
            self.custom_fps = FPS_OPTIONS[self.fps_idx];
            return Ok(true);
        }
        if self.btn_fps_next.touch(touch) {
            self.fps_idx = (self.fps_idx + 1) % FPS_OPTIONS.len();
            self.custom_fps = FPS_OPTIONS[self.fps_idx];
            return Ok(true);
        }
        if self.btn_fps_edit.touch(touch) {
            #[cfg(not(target_arch = "wasm32"))]
            crate::scene::request_input(
                "offline_fps",
                inputbox::InputBox::new().default_text(self.custom_fps.to_string()),
            );
            return Ok(true);
        }
        if self.btn_skip_pause.touch(touch) {
            self.skip_pause = !self.skip_pause;
            return Ok(true);
        }
        if self.btn_no_shader.touch(touch) {
            self.no_shader = !self.no_shader;
            return Ok(true);
        }
        if self.btn_disable_ap_fc.touch(touch) {
            self.disable_ap_fc = !self.disable_ap_fc;
            return Ok(true);
        }
        if self.btn_flip_x.touch(touch) {
            self.flip_x = !self.flip_x;
            return Ok(true);
        }
        if self.btn_fade_out.touch(touch) {
            self.fade_out = !self.fade_out;
            if self.fade_out {
                self.fade_in = false;
            }
            return Ok(true);
        }
        if self.btn_fade_in.touch(touch) {
            self.fade_in = !self.fade_in;
            if self.fade_in {
                self.fade_out = false;
            }
            return Ok(true);
        }
        if self.btn_nightcore.touch(touch) {
            self.nightcore = !self.nightcore;
            return Ok(true);
        }
        if self.btn_rainbow.touch(touch) {
            self.rainbow = !self.rainbow;
            return Ok(true);
        }
        if self.btn_hud_pause.touch(touch) {
            self.hud.show_pause = !self.hud.show_pause;
            return Ok(true);
        }
        if self.btn_hud_score.touch(touch) {
            self.hud.show_score = !self.hud.show_score;
            return Ok(true);
        }
        if self.btn_hud_combo.touch(touch) {
            self.hud.show_combo = !self.hud.show_combo;
            return Ok(true);
        }
        if self.btn_hud_acc.touch(touch) {
            self.hud.show_acc = !self.hud.show_acc;
            return Ok(true);
        }
        if self.btn_hud_name.touch(touch) {
            self.hud.show_name = !self.hud.show_name;
            return Ok(true);
        }
        if self.btn_hud_level.touch(touch) {
            self.hud.show_level = !self.hud.show_level;
            return Ok(true);
        }
        if self.btn_hud_bar.touch(touch) {
            self.hud.show_progress_bar = !self.hud.show_progress_bar;
            return Ok(true);
        }
        if self.btn_codec.touch(touch) {
            self.codec = match self.codec {
                VideoCodec::H265 => VideoCodec::Av1,
                VideoCodec::Av1 => VideoCodec::H265,
            };
            return Ok(true);
        }
        if self.btn_back.touch(touch) {
            self.next_scene = Some(NextScene::Pop);
            return Ok(true);
        }
        if self.btn_start.touch(touch) {
            if let Some(rephi_path) = self.rephi_path.clone() {
                let width = self.custom_width;
                let height = self.custom_height;
                let fps = self.custom_fps;
                let output_path = rephi_path.with_extension("mp4");
                let cfg = OfflineRenderConfig {
                    rephi_path,
                    width,
                    height,
                    fps,
                    output_path,
                    show_touches: true,
                    skip_pause: self.skip_pause,
                    no_shader: self.no_shader,
                    disable_ap_fc: self.disable_ap_fc,
                    flip_x: self.flip_x,
                    fade_out: self.fade_out,
                    fade_in: self.fade_in,
                    nightcore: self.nightcore,
                    rainbow: self.rainbow,
                    hud: self.hud,
                    codec: self.codec,
                    exit_on_finish: false,
                };
                self.next_scene = Some(NextScene::Overlay(Box::new(OfflineRenderScene::new(cfg))));
            }
            return Ok(true);
        }
        Ok(true)
    }

    fn update(&mut self, _tm: &mut TimeManager) -> Result<()> {
        if let Some((id, text)) = crate::scene::take_input() {
            match id.as_str() {
                "offline_res" => {
                    let parts: Vec<&str> = text
                        .trim()
                        .split(|c| c == 'x' || c == 'X' || c == ' ')
                        .filter(|s| !s.is_empty())
                        .collect();
                    if parts.len() == 2 {
                        if let (Ok(w), Ok(h)) = (parts[0].parse::<u32>(), parts[1].parse::<u32>()) {
                            self.custom_width = w.clamp(320, 7680) & !1;
                            self.custom_height = h.clamp(240, 4320) & !1;
                        }
                    }
                }
                "offline_fps" => {
                    if let Ok(fps) = text.trim().parse::<u32>() {
                        self.custom_fps = fps.clamp(15, 480);
                    }
                }
                _ => crate::scene::return_input(id, text),
            }
        }
        Ok(())
    }

    fn render(&mut self, _tm: &mut TimeManager, ui: &mut Ui) -> Result<()> {
        {
            let mut gl = unsafe { get_internal_gl() };
            gl.flush();
            gl.quad_gl.render_pass(None);
            gl.quad_gl.viewport(None);
        }
        set_camera(&ui.camera());
        ui.fill_rect(ui.screen_rect(), Color::from_rgba(16, 18, 24, 255));

        let card = Rect::new(-0.84, -0.49, 1.68, 0.98);
        ui.fill_rect(card, Color::from_rgba(26, 30, 40, 245));

        ui.text("离线渲染 (.rephi)")
            .pos(0.0, -0.41)
            .anchor(0.5, 0.5)
            .size(0.62)
            .color(WHITE)
            .draw();

        // Row 1: File picker
        let y_file = -0.29;
        let file_label = self
            .rephi_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "未选择 .rephi 文件".to_string());
        ui.text(format!("回放文件: {file_label}"))
            .pos(-0.74, y_file)
            .anchor(0.0, 0.5)
            .size(0.35)
            .max_width(1.12)
            .color(Color::from_rgba(140, 210, 255, 255))
            .draw();
        let r_pick = Rect::new(0.46, y_file - 0.035, 0.28, 0.07);
        self.btn_pick.set(ui, r_pick);
        ui.fill_rect(r_pick, Color::from_rgba(55, 115, 185, 220));
        ui.text("选择文件")
            .pos(r_pick.center().x, r_pick.center().y)
            .anchor(0.5, 0.5)
            .size(0.36)
            .color(WHITE)
            .draw();

        // Row 2: Resolution & FPS (click value to type custom numbers!)
        let y_rf = -0.17;
        ui.text("分辨率:")
            .pos(-0.74, y_rf)
            .anchor(0.0, 0.5)
            .size(0.36)
            .color(WHITE)
            .draw();
        let r_re = Rect::new(-0.56, y_rf - 0.032, 0.30, 0.064);
        self.btn_res_edit.set(ui, r_re);
        ui.fill_rect(r_re, semi_white(0.12));
        ui.text(format!("{}x{}", self.custom_width, self.custom_height))
            .pos(r_re.center().x, r_re.center().y)
            .anchor(0.5, 0.5)
            .size(0.34)
            .color(Color::from_rgba(140, 210, 255, 255))
            .draw();
        let r_rp = Rect::new(-0.24, y_rf - 0.032, 0.08, 0.064);
        self.btn_res_prev.set(ui, r_rp);
        ui.fill_rect(r_rp, semi_white(0.16));
        ui.text("<").pos(r_rp.center().x, r_rp.center().y).anchor(0.5, 0.5).size(0.40).color(WHITE).draw();

        let r_rn = Rect::new(-0.14, y_rf - 0.032, 0.08, 0.064);
        self.btn_res_next.set(ui, r_rn);
        ui.fill_rect(r_rn, semi_white(0.16));
        ui.text(">").pos(r_rn.center().x, r_rn.center().y).anchor(0.5, 0.5).size(0.40).color(WHITE).draw();

        ui.text("帧率:")
            .pos(0.06, y_rf)
            .anchor(0.0, 0.5)
            .size(0.36)
            .color(WHITE)
            .draw();
        let r_fe = Rect::new(0.20, y_rf - 0.032, 0.32, 0.064);
        self.btn_fps_edit.set(ui, r_fe);
        ui.fill_rect(r_fe, semi_white(0.12));
        ui.text(format!("{} FPS", self.custom_fps))
            .pos(r_fe.center().x, r_fe.center().y)
            .anchor(0.5, 0.5)
            .size(0.34)
            .color(Color::from_rgba(140, 210, 255, 255))
            .draw();
        let r_fp = Rect::new(0.56, y_rf - 0.032, 0.08, 0.064);
        self.btn_fps_prev.set(ui, r_fp);
        ui.fill_rect(r_fp, semi_white(0.16));
        ui.text("<").pos(r_fp.center().x, r_fp.center().y).anchor(0.5, 0.5).size(0.40).color(WHITE).draw();

        let r_fn = Rect::new(0.66, y_rf - 0.032, 0.08, 0.064);
        self.btn_fps_next.set(ui, r_fn);
        ui.fill_rect(r_fn, semi_white(0.16));
        ui.text(">").pos(r_fn.center().x, r_fn.center().y).anchor(0.5, 0.5).size(0.40).color(WHITE).draw();

        // Rows 3 & 4: 8 Option Toggles (4x2 grid)
        let draw_toggle = |ui: &mut Ui, btn: &mut RectButton, rect: Rect, label: &str, on: bool| {
            btn.set(ui, rect);
            let bg = if on {
                Color::from_rgba(48, 145, 220, 235)
            } else {
                Color::from_rgba(44, 50, 66, 235)
            };
            ui.fill_rect(rect, bg);
            let text = if on {
                format!("✓ {label}")
            } else {
                label.to_string()
            };
            ui.text(text)
                .pos(rect.center().x, rect.center().y)
                .anchor(0.5, 0.5)
                .size(0.33)
                .color(if on { WHITE } else { semi_white(0.75) })
                .draw();
        };

        let bw = 0.34;
        let bh = 0.068;
        let xs = [-0.74, -0.36, 0.02, 0.40];
        let y3 = -0.09;
        let y4 = -0.005;
        let y5 = 0.085;
        let y6 = 0.17;

        draw_toggle(ui, &mut self.btn_skip_pause, Rect::new(xs[0], y3, bw, bh), "跳过暂停", self.skip_pause);
        draw_toggle(ui, &mut self.btn_no_shader, Rect::new(xs[1], y3, bw, bh), "关闭着色器", self.no_shader);
        draw_toggle(ui, &mut self.btn_disable_ap_fc, Rect::new(xs[2], y3, bw, bh), "关闭AP/FC", self.disable_ap_fc);
        draw_toggle(ui, &mut self.btn_flip_x, Rect::new(xs[3], y3, bw, bh), "X轴反转", self.flip_x);

        draw_toggle(ui, &mut self.btn_fade_out, Rect::new(xs[0], y4, bw, bh), "上隐", self.fade_out);
        draw_toggle(ui, &mut self.btn_fade_in, Rect::new(xs[1], y4, bw, bh), "下隐", self.fade_in);
        draw_toggle(ui, &mut self.btn_nightcore, Rect::new(xs[2], y4, bw, bh), "夜店", self.nightcore);
        draw_toggle(ui, &mut self.btn_rainbow, Rect::new(xs[3], y4, bw, bh), "彩虹", self.rainbow);

        draw_toggle(ui, &mut self.btn_hud_pause, Rect::new(xs[0], y5, bw, bh), "暂停按钮", self.hud.show_pause);
        draw_toggle(ui, &mut self.btn_hud_score, Rect::new(xs[1], y5, bw, bh), "分数", self.hud.show_score);
        draw_toggle(ui, &mut self.btn_hud_combo, Rect::new(xs[2], y5, bw, bh), "连击", self.hud.show_combo);
        draw_toggle(ui, &mut self.btn_hud_acc, Rect::new(xs[3], y5, bw, bh), "完美度", self.hud.show_acc);

        draw_toggle(ui, &mut self.btn_hud_name, Rect::new(xs[0], y6, bw, bh), "歌名", self.hud.show_name);
        draw_toggle(ui, &mut self.btn_hud_level, Rect::new(xs[1], y6, bw, bh), "右下角等级", self.hud.show_level);
        draw_toggle(ui, &mut self.btn_hud_bar, Rect::new(xs[2], y6, bw, bh), "顶部进度条", self.hud.show_progress_bar);
        let codec_label = match self.codec {
            VideoCodec::H265 => "编码: H.265",
            VideoCodec::Av1 => "编码: AV1",
        };
        draw_toggle(ui, &mut self.btn_codec, Rect::new(xs[3], y6, bw, bh), codec_label, true);

        // Bottom actions: Back & Start Render
        let y_act = 0.34;
        let r_back = Rect::new(-0.46, y_act, 0.38, 0.095);
        self.btn_back.set(ui, r_back);
        ui.fill_rect(r_back, semi_white(0.18));
        ui.text("返回")
            .pos(r_back.center().x, r_back.center().y)
            .anchor(0.5, 0.5)
            .size(0.42)
            .color(WHITE)
            .draw();

        let r_start = Rect::new(0.08, y_act, 0.38, 0.095);
        self.btn_start.set(ui, r_start);
        let can_start = self.rephi_path.is_some();
        ui.fill_rect(
            r_start,
            if can_start {
                Color::from_rgba(55, 165, 95, 235)
            } else {
                semi_white(0.10)
            },
        );
        ui.text("开始渲染")
            .pos(r_start.center().x, r_start.center().y)
            .anchor(0.5, 0.5)
            .size(0.42)
            .color(if can_start { WHITE } else { semi_white(0.4) })
            .draw();

        Ok(())
    }

    fn next_scene(&mut self, _tm: &mut TimeManager) -> NextScene {
        self.next_scene.take().unwrap_or_default()
    }
}
