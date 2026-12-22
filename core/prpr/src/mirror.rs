use crate::{
    config::{Config, Mods},
    ext::{poll_future, semi_black, semi_white, LocalTask, RectExt},
    fs,
    info::ChartInfo,
    judge::Judgement,
    scene::{show_error, show_message, GameMode, LoadingScene, NextScene, Scene},
    time::TimeManager,
    ui::{RectButton, Ui},
};
use anyhow::Result;
use hex::ToHex;
use macroquad::prelude::*;
use once_cell::sync::OnceCell;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    io::{Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, SyncSender},
        Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use walkdir::WalkDir;

pub const DISCOVERY_PORT: u16 = 29481;
pub const TABLET_UDP_PORT: u16 = 29482;
pub const TCP_PORT: u16 = 29483;
pub const TABLET_TCP_PORT: u16 = 29484;
pub const MIRROR_PROTOCOL_VERSION: u16 = 3;
const DISCOVER_MAGIC: &[u8] = b"PHIRA_MIRROR_DISCOVER_V2";
const REPLY_PREFIX: &str = "PHIRA_MIRROR_TCP:";
const PING_MAGIC: &[u8] = b"PHIRA_MIRROR_PING_V3";
const PONG_PREFIX: &str = "PHIRA_MIRROR_PONG_V3:";

const FRAME_JSON: u8 = 1;
const FRAME_BIN: u8 = 2;
const FRAME_FAST_SYNC: u8 = 3;
const FRAME_OFFLOAD_BG: u8 = 4;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MirrorJudgeEvent {
    HoldStart {
        time: f64,
        line_id: u32,
        note_id: u32,
        perfect: bool,
    },
    Judged {
        time: f64,
        line_id: u32,
        note_id: u32,
        /// 0=Perfect, 1=Good, 2=Bad, 3=Miss
        kind: u8,
        diff: f64,
    },
}

impl MirrorJudgeEvent {
    pub fn to_judgement(kind: u8) -> Judgement {
        match kind {
            0 => Judgement::Perfect,
            1 => Judgement::Good,
            2 => Judgement::Bad,
            _ => Judgement::Miss,
        }
    }
    pub fn from_judgement(j: Judgement) -> u8 {
        match j {
            Judgement::Perfect => 0,
            Judgement::Good => 1,
            Judgement::Bad => 2,
            Judgement::Miss => 3,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
enum ClientMsg {
    Hello {
        device: String,
        #[serde(default)]
        screen_w: u32,
        #[serde(default)]
        screen_h: u32,
        #[serde(default)]
        protocol_version: u16,
        #[serde(default)]
        client_id: String,
        #[serde(default)]
        player_name: String,
        #[serde(default)]
        slot_hint: Option<u8>,
        #[serde(default)]
        tournament_mode: bool,
    },
    Ping,
    PrepareChart {
        chart_hash: String,
        chart_name: String,
        info: ChartInfo,
        config: Config,
        #[serde(default)]
        screen_w: u32,
        #[serde(default)]
        screen_h: u32,
    },
    ChartFilesBegin {
        chart_hash: String,
        total_files: usize,
        total_bytes: u64,
    },
    ChartFileHeader {
        rel_path: String,
        size: u64,
    },
    ChartFilesCommit {
        chart_hash: String,
    },
    Reset,
    ChartEnd,
    ChartReady,
    TimeSyncReq {
        t0_ms: u64,
    },
    StartAt {
        target_host_ms: u64,
    },
    StatusUpdate {
        status: String,
    },
    ChartPreview {
        name: String,
        composer: String,
        #[serde(default)]
        charter: String,
        #[serde(default)]
        illustrator: String,
        level: String,
        #[serde(default)]
        difficulty: Option<f32>,
        #[serde(default)]
        id: Option<i32>,
    },
    ChartPreviewCover {
        jpeg_b64: String,
    },
    EndingAction {
        action: u8,
    },
    TournamentChartStatus {
        chart_hash: String,
        cached: bool,
    },
    RttReport {
        rtt_ms: u32,
    },
}

#[derive(Clone, Serialize, Deserialize)]
enum HostMsg {
    Ping,
    HelloAck {
        #[serde(default)]
        protocol_version: u16,
        #[serde(default)]
        assigned_slot: u8,
        #[serde(default)]
        hub_mode: bool,
    },
    ChartReady,
    TimeSyncResp {
        t0_ms: u64,
        host_ms: u64,
    },
    ChartStatus {
        chart_hash: String,
        cached: bool,
    },
    OffloadConfig {
        audio_offload: bool,
        shader_offload: bool,
    },
    TournamentPrepareChart {
        chart_hash: String,
        chart_name: String,
        info: ChartInfo,
        #[serde(default)]
        judge_mode: u8,
    },
    TournamentConfig {
        judge_mode: u8,
    },
    TournamentPause {
        paused: bool,
    },
    TournamentAbort,
    TournamentChartFilesBegin {
        chart_hash: String,
        total_files: usize,
        total_bytes: u64,
    },
    TournamentChartFileHeader {
        rel_path: String,
        size: u64,
    },
    TournamentChartFilesCommit {
        chart_hash: String,
    },
    TournamentStartAt {
        target_host_ms: u64,
    },
    ModeRejected {
        host_tournament: bool,
        #[serde(default)]
        switched: bool,
        message: String,
    },
}

#[derive(Clone, Serialize, Deserialize)]
pub enum GameSyncEvent {
    Frame {
        state_phase: u8,
        tm_now: f64,
        res_time: f64,
        paused: bool,
        touches: Vec<(f32, f32)>,
        judgements: Vec<MirrorJudgeEvent>,
    },
    Reset,
    ChartEnd,
}

fn encode_fast_frame(
    state_phase: u8,
    tm_now: f64,
    res_time: f64,
    paused: bool,
    touches: &[(f32, f32)],
    judgements: &[MirrorJudgeEvent],
) -> Vec<u8> {
    let t_len = touches.len().min(32);
    let j_len = judgements.len().min(64);
    let mut out = Vec::with_capacity(20 + t_len * 8 + j_len * 22);
    out.push(state_phase);
    out.push(if paused { 1 } else { 0 });
    out.extend_from_slice(&tm_now.to_le_bytes());
    out.extend_from_slice(&res_time.to_le_bytes());
    out.push(t_len as u8);
    for &(x, y) in touches.iter().take(t_len) {
        out.extend_from_slice(&x.to_le_bytes());
        out.extend_from_slice(&y.to_le_bytes());
    }
    out.push(j_len as u8);
    for j in judgements.iter().take(j_len) {
        match *j {
            MirrorJudgeEvent::HoldStart {
                time,
                line_id,
                note_id,
                perfect,
            } => {
                out.push(0);
                out.extend_from_slice(&time.to_le_bytes());
                out.extend_from_slice(&line_id.to_le_bytes());
                out.extend_from_slice(&note_id.to_le_bytes());
                out.push(if perfect { 1 } else { 0 });
                out.extend_from_slice(&0.0f32.to_le_bytes());
            }
            MirrorJudgeEvent::Judged {
                time,
                line_id,
                note_id,
                kind,
                diff,
            } => {
                out.push(1);
                out.extend_from_slice(&time.to_le_bytes());
                out.extend_from_slice(&line_id.to_le_bytes());
                out.extend_from_slice(&note_id.to_le_bytes());
                out.push(kind);
                out.extend_from_slice(&(diff as f32).to_le_bytes());
            }
        }
    }
    out
}

pub(crate) fn decode_fast_frame(buf: &[u8]) -> Option<GameSyncEvent> {
    if buf.len() < 20 {
        return None;
    }
    let state_phase = buf[0];
    let paused = buf[1] != 0;
    let tm_now = f64::from_le_bytes(buf[2..10].try_into().ok()?);
    let res_time = f64::from_le_bytes(buf[10..18].try_into().ok()?);
    let t_len = buf[18] as usize;
    let mut off = 19;
    if buf.len() < off + t_len * 8 + 1 {
        return None;
    }
    let mut touches = Vec::with_capacity(t_len);
    for _ in 0..t_len {
        let x = f32::from_le_bytes(buf[off..off + 4].try_into().ok()?);
        let y = f32::from_le_bytes(buf[off + 4..off + 8].try_into().ok()?);
        touches.push((x, y));
        off += 8;
    }
    let j_len = buf[off] as usize;
    off += 1;
    let remaining = buf.len().saturating_sub(off);
    // Support both v2 (22 bytes/judgement with f32 diff) and legacy v1 (18 bytes/judgement)
    let stride = if j_len > 0 && remaining >= j_len * 22 {
        22
    } else if remaining >= j_len * 18 {
        18
    } else {
        return None;
    };
    let mut judgements = Vec::with_capacity(j_len);
    for _ in 0..j_len {
        let tag = buf[off];
        let time = f64::from_le_bytes(buf[off + 1..off + 9].try_into().ok()?);
        let line_id = u32::from_le_bytes(buf[off + 9..off + 13].try_into().ok()?);
        let note_id = u32::from_le_bytes(buf[off + 13..off + 17].try_into().ok()?);
        let extra = buf[off + 17];
        let diff = if stride == 22 {
            f32::from_le_bytes(buf[off + 18..off + 22].try_into().ok()?) as f64
        } else {
            0.0
        };
        off += stride;
        if tag == 0 {
            judgements.push(MirrorJudgeEvent::HoldStart {
                time,
                line_id,
                note_id,
                perfect: extra != 0,
            });
        } else {
            judgements.push(MirrorJudgeEvent::Judged {
                time,
                line_id,
                note_id,
                kind: extra,
                diff,
            });
        }
    }
    Some(GameSyncEvent::Frame {
        state_phase,
        tm_now,
        res_time,
        paused,
        touches,
        judgements,
    })
}

fn write_frame(stream: &mut TcpStream, tag: u8, payload: &[u8]) -> std::io::Result<()> {
    let len = (payload.len() as u32)
        .checked_add(1)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "frame too large"))?;
    // Coalesce header + payload into a single write_all call so TCP_NODELAY does not
    // fragment every message into 3 tiny 802.11 Wi-Fi frames.
    if payload.len() <= 2048 {
        let mut stack = [0u8; 5 + 2048];
        stack[..4].copy_from_slice(&len.to_le_bytes());
        stack[4] = tag;
        stack[5..5 + payload.len()].copy_from_slice(payload);
        stream.write_all(&stack[..5 + payload.len()])
    } else {
        let mut buf = Vec::with_capacity(5 + payload.len());
        buf.extend_from_slice(&len.to_le_bytes());
        buf.push(tag);
        buf.extend_from_slice(payload);
        stream.write_all(&buf)
    }
}

fn read_frame(stream: &mut TcpStream) -> std::io::Result<(u8, Vec<u8>)> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > 512 * 1024 * 1024 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid frame length"));
    }
    let mut tag = [0u8; 1];
    stream.read_exact(&mut tag)?;
    let mut buf = vec![0u8; len - 1];
    stream.read_exact(&mut buf)?;
    Ok((tag[0], buf))
}

fn write_json<T: Serialize>(stream: &mut TcpStream, msg: &T) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(msg).map_err(std::io::Error::other)?;
    write_frame(stream, FRAME_JSON, &bytes)
}

// ==================== GLOBAL TOASTS & CONNECTION STATUS ====================

#[derive(Clone)]
pub enum ToastKind {
    Info,
    Ok,
    Warn,
}

#[derive(Clone, Default)]
pub struct PeerChartPreview {
    pub name: String,
    pub composer: String,
    pub charter: String,
    pub illustrator: String,
    pub level: String,
    pub difficulty: Option<f32>,
    pub id: Option<i32>,
}

static TOAST_QUEUE: OnceCell<Mutex<VecDeque<(String, ToastKind)>>> = OnceCell::new();
static CONNECTED_PEER: OnceCell<Mutex<Option<String>>> = OnceCell::new();
static PEER_STATUS: OnceCell<Mutex<Option<String>>> = OnceCell::new();
static PEER_STATUS_TAG: OnceCell<Mutex<Option<String>>> = OnceCell::new();
static PEER_PREVIEW_META: OnceCell<Mutex<Option<(String, String, String)>>> = OnceCell::new();
static PEER_CHART_PREVIEW: OnceCell<Mutex<Option<PeerChartPreview>>> = OnceCell::new();
static PREVIEW_COVER_PATH: OnceCell<Mutex<Option<PathBuf>>> = OnceCell::new();
static PREVIEW_COVER_VER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LAST_SENT_STATUS: OnceCell<Mutex<String>> = OnceCell::new();
static IN_GAME_SCENE: AtomicBool = AtomicBool::new(false);
static TABLET_CHART_READY: AtomicBool = AtomicBool::new(false);
static PC_CHART_READY: AtomicBool = AtomicBool::new(false);
static HOST_SEND_READY: AtomicBool = AtomicBool::new(false);
static HOST_AUDIO_OFFLOAD: AtomicBool = AtomicBool::new(false);
static HOST_SHADER_OFFLOAD: AtomicBool = AtomicBool::new(false);
static HOST_SEND_OFFLOAD: AtomicBool = AtomicBool::new(false);
static TABLET_AUDIO_OFFLOAD: AtomicBool = AtomicBool::new(false);
static TABLET_SHADER_OFFLOAD: AtomicBool = AtomicBool::new(false);
static ENDING_ACTION: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static MONO_EPOCH: OnceCell<Instant> = OnceCell::new();
static SYNC_START_LOCAL_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static TIME_SYNC_REQUESTED: AtomicBool = AtomicBool::new(false);
static LOCAL_CLIENT_ID: OnceCell<String> = OnceCell::new();
static ASSIGNED_HUB_SLOT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn local_client_id() -> &'static str {
    LOCAL_CLIENT_ID.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = std::process::id() as u128;
        let mut hasher = Sha256::new();
        hasher.update(nanos.to_le_bytes());
        hasher.update(pid.to_le_bytes());
        let digest = hasher.finalize();
        format!("tab-{}", hex::encode(&digest[..6]))
    })
}

pub fn get_assigned_hub_slot() -> u8 {
    ASSIGNED_HUB_SLOT.load(Ordering::Relaxed)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionInfo {
    pub client_id: String,
    pub slot: u8,
    pub device: String,
    pub player_name: String,
    pub peer_ip: String,
    pub screen_w: u32,
    pub screen_h: u32,
    pub status: Option<String>,
    pub status_tag: Option<String>,
    pub chart_ready: bool,
    pub connected_at_ms: u64,
    #[serde(default)]
    pub perfect: u32,
    #[serde(default)]
    pub good: u32,
    #[serde(default)]
    pub bad: u32,
    #[serde(default)]
    pub miss: u32,
    #[serde(default)]
    pub combo: u32,
    #[serde(default)]
    pub max_combo: u32,
    #[serde(default)]
    pub live_acc: f32,
    #[serde(default)]
    pub live_score: u32,
    #[serde(default)]
    pub base_total_score: u64,
    #[serde(default)]
    pub total_score: u64,
    #[serde(default)]
    pub rtt_ms: Option<u32>,
}

#[derive(Clone)]
enum HostCmd {
    SendChart {
        chart_hash: String,
        chart_name: String,
        info: ChartInfo,
        chart_dir: PathBuf,
        judge_mode: u8,
    },
    SetConfig {
        judge_mode: u8,
    },
    SetPaused {
        paused: bool,
    },
    Abort,
    StartAt {
        target_host_ms: u64,
    },
    DisconnectModeSwitch {
        host_tournament: bool,
    },
}

#[derive(Clone, Copy)]
struct SlotDelayedSnapshot {
    live_acc: f32,
    live_score: u32,
    combo: u32,
    total_score: u64,
}

#[derive(Default)]
struct SlotTimeline {
    touches: VecDeque<(f64, Vec<(f32, f32)>)>,
    judgements: Vec<(f64, MirrorJudgeEvent)>,
    snapshots: Vec<(f64, SlotDelayedSnapshot)>,
}

struct HubRegistry {
    sessions: std::collections::HashMap<String, ClientSessionInfo>,
    senders: std::collections::HashMap<String, mpsc::Sender<HostCmd>>,
    timelines: std::collections::HashMap<u8, SlotTimeline>,
    active_slot: u8,
    max_clients: usize,
    round_committed: bool,
    /// line_id -> note_id -> (note_time, lane_kind: 0=Tap, 1=Hold, 2=Drag, 3=Flick)
    chart_note_meta: Vec<Vec<(f64, u8)>>,
    chart_track_length: f64,
}

impl Default for HubRegistry {
    fn default() -> Self {
        Self {
            sessions: std::collections::HashMap::new(),
            senders: std::collections::HashMap::new(),
            timelines: std::collections::HashMap::new(),
            active_slot: 0,
            max_clients: 1,
            round_committed: false,
            chart_note_meta: Vec::new(),
            chart_track_length: 0.0,
        }
    }
}

#[derive(Clone)]
pub struct TournamentChartBriefing {
    pub info: ChartInfo,
    pub chart_hash: String,
    pub cover_path: Option<PathBuf>,
    pub total_notes: u32,
    /// [Tap, Hold, Drag, Flick]
    pub type_counts: [u32; 4],
    pub chord_notes: u32,
    pub track_length: f64,
    pub peak_nps: u32,
    pub peak_nps_time: f64,
    pub avg_nps: f32,
    /// 120 bins of local NPS across 0..track_length
    pub density_bins: Vec<f32>,
}

#[derive(Clone, Debug)]
pub struct TournamentPlayerSettlement {
    pub slot: u8,
    pub seat: char,
    pub peer_ip: String,
    pub player_name: String,
    pub score: u32,
    pub accuracy: f64,
    pub max_combo: u32,
    pub num_of_notes: u32,
    pub counts: [u32; 4],
    pub early_kind: [u32; 4],
    pub late_kind: [u32; 4],
    pub early: u32,
    pub late: u32,
    pub std_ms: f32,
    pub avg_ms: f32,
    pub total_score: u64,
    pub round_rank: usize,
    pub total_rank: usize,
    pub gap_to_first: u32,
}

#[derive(Clone, Debug)]
pub struct TournamentSettlementSnapshot {
    pub active_slot: u8,
    pub active: TournamentPlayerSettlement,
    pub standings: Vec<TournamentPlayerSettlement>,
    pub track_length: f64,
    /// (hit_time, kind, diff_s_or_nan, is_hold_head_only, lane)
    pub active_track_judgements: Vec<(f64, u8, f64, bool, u8)>,
}

static HOST_TOURNAMENT_MODE: AtomicBool = AtomicBool::new(false);
static HOST_TOURNAMENT_CHART: OnceCell<Mutex<Option<(PathBuf, String, ChartInfo)>>> = OnceCell::new();
static TOURNAMENT_CHART_BRIEFING: OnceCell<Mutex<Option<TournamentChartBriefing>>> = OnceCell::new();
static OPEN_OFFLINE_RENDER_REQ: AtomicBool = AtomicBool::new(false);

pub fn request_open_offline_render() {
    OPEN_OFFLINE_RENDER_REQ.store(true, Ordering::SeqCst);
}

fn take_open_offline_render_request() -> bool {
    OPEN_OFFLINE_RENDER_REQ.swap(false, Ordering::SeqCst)
}

pub fn reset_tournament_total_scores() {
    if let Ok(mut g) = hub_registry().lock() {
        g.timelines.clear();
        for s in g.sessions.values_mut() {
            s.base_total_score = 0;
            s.total_score = s.live_score as u64;
        }
    }
    push_toast("已重置所有参赛平板的累计总分", ToastKind::Info);
}

pub fn push_director_toast(msg: impl Into<String>, kind: ToastKind) {
    push_toast(msg, kind);
}
static TABLET_TOURNAMENT_MODE: AtomicBool = AtomicBool::new(false);
static TABLET_TOURNAMENT_HOST: OnceCell<Mutex<Option<String>>> = OnceCell::new();
static TABLET_TOURNAMENT_RECONNECT: AtomicBool = AtomicBool::new(false);
static TABLET_TOURNAMENT_STATUS: OnceCell<Mutex<Option<String>>> = OnceCell::new();
static TABLET_TOURNAMENT_LAUNCH: OnceCell<Mutex<Option<(PathBuf, ChartInfo)>>> = OnceCell::new();
static TABLET_CLOCK_OFFSET_MS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
static HOST_TOURNAMENT_JUDGE_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);
static TABLET_TOURNAMENT_JUDGE_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);
static HOST_TOURNAMENT_PAUSED: AtomicBool = AtomicBool::new(false);
static HOST_TOURNAMENT_PAUSED_AT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static HOST_TOURNAMENT_PAUSED_ACC_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static HOST_TOURNAMENT_PAUSED_ELAPSED_MS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
static HOST_TOURNAMENT_DELAY_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(60);
static HOST_TOURNAMENT_TOTAL_NOTES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static TOURNAMENT_ROUND_PLAYING: AtomicBool = AtomicBool::new(false);
static TOURNAMENT_IN_SETTLEMENT: AtomicBool = AtomicBool::new(false);
static TABLET_TOURNAMENT_PAUSED: AtomicBool = AtomicBool::new(false);
static TABLET_TOURNAMENT_ABORTED: AtomicBool = AtomicBool::new(false);

pub fn set_tournament_total_notes(notes: u32) {
    HOST_TOURNAMENT_TOTAL_NOTES.store(notes, Ordering::SeqCst);
}

pub fn set_tournament_chart_note_meta(total_notes: u32, track_length: f64, meta: Vec<Vec<(f64, u8)>>) {
    HOST_TOURNAMENT_TOTAL_NOTES.store(total_notes, Ordering::SeqCst);
    if let Ok(mut g) = hub_registry().lock() {
        g.chart_track_length = track_length;
        g.chart_note_meta = meta;
    }
}

pub fn is_tournament_in_settlement() -> bool {
    TOURNAMENT_IN_SETTLEMENT.load(Ordering::Relaxed)
}

pub fn is_tournament_delay_locked() -> bool {
    TOURNAMENT_ROUND_PLAYING.load(Ordering::Relaxed) && !HOST_TOURNAMENT_PAUSED.load(Ordering::Relaxed)
}

/// Computes `max(all connected devices RTT) * 2 + 50ms` for the broadcast delay line.
pub fn compute_tournament_delay_ms() -> u64 {
    let max_rtt = if let Ok(g) = hub_registry().lock() {
        g.sessions
            .values()
            .filter_map(|s| s.rtt_ms)
            .max()
            .unwrap_or(5) as u64
    } else {
        5
    };
    (max_rtt.saturating_mul(2)).saturating_add(50).clamp(50, 2000)
}

/// Updates `HOST_TOURNAMENT_DELAY_MS` ONLY when no round is actively playing, or while the match is paused.
/// During unpaused gameplay, the broadcast delay remains strictly locked to prevent audio/visual jitter.
fn refresh_tournament_delay_if_allowed() {
    if !is_tournament_delay_locked() {
        let next_d = compute_tournament_delay_ms();
        HOST_TOURNAMENT_DELAY_MS.store(next_d, Ordering::SeqCst);
    }
}

/// Returns the active tournament broadcast buffer delay in ms (`max_rtt * 2 + 50ms`).
/// Strictly frozen while a chart is actively playing; updated opportunistically on pause or after match end.
pub fn tournament_uniform_delay_ms() -> u64 {
    if is_tournament_delay_locked() {
        HOST_TOURNAMENT_DELAY_MS.load(Ordering::Relaxed).max(50)
    } else {
        let next_d = compute_tournament_delay_ms();
        HOST_TOURNAMENT_DELAY_MS.store(next_d, Ordering::Relaxed);
        next_d
    }
}

pub fn notify_tournament_round_ended() {
    TOURNAMENT_ROUND_PLAYING.store(false, Ordering::SeqCst);
    HOST_TOURNAMENT_PAUSED.store(false, Ordering::SeqCst);
    HOST_TOURNAMENT_PAUSED_AT_MS.store(0, Ordering::SeqCst);
    HOST_TOURNAMENT_PAUSED_ACC_MS.store(0, Ordering::SeqCst);
    SYNC_START_LOCAL_MS.store(0, Ordering::SeqCst);
    if host_tournament_mode() {
        TOURNAMENT_IN_SETTLEMENT.store(true, Ordering::SeqCst);
        if let Ok(mut g) = hub_registry().lock() {
            if !g.round_committed {
                g.round_committed = true;
                for s in g.sessions.values_mut() {
                    s.base_total_score = s.total_score;
                    s.chart_ready = false;
                }
            }
        }
    }
    HOST_TOURNAMENT_DELAY_MS.store(compute_tournament_delay_ms(), Ordering::SeqCst);
}

pub fn host_tournament_finish_settlement() {
    notify_tournament_round_ended();
    TOURNAMENT_IN_SETTLEMENT.store(false, Ordering::SeqCst);
    let _ = hub_broadcast_cmd(HostCmd::Abort);
    crate::track_window::clear_active_chart();
    if let Some(brief) = get_tournament_chart_briefing() {
        set_preview_cover_path(brief.cover_path.clone());
        crate::track_window::set_preview_cover(brief.cover_path.clone());
        crate::smtc::set_paused_track(
            brief.info.name.clone(),
            brief.info.composer.clone(),
            brief.info.level.clone(),
            brief.cover_path,
            brief.track_length,
        );
    } else {
        crate::smtc::stop();
    }
    if let Some(shared) = RECEIVER_SHARED.get() {
        if let Ok(mut g) = shared.lock() {
            g.pending_launch = None;
            g.game_events.push_back(GameSyncEvent::ChartEnd);
        }
    }
    push_toast("已结束结算，返回准备阶段", ToastKind::Info);
}

fn judge_mode_to_u8(m: crate::config::JudgeMode) -> u8 {
    match m {
        crate::config::JudgeMode::Default => 0,
        crate::config::JudgeMode::Phigros => 1,
        crate::config::JudgeMode::Challenge => 2,
    }
}

fn u8_to_judge_mode(v: u8) -> crate::config::JudgeMode {
    match v {
        0 => crate::config::JudgeMode::Default,
        2 => crate::config::JudgeMode::Challenge,
        _ => crate::config::JudgeMode::Phigros,
    }
}

pub fn host_tournament_judge_mode() -> crate::config::JudgeMode {
    u8_to_judge_mode(HOST_TOURNAMENT_JUDGE_MODE.load(Ordering::Relaxed))
}

pub fn set_host_tournament_judge_mode(mode: crate::config::JudgeMode) {
    let raw = judge_mode_to_u8(mode);
    HOST_TOURNAMENT_JUDGE_MODE.store(raw, Ordering::SeqCst);
    let _ = hub_broadcast_cmd(HostCmd::SetConfig { judge_mode: raw });
}

pub fn tablet_tournament_judge_mode() -> crate::config::JudgeMode {
    u8_to_judge_mode(TABLET_TOURNAMENT_JUDGE_MODE.load(Ordering::Relaxed))
}

pub fn host_tournament_is_paused() -> bool {
    HOST_TOURNAMENT_PAUSED.load(Ordering::Relaxed)
}

pub fn host_tournament_toggle_pause() -> bool {
    let was = HOST_TOURNAMENT_PAUSED.load(Ordering::SeqCst);
    let next = !was;
    let now = mono_ms();
    if next {
        // Capture exact playback elapsed ms before pausing so opportunistic delay updates during pause never twitch the frozen frame!
        let target = SYNC_START_LOCAL_MS.load(Ordering::SeqCst);
        let cur_delay = HOST_TOURNAMENT_DELAY_MS.load(Ordering::SeqCst).max(50);
        let acc = HOST_TOURNAMENT_PAUSED_ACC_MS.load(Ordering::SeqCst);
        let elapsed_ms = (now.saturating_sub(acc) as i64) - (target.saturating_add(cur_delay) as i64);
        HOST_TOURNAMENT_PAUSED_ELAPSED_MS.store(elapsed_ms, Ordering::SeqCst);
        HOST_TOURNAMENT_PAUSED_AT_MS.store(now, Ordering::SeqCst);
        HOST_TOURNAMENT_PAUSED.store(true, Ordering::SeqCst);
        HOST_TOURNAMENT_DELAY_MS.store(compute_tournament_delay_ms(), Ordering::SeqCst);
    } else {
        let paused_at = HOST_TOURNAMENT_PAUSED_AT_MS.swap(0, Ordering::SeqCst);
        if paused_at > 0 && now > paused_at {
            // Add +3000ms for standard Phira 3-second rewind pre-roll on resume!
            HOST_TOURNAMENT_PAUSED_ACC_MS.fetch_add((now - paused_at) + 3000, Ordering::SeqCst);
        }
        // Apply any RTT delay changes opportunistically right across the 3s resume pre-roll, then re-lock!
        HOST_TOURNAMENT_DELAY_MS.store(compute_tournament_delay_ms(), Ordering::SeqCst);
        HOST_TOURNAMENT_PAUSED.store(false, Ordering::SeqCst);
    }
    let _ = hub_broadcast_cmd(HostCmd::SetPaused { paused: next });
    push_toast(
        if next {
            "已暂停所有参赛设备（暂停期间可更新延迟）"
        } else {
            "已恢复所有参赛设备继续演奏（播控延迟已锁定）"
        },
        if next { ToastKind::Warn } else { ToastKind::Ok },
    );
    next
}

/// Abort the active tournament round without recording scores into cumulative standings.
pub fn host_tournament_abort_match() {
    TOURNAMENT_ROUND_PLAYING.store(false, Ordering::SeqCst);
    TOURNAMENT_IN_SETTLEMENT.store(false, Ordering::SeqCst);
    HOST_TOURNAMENT_PAUSED.store(false, Ordering::SeqCst);
    HOST_TOURNAMENT_PAUSED_AT_MS.store(0, Ordering::SeqCst);
    HOST_TOURNAMENT_PAUSED_ACC_MS.store(0, Ordering::SeqCst);
    reset_barrier();
    HOST_TOURNAMENT_DELAY_MS.store(compute_tournament_delay_ms(), Ordering::SeqCst);
    if let Ok(mut g) = hub_registry().lock() {
        g.timelines.clear();
        g.round_committed = false;
        for s in g.sessions.values_mut() {
            s.chart_ready = false;
            s.perfect = 0;
            s.good = 0;
            s.bad = 0;
            s.miss = 0;
            s.combo = 0;
            s.max_combo = 0;
            s.live_acc = 100.0;
            s.live_score = 0;
            s.total_score = s.base_total_score;
        }
    }
    let _ = hub_broadcast_cmd(HostCmd::Abort);
    crate::track_window::clear_active_chart();
    if let Some(brief) = get_tournament_chart_briefing() {
        set_preview_cover_path(brief.cover_path.clone());
        crate::track_window::set_preview_cover(brief.cover_path.clone());
        crate::smtc::set_paused_track(
            brief.info.name.clone(),
            brief.info.composer.clone(),
            brief.info.level.clone(),
            brief.cover_path,
            brief.track_length,
        );
    } else {
        crate::smtc::stop();
    }
    if let Some(shared) = RECEIVER_SHARED.get() {
        if let Ok(mut g) = shared.lock() {
            g.pending_launch = None;
            g.game_events.push_back(GameSyncEvent::ChartEnd);
        }
    }
    push_toast("已提前结束当前赛事局（本局不计分）", ToastKind::Warn);
}

pub fn tablet_tournament_paused() -> bool {
    TABLET_TOURNAMENT_PAUSED.load(Ordering::Relaxed)
}

pub fn take_tablet_tournament_abort() -> bool {
    TABLET_TOURNAMENT_ABORTED.swap(false, Ordering::SeqCst)
}

pub fn host_tournament_mode() -> bool {
    HOST_TOURNAMENT_MODE.load(Ordering::Relaxed)
}

pub fn set_host_tournament_mode(enabled: bool) {
    let prev = HOST_TOURNAMENT_MODE.swap(enabled, Ordering::SeqCst);
    if enabled {
        set_hub_max_clients(16);
        HOST_AUDIO_OFFLOAD.store(false, Ordering::SeqCst);
        HOST_SHADER_OFFLOAD.store(false, Ordering::SeqCst);
        HOST_SEND_OFFLOAD.store(true, Ordering::SeqCst);
    } else {
        set_hub_max_clients(1);
    }
    if prev != enabled {
        TOURNAMENT_ROUND_PLAYING.store(false, Ordering::SeqCst);
        TOURNAMENT_IN_SETTLEMENT.store(false, Ordering::SeqCst);
        HOST_TOURNAMENT_PAUSED.store(false, Ordering::SeqCst);
        HOST_TOURNAMENT_PAUSED_AT_MS.store(0, Ordering::SeqCst);
        HOST_TOURNAMENT_PAUSED_ACC_MS.store(0, Ordering::SeqCst);
        reset_barrier();
        if let Some(c) = HOST_TOURNAMENT_CHART.get() {
            if let Ok(mut g) = c.lock() {
                *g = None;
            }
        }
        if let Some(b) = TOURNAMENT_CHART_BRIEFING.get() {
            if let Ok(mut g) = b.lock() {
                *g = None;
            }
        }
        // Notify all currently connected devices to disconnect and prompt user to switch mode!
        let _ = hub_broadcast_cmd(HostCmd::DisconnectModeSwitch {
            host_tournament: enabled,
        });
        if let Ok(mut g) = hub_registry().lock() {
            g.sessions.clear();
            g.senders.clear();
            g.timelines.clear();
            g.active_slot = 0;
            g.round_committed = false;
            g.chart_note_meta.clear();
        }
        HOST_HAS_CLIENT.store(false, Ordering::SeqCst);
        set_connected_peer(None);
        set_peer_status(None);
        set_peer_status_tag(None);
        set_preview_cover_path(None);
        crate::track_window::set_preview_cover(None);
        crate::track_window::clear_active_chart();
        crate::smtc::stop();
        if let Some(shared) = RECEIVER_SHARED.get() {
            if let Ok(mut g) = shared.lock() {
                g.pending_launch = None;
                g.transfer_progress = None;
                g.game_events.push_back(GameSyncEvent::ChartEnd);
            }
        }
    }
}

pub fn get_host_tournament_chart_name() -> Option<String> {
    HOST_TOURNAMENT_CHART
        .get()
        .and_then(|c| c.lock().ok().and_then(|g| g.as_ref().map(|(_, _, info)| info.name.clone())))
}

pub fn tablet_tournament_mode() -> bool {
    TABLET_TOURNAMENT_MODE.load(Ordering::Relaxed)
}

pub fn tablet_tournament_host() -> Option<String> {
    TABLET_TOURNAMENT_HOST
        .get()
        .and_then(|c| c.lock().ok().and_then(|g| g.clone()))
}

pub fn tablet_tournament_status() -> Option<String> {
    TABLET_TOURNAMENT_STATUS
        .get()
        .and_then(|c| c.lock().ok().and_then(|g| g.clone()))
}

fn set_tablet_tournament_status(status: Option<String>) {
    let cell = TABLET_TOURNAMENT_STATUS.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = cell.lock() {
        *g = status;
    }
}

pub fn enter_tablet_tournament_mode(host_ip: String) {
    let clean = host_ip
        .trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .split(':')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if clean.is_empty() {
        return;
    }
    let cell = TABLET_TOURNAMENT_HOST.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = cell.lock() {
        *g = Some(clean);
    }
    set_tablet_tournament_status(None);
    TABLET_TOURNAMENT_MODE.store(true, Ordering::SeqCst);
    TABLET_TOURNAMENT_RECONNECT.store(true, Ordering::SeqCst);
    let _ = init_sender();
}

pub fn exit_tablet_tournament_mode() {
    TABLET_TOURNAMENT_MODE.store(false, Ordering::SeqCst);
    set_tablet_tournament_status(None);
    if let Some(cell) = TABLET_TOURNAMENT_LAUNCH.get() {
        if let Ok(mut g) = cell.lock() {
            *g = None;
        }
    }
    TABLET_TOURNAMENT_RECONNECT.store(true, Ordering::SeqCst);
}

pub fn take_tablet_tournament_launch() -> Option<(PathBuf, ChartInfo)> {
    TABLET_TOURNAMENT_LAUNCH
        .get()
        .and_then(|c| c.lock().ok().and_then(|mut g| g.take()))
}

pub fn has_tablet_tournament_launch() -> bool {
    TABLET_TOURNAMENT_LAUNCH
        .get()
        .and_then(|c| c.lock().ok().map(|g| g.is_some()))
        .unwrap_or(false)
}

fn tablet_tournament_cache_root() -> PathBuf {
    let p = std::env::temp_dir().join("phira_tournament_charts");
    let _ = std::fs::create_dir_all(&p);
    p
}

pub fn list_valid_lan_ips() -> Vec<(String, String)> {
    let mut out = Vec::new();
    #[cfg(all(windows, feature = "server"))]
    {
        if let Ok(adapters) = ipconfig::get_adapters() {
            for adapter in adapters {
                if is_ignored_adapter(adapter.friendly_name(), adapter.description()) {
                    continue;
                }
                for ip in adapter.ip_addresses() {
                    if let IpAddr::V4(v4) = ip {
                        if is_private_lan_ipv4(*v4) {
                            let pair = (adapter.friendly_name().to_string(), v4.to_string());
                            if !out.iter().any(|(_, existing): &(String, String)| existing == &pair.1) {
                                out.push(pair);
                            }
                        }
                    }
                }
            }
        }
    }
    if out.is_empty() {
        let fallback = local_lan_ip();
        if fallback != "0.0.0.0" {
            out.push(("LAN".to_string(), fallback));
        }
    }
    out
}

fn hub_broadcast_cmd(cmd: HostCmd) -> usize {
    let senders: Vec<mpsc::Sender<HostCmd>> = if let Ok(g) = hub_registry().lock() {
        g.senders.values().cloned().collect()
    } else {
        Vec::new()
    };
    let mut sent = 0;
    for tx in senders {
        if tx.send(cmd.clone()).is_ok() {
            sent += 1;
        }
    }
    sent
}

pub fn get_tournament_chart_briefing() -> Option<TournamentChartBriefing> {
    TOURNAMENT_CHART_BRIEFING
        .get()
        .and_then(|c| c.lock().ok().and_then(|g| g.clone()))
}

fn parse_tournament_chart_briefing(
    chart_dir: &Path,
    chart_hash: &str,
    info: &ChartInfo,
) -> TournamentChartBriefing {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct LiteRpeBpm {
        bpm: f64,
        start_time: crate::core::Triple,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct LiteRpeNote {
        #[serde(rename = "type", default)]
        kind: u8,
        start_time: crate::core::Triple,
        #[serde(default)]
        end_time: Option<crate::core::Triple>,
        #[serde(default)]
        is_fake: u8,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct LiteRpeLine {
        #[serde(default)]
        notes: Option<Vec<LiteRpeNote>>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct LiteRpeChart {
        #[serde(rename = "BPMList", alias = "bpmList")]
        bpm_list: Vec<LiteRpeBpm>,
        #[serde(default)]
        judge_line_list: Vec<LiteRpeLine>,
    }

    let chart_bytes = std::fs::read(chart_dir.join(&info.chart)).or_else(|_| {
        if let Some(stem) = info.chart.strip_suffix(".pec") {
            std::fs::read(chart_dir.join(format!("{stem}.json")))
        } else {
            Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no chart"))
        }
    });

    // (time, end_time, kind: 0=Tap, 1=Hold, 2=Drag, 3=Flick)
    let mut notes: Vec<(f64, f64, u8)> = Vec::new();
    if let Ok(bytes) = chart_bytes {
        let fmt = crate::scene::GameScene::infer_chart_format(info, &bytes);
        match fmt {
            crate::info::ChartFormat::Rpe => {
                if let Ok(rpe) = serde_json::from_slice::<LiteRpeChart>(&bytes) {
                    let mut bpm = crate::core::BpmList::new(
                        rpe.bpm_list
                            .into_iter()
                            .map(|b| (b.start_time.beats(), b.bpm))
                            .collect(),
                    );
                    for line in rpe.judge_line_list {
                        for n in line.notes.unwrap_or_default() {
                            if n.is_fake != 0 {
                                continue;
                            }
                            let t0 = bpm.time(&n.start_time).max(0.0);
                            let (k, t1) = match n.kind {
                                1 => (0u8, t0),
                                2 => {
                                    let et = n.end_time.as_ref().map(|e| bpm.time(e)).unwrap_or(t0).max(t0);
                                    (1u8, et)
                                }
                                3 => (3u8, t0),
                                4 => (2u8, t0),
                                _ => continue,
                            };
                            notes.push((t0, t1, k));
                        }
                    }
                }
            }
            crate::info::ChartFormat::Pgr => {
                if let Ok(c) = crate::parse::parse_phigros(
                    &String::from_utf8_lossy(&bytes),
                    crate::core::ChartExtra::default(),
                ) {
                    for line in &c.lines {
                        for n in &line.notes {
                            if !n.fake {
                                let (k, et) = match n.kind {
                                    crate::core::NoteKind::Click => (0u8, n.time),
                                    crate::core::NoteKind::Hold { end_time, .. } => (1u8, end_time),
                                    crate::core::NoteKind::Drag => (2u8, n.time),
                                    crate::core::NoteKind::Flick => (3u8, n.time),
                                };
                                notes.push((n.time.max(0.0), et.max(n.time.max(0.0)), k));
                            }
                        }
                    }
                }
            }
            crate::info::ChartFormat::Pec => {
                if let Ok(c) = crate::parse::parse_pec(
                    &String::from_utf8_lossy(&bytes),
                    crate::core::ChartExtra::default(),
                ) {
                    for line in &c.lines {
                        for n in &line.notes {
                            if !n.fake {
                                let (k, et) = match n.kind {
                                    crate::core::NoteKind::Click => (0u8, n.time),
                                    crate::core::NoteKind::Hold { end_time, .. } => (1u8, end_time),
                                    crate::core::NoteKind::Drag => (2u8, n.time),
                                    crate::core::NoteKind::Flick => (3u8, n.time),
                                };
                                notes.push((n.time.max(0.0), et.max(n.time.max(0.0)), k));
                            }
                        }
                    }
                }
            }
            crate::info::ChartFormat::Pbc => {
                let mut r = crate::bin::BinaryReader::new(std::io::Cursor::new(&bytes));
                if let Ok(c) = r.read::<crate::core::Chart>() {
                    for line in &c.lines {
                        for n in &line.notes {
                            if !n.fake {
                                let (k, et) = match n.kind {
                                    crate::core::NoteKind::Click => (0u8, n.time),
                                    crate::core::NoteKind::Hold { end_time, .. } => (1u8, end_time),
                                    crate::core::NoteKind::Drag => (2u8, n.time),
                                    crate::core::NoteKind::Flick => (3u8, n.time),
                                };
                                notes.push((n.time.max(0.0), et.max(n.time.max(0.0)), k));
                            }
                        }
                    }
                }
            }
        }
    }

    notes.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    let mut type_counts = [0u32; 4];
    let mut max_end_t = 0.0f64;
    for &(t0, t1, k) in &notes {
        type_counts[(k as usize).min(3)] += 1;
        if t1 > max_end_t {
            max_end_t = t1;
        }
        if t0 > max_end_t {
            max_end_t = t0;
        }
    }

    let mut chord_notes = 0u32;
    for i in 0..notes.len() {
        let prev_same = i > 0 && (notes[i].0 - notes[i - 1].0).abs() <= 0.002;
        let next_same = i + 1 < notes.len() && (notes[i + 1].0 - notes[i].0).abs() <= 0.002;
        if prev_same || next_same {
            chord_notes += 1;
        }
    }

    let probed_audio_len = std::fs::read(chart_dir.join(&info.music))
        .ok()
        .and_then(|b| {
            sasa::AudioClip::probe_length(b.clone())
                .or_else(|| sasa::AudioClip::new(b).ok().map(|c| c.length()))
        })
        .unwrap_or(0.0);
    let track_length = probed_audio_len.max(max_end_t + 1.0).max(1.0);

    let mut peak_nps = 0u32;
    let mut peak_nps_time = 0.0f64;
    let mut l_idx = 0usize;
    for r_idx in 0..notes.len() {
        while l_idx < r_idx && notes[r_idx].0 - notes[l_idx].0 > 1.0 {
            l_idx += 1;
        }
        let win = (r_idx - l_idx + 1) as u32;
        if win > peak_nps {
            peak_nps = win;
            peak_nps_time = (notes[l_idx].0 + notes[r_idx].0) * 0.5;
        }
    }

    let total_notes = notes.len() as u32;
    let avg_nps = (total_notes as f64 / track_length.max(0.5)) as f32;

    const BINS: usize = 140;
    let bin_sec = (track_length / BINS as f64).max(0.05);
    let mut density_bins = vec![0.0f32; BINS];
    for &(t0, _, _) in &notes {
        let bi = ((t0 / track_length) * BINS as f64).floor().clamp(0.0, (BINS - 1) as f64) as usize;
        density_bins[bi] += (1.0 / bin_sec) as f32;
    }

    let cover_cand = chart_dir.join(&info.illustration);
    let cover_path = cover_cand.exists().then_some(cover_cand);

    TournamentChartBriefing {
        info: info.clone(),
        chart_hash: chart_hash.to_string(),
        cover_path,
        total_notes,
        type_counts,
        chord_notes,
        track_length,
        peak_nps,
        peak_nps_time,
        avg_nps,
        density_bins,
    }
}

pub fn host_tournament_select_chart_from_zip(zip_path: PathBuf) -> Result<String> {
    let raw = std::fs::read(&zip_path)?;
    let mut hasher = Sha256::new();
    hasher.update(&raw);
    let chart_hash = hex::encode(&hasher.finalize()[..12]);
    let chart_dir = mirror_cache_root().join(&chart_hash);
    if !chart_dir.join(".complete").exists() {
        let _ = std::fs::remove_dir_all(&chart_dir);
        std::fs::create_dir_all(&chart_dir)?;
        let file = std::fs::File::open(&zip_path)?;
        let mut archive = zip::ZipArchive::new(file)?;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            if entry.is_dir() {
                continue;
            }
            let Some(clean_rel) = sanitize_rel_path(entry.name()) else {
                continue;
            };
            let out_path = chart_dir.join(clean_rel);
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut out_file = std::fs::File::create(&out_path)?;
            std::io::copy(&mut entry, &mut out_file)?;
        }
        std::fs::write(chart_dir.join(".complete"), b"ok")?;
    }
    let info: ChartInfo = {
        let info_yml = chart_dir.join("info.yml");
        if info_yml.exists() {
            serde_yaml::from_str(&std::fs::read_to_string(&info_yml)?)?
        } else {
            anyhow::bail!("谱面压缩包缺少 info.yml");
        }
    };
    let chart_name = info.name.clone();
    let briefing = parse_tournament_chart_briefing(&chart_dir, &chart_hash, &info);
    let brief_len = briefing.track_length;
    set_tournament_total_notes(briefing.total_notes);
    let cover_opt = briefing.cover_path.clone();
    if let Ok(mut g) = TOURNAMENT_CHART_BRIEFING.get_or_init(|| Mutex::new(None)).lock() {
        *g = Some(briefing);
    }
    if let Ok(mut g) = HOST_TOURNAMENT_CHART.get_or_init(|| Mutex::new(None)).lock() {
        *g = Some((chart_dir.clone(), chart_hash.clone(), info.clone()));
    }
    // Commit previous round's scores if we were sitting on settlement when director picked next chart!
    TOURNAMENT_ROUND_PLAYING.store(false, Ordering::SeqCst);
    let was_in_settlement = TOURNAMENT_IN_SETTLEMENT.swap(false, Ordering::SeqCst);
    if let Ok(mut g) = hub_registry().lock() {
        if was_in_settlement && !g.round_committed {
            g.round_committed = true;
            for s in g.sessions.values_mut() {
                s.base_total_score = s.total_score;
            }
        }
        g.timelines.clear();
        g.round_committed = false;
        for s in g.sessions.values_mut() {
            s.chart_ready = false;
            s.perfect = 0;
            s.good = 0;
            s.bad = 0;
            s.miss = 0;
            s.combo = 0;
            s.max_combo = 0;
            s.live_acc = 100.0;
            s.live_score = 0;
            s.total_score = s.base_total_score;
        }
    }
    HOST_TOURNAMENT_PAUSED.store(false, Ordering::SeqCst);
    HOST_TOURNAMENT_PAUSED_AT_MS.store(0, Ordering::SeqCst);
    HOST_TOURNAMENT_PAUSED_ACC_MS.store(0, Ordering::SeqCst);
    reset_barrier();
    HOST_TOURNAMENT_DELAY_MS.store(compute_tournament_delay_ms(), Ordering::SeqCst);

    // Pop any active EndingScene/GameScene on PC, light up shared artwork, and broadcast SMTC paused at 0:00!
    crate::track_window::clear_active_chart();
    set_preview_cover_path(cover_opt.clone());
    crate::track_window::set_preview_cover(cover_opt.clone());
    crate::smtc::set_paused_track(
        info.name.clone(),
        info.composer.clone(),
        info.level.clone(),
        cover_opt,
        brief_len,
    );
    if let Some(shared) = RECEIVER_SHARED.get() {
        if let Ok(mut g) = shared.lock() {
            g.pending_launch = None;
            g.game_events.push_back(GameSyncEvent::ChartEnd);
        }
    }

    let judge_mode = HOST_TOURNAMENT_JUDGE_MODE.load(Ordering::Relaxed);
    let count = hub_broadcast_cmd(HostCmd::SendChart {
        chart_hash,
        chart_name: chart_name.clone(),
        info,
        chart_dir,
        judge_mode,
    });
    push_toast(format!("已向 {count} 台设备下发赛事谱面《{chart_name}》"), ToastKind::Ok);
    Ok(chart_name)
}

pub fn host_tournament_start_all() -> Result<usize> {
    let Some((chart_dir, _hash, info)) = HOST_TOURNAMENT_CHART
        .get()
        .and_then(|c| c.lock().ok().and_then(|g| g.clone()))
    else {
        anyhow::bail!("尚未选择赛事谱面");
    };
    let clients = list_hub_clients();
    if clients.is_empty() {
        anyhow::bail!("当前没有已连接的设备");
    }
    HOST_TOURNAMENT_PAUSED.store(false, Ordering::SeqCst);
    HOST_TOURNAMENT_PAUSED_AT_MS.store(0, Ordering::SeqCst);
    HOST_TOURNAMENT_PAUSED_ACC_MS.store(0, Ordering::SeqCst);
    TOURNAMENT_IN_SETTLEMENT.store(false, Ordering::SeqCst);
    // Lock tournament broadcast delay at match start; frozen throughout unpaused gameplay!
    let delay_ms = compute_tournament_delay_ms();
    HOST_TOURNAMENT_DELAY_MS.store(delay_ms, Ordering::SeqCst);
    TOURNAMENT_ROUND_PLAYING.store(true, Ordering::SeqCst);
    if let Ok(mut g) = hub_registry().lock() {
        g.timelines.clear();
        g.round_committed = false;
        for s in g.sessions.values_mut() {
            s.perfect = 0;
            s.good = 0;
            s.bad = 0;
            s.miss = 0;
            s.combo = 0;
            s.max_combo = 0;
            s.live_acc = 100.0;
            s.live_score = 0;
            s.total_score = s.base_total_score;
        }
    }
    let target_host_ms = mono_ms() + 1500;
    reset_barrier();
    SYNC_START_LOCAL_MS.store(target_host_ms, Ordering::SeqCst);
    let sent = hub_broadcast_cmd(HostCmd::StartAt { target_host_ms });
    let mut host_cfg = sanitize_host_config(Config::default());
    host_cfg.judge_mode = host_tournament_judge_mode();
    if let Some(shared) = RECEIVER_SHARED.get() {
        if let Ok(mut g) = shared.lock() {
            g.game_events.clear();
            g.transfer_progress = None;
            g.pending_launch = Some((chart_dir, info, host_cfg));
        }
    }
    push_toast(format!("已下发同步开打指令（{sent} 台设备，延迟已锁定 {delay_ms}ms）"), ToastKind::Ok);
    Ok(sent)
}

/// Computes complete tournament settlement data for all seats + detailed track judgements for `requested_slot`,
/// enabling instant 1-frame live player switching on the settlement screen for both PL and PLT!
pub fn compute_tournament_settlement(requested_slot: u8) -> Option<TournamentSettlementSnapshot> {
    let total_notes_global = HOST_TOURNAMENT_TOTAL_NOTES.load(Ordering::Relaxed);
    let is_challenge = host_tournament_judge_mode() == crate::config::JudgeMode::Challenge;
    let g = hub_registry().lock().ok()?;
    if g.sessions.is_empty() {
        return None;
    }

    let mut sessions_sorted: Vec<&ClientSessionInfo> = g.sessions.values().collect();
    sessions_sorted.sort_by_key(|s| s.slot);

    let effective_slot = if sessions_sorted.iter().any(|s| s.slot == requested_slot) {
        requested_slot
    } else {
        sessions_sorted[0].slot
    };

    let track_length = if g.chart_track_length > 0.5 {
        g.chart_track_length
    } else {
        get_tournament_chart_briefing()
            .map(|b| b.track_length)
            .unwrap_or(180.0)
    };

    let mut players: Vec<TournamentPlayerSettlement> = Vec::with_capacity(sessions_sorted.len());
    let mut active_track_judgements: Vec<(f64, u8, f64, bool, u8)> = Vec::new();

    for sess in &sessions_sorted {
        let mut counts = [0u32; 4];
        let mut early_kind = [0u32; 4];
        let mut late_kind = [0u32; 4];
        let mut combo = 0u32;
        let mut max_combo = 0u32;
        let mut timed_diffs_ms: Vec<f64> = Vec::new();

        if let Some(tl) = g.timelines.get(&sess.slot) {
            for &(_ts, ref ev) in &tl.judgements {
                match *ev {
                    MirrorJudgeEvent::HoldStart {
                        time,
                        line_id,
                        note_id,
                        perfect,
                    } => {
                        let note_time = g
                            .chart_note_meta
                            .get(line_id as usize)
                            .and_then(|l| l.get(note_id as usize))
                            .map(|&(nt, _)| nt)
                            .unwrap_or(time);
                        let hdiff = (time - note_time).clamp(-0.5, 0.5);
                        let k = if perfect { 0usize } else { 1usize };
                        if hdiff < 0.0 {
                            early_kind[k] += 1;
                        } else if hdiff > 0.0 {
                            late_kind[k] += 1;
                        }
                        timed_diffs_ms.push(hdiff * 1000.0);
                        if sess.slot == effective_slot {
                            active_track_judgements.push((time, k as u8, hdiff, true, 1));
                        }
                    }
                    MirrorJudgeEvent::Judged {
                        time,
                        line_id,
                        note_id,
                        kind,
                        diff,
                    } => {
                        let k = (kind as usize).min(3);
                        counts[k] += 1;
                        if k <= 1 {
                            combo += 1;
                            if combo > max_combo {
                                max_combo = combo;
                            }
                        } else {
                            combo = 0;
                        }
                        let lane = g
                            .chart_note_meta
                            .get(line_id as usize)
                            .and_then(|l| l.get(note_id as usize))
                            .map(|&(_, ln)| ln)
                            .unwrap_or(0);
                        let has_timed_diff = lane == 0 && k <= 2;
                        if has_timed_diff {
                            if diff < 0.0 {
                                early_kind[k] += 1;
                            } else if diff > 0.0 {
                                late_kind[k] += 1;
                            }
                            timed_diffs_ms.push(diff * 1000.0);
                        }
                        if sess.slot == effective_slot {
                            let d = if lane != 0 && kind != 3 { f64::NAN } else { diff };
                            active_track_judgements.push((time, kind, d, false, lane));
                        }
                    }
                }
            }
        } else {
            counts = [sess.perfect, sess.good, sess.bad, sess.miss];
            max_combo = sess.max_combo;
        }

        let judged_sum = counts[0] + counts[1] + counts[2] + counts[3];
        let num_of_notes = total_notes_global.max(judged_sum).max(1);
        if num_of_notes > judged_sum {
            counts[3] += num_of_notes - judged_sum;
        }
        max_combo = max_combo.max(sess.max_combo).min(num_of_notes);

        let acc = (counts[0] as f64 + counts[1] as f64 * 0.65) / num_of_notes as f64;
        let score = if counts[0] == num_of_notes {
            1_000_000
        } else if is_challenge {
            (acc * 1_000_000.0).round().clamp(0.0, 1_000_000.0) as u32
        } else {
            let combo_part = (max_combo as f64 / num_of_notes as f64) * 100_000.0;
            (acc * 900_000.0 + combo_part).round().clamp(0.0, 1_000_000.0) as u32
        };

        let (avg_ms, std_ms) = if timed_diffs_ms.is_empty() {
            (0.0f32, 0.0f32)
        } else {
            let n = timed_diffs_ms.len() as f64;
            let mean = timed_diffs_ms.iter().sum::<f64>() / n;
            let var = timed_diffs_ms
                .iter()
                .map(|&v| {
                    let d = v - mean;
                    d * d
                })
                .sum::<f64>()
                / n;
            (mean as f32, var.max(0.0).sqrt() as f32)
        };

        let early = early_kind[0] + early_kind[1] + early_kind[2];
        let late = late_kind[0] + late_kind[1] + late_kind[2];
        let total_score = if g.round_committed {
            sess.total_score.max(score as u64)
        } else {
            sess.base_total_score + score as u64
        };

        players.push(TournamentPlayerSettlement {
            slot: sess.slot,
            seat: (b'A' + (sess.slot % 26)) as char,
            peer_ip: sess.peer_ip.clone(),
            player_name: sess.player_name.clone(),
            score,
            accuracy: acc,
            max_combo,
            num_of_notes,
            counts,
            early_kind,
            late_kind,
            early,
            late,
            std_ms,
            avg_ms,
            total_score,
            round_rank: 1,
            total_rank: 1,
            gap_to_first: 0,
        });
    }

    // Rank by this round's score desc -> accuracy desc -> std_ms asc -> slot asc
    let mut round_order: Vec<usize> = (0..players.len()).collect();
    round_order.sort_by(|&a, &b| {
        players[b]
            .score
            .cmp(&players[a].score)
            .then_with(|| {
                players[b]
                    .accuracy
                    .partial_cmp(&players[a].accuracy)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| {
                players[a]
                    .std_ms
                    .partial_cmp(&players[b].std_ms)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| players[a].slot.cmp(&players[b].slot))
    });
    let best_round_score = round_order.first().map(|&i| players[i].score).unwrap_or(0);
    for (rk, &idx) in round_order.iter().enumerate() {
        players[idx].round_rank = rk + 1;
        players[idx].gap_to_first = best_round_score.saturating_sub(players[idx].score);
    }

    let mut total_order: Vec<usize> = (0..players.len()).collect();
    total_order.sort_by(|&a, &b| {
        players[b]
            .total_score
            .cmp(&players[a].total_score)
            .then_with(|| players[a].slot.cmp(&players[b].slot))
    });
    for (rk, &idx) in total_order.iter().enumerate() {
        players[idx].total_rank = rk + 1;
    }

    let standings: Vec<TournamentPlayerSettlement> =
        round_order.into_iter().map(|i| players[i].clone()).collect();
    let active = standings
        .iter()
        .find(|p| p.slot == effective_slot)
        .cloned()
        .unwrap_or_else(|| standings[0].clone());

    Some(TournamentSettlementSnapshot {
        active_slot: active.slot,
        active,
        standings,
        track_length,
        active_track_judgements,
    })
}

static HUB_REGISTRY: OnceCell<Mutex<HubRegistry>> = OnceCell::new();

fn hub_registry() -> &'static Mutex<HubRegistry> {
    HUB_REGISTRY.get_or_init(|| Mutex::new(HubRegistry::default()))
}

pub fn set_hub_max_clients(max: usize) {
    if let Ok(mut g) = hub_registry().lock() {
        g.max_clients = max.clamp(1, 16);
    }
}

pub fn get_hub_max_clients() -> usize {
    hub_registry().lock().map(|g| g.max_clients).unwrap_or(1)
}

pub fn set_active_hub_slot(slot: u8) {
    if let Ok(mut g) = hub_registry().lock() {
        g.active_slot = slot;
    }
}

pub fn get_active_hub_slot() -> u8 {
    hub_registry().lock().map(|g| g.active_slot).unwrap_or(0)
}

pub fn list_hub_clients() -> Vec<ClientSessionInfo> {
    if let Ok(g) = hub_registry().lock() {
        let mut out: Vec<_> = g.sessions.values().cloned().collect();
        out.sort_by_key(|s| s.slot);
        out
    } else {
        Vec::new()
    }
}

/// Returns per-device tournament state sampled at the delayed broadcast playback time
/// `T_play = T_host - (max_rtt * 2 + 50ms)` so PLM stays 100% in sync with PL, PLT, and audio.
/// PLD continues to call `list_hub_clients()` to show zero-delay live telemetry.
pub fn list_hub_clients_delayed() -> Vec<ClientSessionInfo> {
    let delayed_t = tournament_host_clock_sec().flatten();
    if let Ok(g) = hub_registry().lock() {
        let mut out: Vec<_> = g.sessions.values().cloned().collect();
        out.sort_by_key(|s| s.slot);
        if let Some(t_play) = delayed_t {
            for c in &mut out {
                if let Some(tl) = g.timelines.get(&c.slot) {
                    let idx = tl.snapshots.partition_point(|(ts, _)| *ts <= t_play);
                    if idx > 0 {
                        let snap = tl.snapshots[idx - 1].1;
                        c.live_acc = snap.live_acc;
                        c.live_score = snap.live_score;
                        c.combo = snap.combo;
                        c.total_score = snap.total_score;
                    } else {
                        c.live_acc = 100.0;
                        c.live_score = 0;
                        c.combo = 0;
                        c.total_score = c.base_total_score;
                    }
                }
            }
        }
        out
    } else {
        Vec::new()
    }
}

/// Returns all judgements for `slot` with event time `<= t_play` (used for instant 1-frame camera switch).
pub fn get_slot_judgements_up_to(slot: u8, t_play: f64) -> (usize, Vec<MirrorJudgeEvent>) {
    if let Ok(g) = hub_registry().lock() {
        if let Some(tl) = g.timelines.get(&slot) {
            let mut out = Vec::new();
            let mut count = 0usize;
            for (ts, ev) in &tl.judgements {
                if *ts <= t_play {
                    out.push(ev.clone());
                    count += 1;
                } else {
                    break;
                }
            }
            return (count, out);
        }
    }
    (0, Vec::new())
}

/// Returns newly-due judgements for `slot` starting from `cursor` up to `t_play`.
pub fn get_slot_judgements_from(slot: u8, cursor: usize, t_play: f64) -> (usize, Vec<MirrorJudgeEvent>) {
    if let Ok(g) = hub_registry().lock() {
        if let Some(tl) = g.timelines.get(&slot) {
            let start = cursor.min(tl.judgements.len());
            let mut out = Vec::new();
            let mut next = start;
            for (ts, ev) in &tl.judgements[start..] {
                if *ts <= t_play {
                    out.push(ev.clone());
                    next += 1;
                } else {
                    break;
                }
            }
            return (next, out);
        }
    }
    (cursor, Vec::new())
}

/// Returns the touch points recorded for `slot` at the delayed broadcast timestamp `t_play`.
pub fn get_slot_touches_at(slot: u8, t_play: f64) -> Vec<(f32, f32)> {
    if let Ok(g) = hub_registry().lock() {
        if let Some(tl) = g.timelines.get(&slot) {
            let mut best: Option<&Vec<(f32, f32)>> = None;
            for (ts, touches) in &tl.touches {
                if *ts <= t_play {
                    best = Some(touches);
                } else {
                    break;
                }
            }
            if let Some(t) = best {
                return t.clone();
            }
        }
    }
    Vec::new()
}

fn hub_register_client(
    client_id: String,
    device: String,
    player_name: String,
    peer_ip: String,
    screen_w: u32,
    screen_h: u32,
    slot_hint: Option<u8>,
    cmd_tx: mpsc::Sender<HostCmd>,
) -> Option<(u8, bool)> {
    let mut g = hub_registry().lock().ok()?;
    if let Some(existing) = g.sessions.get_mut(&client_id) {
        existing.device = device;
        existing.player_name = player_name;
        existing.peer_ip = peer_ip;
        existing.screen_w = screen_w;
        existing.screen_h = screen_h;
        existing.connected_at_ms = mono_ms();
        let slot = existing.slot;
        g.senders.insert(client_id, cmd_tx);
        return Some((slot, g.max_clients > 1));
    }
    if g.sessions.len() >= g.max_clients {
        return None;
    }
    let used_slots: Vec<u8> = g.sessions.values().map(|s| s.slot).collect();
    let slot = slot_hint
        .filter(|&s| (s as usize) < g.max_clients && !used_slots.contains(&s))
        .or_else(|| (0..g.max_clients as u8).find(|s| !used_slots.contains(s)))?;
    let hub_mode = g.max_clients > 1;
    g.senders.insert(client_id.clone(), cmd_tx);
    g.sessions.insert(
        client_id.clone(),
        ClientSessionInfo {
            client_id,
            slot,
            device,
            player_name,
            peer_ip,
            screen_w,
            screen_h,
            status: None,
            status_tag: None,
            chart_ready: false,
            connected_at_ms: mono_ms(),
            perfect: 0,
            good: 0,
            bad: 0,
            miss: 0,
            combo: 0,
            max_combo: 0,
            live_acc: 100.0,
            live_score: 0,
            base_total_score: 0,
            total_score: 0,
            rtt_ms: None,
        },
    );
    if g.sessions.len() == 1 {
        g.active_slot = slot;
    }
    Some((slot, hub_mode))
}

fn hub_unregister_client(client_id: &str) {
    if let Ok(mut g) = hub_registry().lock() {
        g.sessions.remove(client_id);
        g.senders.remove(client_id);
        if !g.sessions.values().any(|s| s.slot == g.active_slot) {
            if let Some(first) = g.sessions.values().min_by_key(|s| s.slot) {
                g.active_slot = first.slot;
            } else {
                g.active_slot = 0;
            }
        }
    }
}

fn hub_update_client(client_id: &str, f: impl FnOnce(&mut ClientSessionInfo)) {
    if let Ok(mut g) = hub_registry().lock() {
        if let Some(s) = g.sessions.get_mut(client_id) {
            f(s);
        }
    }
}

pub fn mono_ms() -> u64 {
    MONO_EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

pub fn is_sync_start_ready() -> bool {
    let target = SYNC_START_LOCAL_MS.load(Ordering::SeqCst);
    target > 0 && mono_ms() >= target
}

pub fn sync_start_remaining_ms() -> Option<u64> {
    let target = SYNC_START_LOCAL_MS.load(Ordering::SeqCst);
    if target == 0 {
        return None;
    }
    let now = mono_ms();
    Some(target.saturating_sub(now))
}

/// Authoritative host playback clock for Tournament Mode (`mono_ms - (target_host_ms + delay)`),
/// where `delay = max_global_rtt_ms * 2 + 50ms`.
/// Returns:
/// - `None` if no synchronized tournament start has been issued yet
/// - `Some(None)` while waiting before the delayed start moment
/// - `Some(Some(t_sec))` once the unified delayed timeline is running
pub fn tournament_host_clock_sec() -> Option<Option<f64>> {
    let target = SYNC_START_LOCAL_MS.load(Ordering::SeqCst);
    if target == 0 {
        return None;
    }
    if HOST_TOURNAMENT_PAUSED.load(Ordering::Relaxed) {
        let elapsed_ms = HOST_TOURNAMENT_PAUSED_ELAPSED_MS.load(Ordering::Relaxed);
        return if elapsed_ms < 0 {
            Some(None)
        } else {
            Some(Some(elapsed_ms as f64 / 1000.0))
        };
    }
    // Use strictly locked `HOST_TOURNAMENT_DELAY_MS` during active gameplay!
    let delay_ms = HOST_TOURNAMENT_DELAY_MS.load(Ordering::Relaxed).max(50);
    let start_ms = target.saturating_add(delay_ms);
    let acc_pause = HOST_TOURNAMENT_PAUSED_ACC_MS.load(Ordering::Relaxed);
    let adj_now = mono_ms().saturating_sub(acc_pause);
    if adj_now < start_ms {
        Some(None)
    } else {
        Some(Some((adj_now - start_ms) as f64 / 1000.0))
    }
}

#[cfg(windows)]
pub fn read_text_from_clipboard() -> Option<String> {
    use std::ffi::c_void;
    const CF_UNICODETEXT: u32 = 13;
    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd: *mut c_void) -> i32;
        fn GetClipboardData(format: u32) -> *mut c_void;
        fn CloseClipboard() -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalLock(mem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(mem: *mut c_void) -> i32;
    }
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        let h = GetClipboardData(CF_UNICODETEXT);
        let mut res = None;
        if !h.is_null() {
            let ptr = GlobalLock(h) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                while *ptr.add(len) != 0 && len < 4096 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                res = Some(String::from_utf16_lossy(slice));
                GlobalUnlock(h);
            }
        }
        CloseClipboard();
        res
    }
}

#[cfg(not(windows))]
pub fn read_text_from_clipboard() -> Option<String> {
    None
}

#[cfg(windows)]
pub fn copy_text_to_clipboard(text: &str) {
    use std::ffi::c_void;
    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;
    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd: *mut c_void) -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(format: u32, mem: *mut c_void) -> *mut c_void;
        fn CloseClipboard() -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalLock(mem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(mem: *mut c_void) -> i32;
    }
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * 2;
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) != 0 {
            EmptyClipboard();
            let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if !hmem.is_null() {
                let ptr = GlobalLock(hmem) as *mut u16;
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                    GlobalUnlock(hmem);
                    SetClipboardData(CF_UNICODETEXT, hmem);
                }
            }
            CloseClipboard();
        }
    }
}

#[cfg(not(windows))]
pub fn copy_text_to_clipboard(_text: &str) {}

pub const VCAM_UDP_URL: &str = "udp://127.0.0.1:29490?fifo_size=5000000&overrun_nonfatal=1";
pub const TAP_STREAM_UDP_URL: &str = "udp://127.0.0.1:29491?fifo_size=5000000&overrun_nonfatal=1";

#[derive(Clone, Debug)]
pub struct VirtualCamConfig {
    pub enabled: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl Default for VirtualCamConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            width: 1536,
            height: 880,
            fps: 30,
        }
    }
}

static VIRTUAL_CAM_CFG: OnceCell<Mutex<VirtualCamConfig>> = OnceCell::new();

pub fn get_virtual_cam_config() -> VirtualCamConfig {
    VIRTUAL_CAM_CFG
        .get_or_init(|| Mutex::new(VirtualCamConfig::default()))
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

pub fn update_virtual_cam_config(f: impl FnOnce(&mut VirtualCamConfig)) {
    let cell = VIRTUAL_CAM_CFG.get_or_init(|| Mutex::new(VirtualCamConfig::default()));
    if let Ok(mut g) = cell.lock() {
        f(&mut g);
    }
}

fn set_peer_status(status: Option<String>) {
    let cell = PEER_STATUS.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = cell.lock() {
        *g = status;
    }
}

fn set_peer_status_tag(tag: Option<String>) {
    let cell = PEER_STATUS_TAG.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = cell.lock() {
        *g = tag;
    }
}

pub fn get_peer_status() -> Option<String> {
    PEER_STATUS
        .get()
        .and_then(|c| c.lock().ok().and_then(|g| g.clone()))
}

pub fn get_peer_status_tag() -> Option<String> {
    PEER_STATUS_TAG
        .get()
        .and_then(|c| c.lock().ok().and_then(|g| g.clone()))
}

fn set_preview_cover_path(path: Option<PathBuf>) {
    let cell = PREVIEW_COVER_PATH.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = cell.lock() {
        *g = path;
    }
    PREVIEW_COVER_VER.fetch_add(1, Ordering::SeqCst);
}

pub fn get_preview_cover_path() -> Option<PathBuf> {
    PREVIEW_COVER_PATH
        .get()
        .and_then(|c| c.lock().ok().and_then(|g| g.clone()))
}

pub fn get_preview_cover_ver() -> u64 {
    PREVIEW_COVER_VER.load(Ordering::Relaxed)
}

pub fn reset_barrier() {
    TABLET_CHART_READY.store(false, Ordering::SeqCst);
    PC_CHART_READY.store(false, Ordering::SeqCst);
    HOST_SEND_READY.store(false, Ordering::SeqCst);
    SYNC_START_LOCAL_MS.store(0, Ordering::SeqCst);
    TIME_SYNC_REQUESTED.store(false, Ordering::SeqCst);
}

pub fn notify_tablet_chart_ready() {
    if !sender_enabled() {
        return;
    }
    TABLET_CHART_READY.store(true, Ordering::SeqCst);
    let _ = init_sender().try_send(SenderCmd::GameMsg(ClientMsg::ChartReady));
}

pub fn host_audio_offload() -> bool {
    HOST_AUDIO_OFFLOAD.load(Ordering::Relaxed)
}

pub fn host_shader_offload() -> bool {
    HOST_SHADER_OFFLOAD.load(Ordering::Relaxed)
}

pub fn toggle_host_audio_offload() -> bool {
    let next = !HOST_AUDIO_OFFLOAD.load(Ordering::SeqCst);
    HOST_AUDIO_OFFLOAD.store(next, Ordering::SeqCst);
    HOST_SEND_OFFLOAD.store(true, Ordering::SeqCst);
    next
}

pub fn toggle_host_shader_offload() -> bool {
    let next = !HOST_SHADER_OFFLOAD.load(Ordering::SeqCst);
    HOST_SHADER_OFFLOAD.store(next, Ordering::SeqCst);
    HOST_SEND_OFFLOAD.store(true, Ordering::SeqCst);
    next
}

/// True on tablet ONLY when actively connected to PC host and audio offload is enabled.
pub fn tablet_audio_offload_active() -> bool {
    sender_enabled() && get_connected_peer().is_some() && TABLET_AUDIO_OFFLOAD.load(Ordering::Relaxed)
}

/// True on tablet ONLY when actively connected to PC host and shader offload is enabled.
static LOCAL_SCREEN_SIZE: AtomicU64 = AtomicU64::new(0);
static PEER_SCREEN_SIZE: AtomicU64 = AtomicU64::new(0);

pub fn set_local_screen_size(w: u32, h: u32) {
    if w >= 320 && h >= 240 {
        LOCAL_SCREEN_SIZE.store(((w as u64) << 32) | (h as u64), Ordering::Relaxed);
    }
}

pub fn get_local_screen_size() -> (u32, u32) {
    let packed = LOCAL_SCREEN_SIZE.load(Ordering::Relaxed);
    ((packed >> 32) as u32, (packed & 0xffff_ffff) as u32)
}

fn set_peer_screen_size(w: u32, h: u32) {
    if w >= 320 && h >= 240 {
        PEER_SCREEN_SIZE.store(((w as u64) << 32) | (h as u64), Ordering::Relaxed);
    }
}

pub fn get_peer_screen_size() -> (u32, u32) {
    let packed = PEER_SCREEN_SIZE.load(Ordering::Relaxed);
    let w = (packed >> 32) as u32;
    let h = (packed & 0xffff_ffff) as u32;
    if w >= 320 && h >= 240 {
        (w, h)
    } else {
        (1920, 1080)
    }
}

pub fn host_shader_offload_enabled() -> bool {
    HOST_SHADER_OFFLOAD.load(Ordering::Relaxed)
}

#[cfg(not(any(target_os = "android", target_env = "ohos", target_arch = "wasm32")))]
static HOST_OFFLOAD_ENC_TX: OnceCell<SyncSender<(f64, u32, u32, Vec<u8>)>> = OnceCell::new();

#[cfg(not(any(target_os = "android", target_env = "ohos", target_arch = "wasm32")))]
static HOST_OFFLOAD_OUT_Q: OnceCell<Mutex<VecDeque<Vec<u8>>>> = OnceCell::new();

#[cfg(not(any(target_os = "android", target_env = "ohos", target_arch = "wasm32")))]
fn host_offload_out_q() -> &'static Mutex<VecDeque<Vec<u8>>> {
    HOST_OFFLOAD_OUT_Q.get_or_init(|| Mutex::new(VecDeque::new()))
}

#[cfg(not(any(target_os = "android", target_env = "ohos", target_arch = "wasm32")))]
pub fn submit_host_offload_bg_rgba(pts: f64, width: u32, height: u32, rgba: Vec<u8>) {
    if !HOST_SHADER_OFFLOAD.load(Ordering::Relaxed) {
        return;
    }
    let tx = HOST_OFFLOAD_ENC_TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<(f64, u32, u32, Vec<u8>)>(2);
        let _ = thread::Builder::new()
            .name("phira-offload-enc".to_string())
            .spawn(move || {
                while let Ok((pts, w, h, rgba)) = rx.recv() {
                    let w_us = w as usize;
                    let h_us = h as usize;
                    if rgba.len() < w_us * h_us * 4 {
                        continue;
                    }
                    // Flip Y (OpenGL bottom-up -> top-down) & strip alpha -> RGB
                    let mut rgb = vec![0u8; w_us * h_us * 3];
                    for y in 0..h_us {
                        let src_row = &rgba[(h_us - 1 - y) * w_us * 4..(h_us - y) * w_us * 4];
                        let dst_row = &mut rgb[y * w_us * 3..(y + 1) * w_us * 3];
                        for x in 0..w_us {
                            dst_row[x * 3] = src_row[x * 4];
                            dst_row[x * 3 + 1] = src_row[x * 4 + 1];
                            dst_row[x * 3 + 2] = src_row[x * 4 + 2];
                        }
                    }
                    let mut payload = Vec::with_capacity(16 + 40960);
                    payload.extend_from_slice(&pts.to_le_bytes());
                    payload.extend_from_slice(&w.to_le_bytes());
                    payload.extend_from_slice(&h.to_le_bytes());
                    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut payload, 90);
                    if enc.encode(&rgb, w, h, image::ExtendedColorType::Rgb8).is_ok() {
                        if let Ok(mut q) = host_offload_out_q().lock() {
                            while q.len() >= 4 {
                                q.pop_front();
                            }
                            q.push_back(payload);
                        }
                    }
                }
            });
        tx
    });
    let _ = tx.try_send((pts, width, height, rgba));
}

#[cfg(any(target_os = "android", target_env = "ohos", target_arch = "wasm32"))]
pub fn submit_host_offload_bg_rgba(_pts: f64, _width: u32, _height: u32, _rgba: Vec<u8>) {}

struct OffloadBgFrame {
    pts: f64,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

static TABLET_OFFLOAD_DEC_TX: OnceCell<SyncSender<Vec<u8>>> = OnceCell::new();
static TABLET_OFFLOAD_BG_RING: OnceCell<Mutex<VecDeque<OffloadBgFrame>>> = OnceCell::new();

fn tablet_offload_ring() -> &'static Mutex<VecDeque<OffloadBgFrame>> {
    TABLET_OFFLOAD_BG_RING.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn enqueue_tablet_offload_bg_jpeg(payload: Vec<u8>) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let tx = TABLET_OFFLOAD_DEC_TX.get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(4);
            let _ = thread::Builder::new()
                .name("phira-offload-dec".to_string())
                .spawn(move || {
                    while let Ok(payload) = rx.recv() {
                        if payload.len() <= 16 {
                            continue;
                        }
                        let pts = f64::from_le_bytes(payload[0..8].try_into().unwrap());
                        let w = u32::from_le_bytes(payload[8..12].try_into().unwrap());
                        let h = u32::from_le_bytes(payload[12..16].try_into().unwrap());
                        if let Ok(img) = image::load_from_memory_with_format(&payload[16..], image::ImageFormat::Jpeg) {
                            let rgba = img.to_rgba8();
                            if rgba.width() == w && rgba.height() == h {
                                if let Ok(mut ring) = tablet_offload_ring().lock() {
                                    while ring.len() >= 30 {
                                        ring.pop_front();
                                    }
                                    ring.push_back(OffloadBgFrame {
                                        pts,
                                        width: w,
                                        height: h,
                                        rgba: rgba.into_raw(),
                                    });
                                }
                            }
                        }
                    }
                });
            tx
        });
        let _ = tx.try_send(payload);
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = payload;
    }
}

pub fn clear_tablet_offload_bg() {
    if let Ok(mut ring) = tablet_offload_ring().lock() {
        ring.clear();
    }
}

pub fn take_tablet_offload_bg_for_time(now: f64) -> Option<(u32, u32, Vec<u8>)> {
    let mut ring = tablet_offload_ring().lock().ok()?;
    let mut picked: Option<OffloadBgFrame> = None;
    while let Some(front) = ring.front() {
        if front.pts <= now + 0.025 {
            picked = ring.pop_front();
        } else {
            break;
        }
    }
    picked.map(|f| (f.width, f.height, f.rgba))
}

pub fn tablet_shader_offload_active() -> bool {
    sender_enabled() && get_connected_peer().is_some() && TABLET_SHADER_OFFLOAD.load(Ordering::Relaxed)
}

pub fn is_pc_chart_ready() -> bool {
    PC_CHART_READY.load(Ordering::SeqCst)
}

pub fn notify_pc_chart_ready() {
    if !receiver_enabled() {
        return;
    }
    PC_CHART_READY.store(true, Ordering::SeqCst);
    HOST_SEND_READY.store(true, Ordering::SeqCst);
}

pub fn is_tablet_chart_ready() -> bool {
    TABLET_CHART_READY.load(Ordering::SeqCst)
}

pub fn send_ending_action(action: u8) {
    if !sender_enabled() {
        return;
    }
    let _ = init_sender().try_send(SenderCmd::GameMsg(ClientMsg::EndingAction { action }));
}

pub fn take_ending_action() -> Option<u8> {
    let v = ENDING_ACTION.swap(0, Ordering::SeqCst);
    if v == 0 {
        None
    } else {
        Some(v)
    }
}

pub fn send_chart_preview(
    name: &str,
    composer: &str,
    charter: &str,
    illustrator: &str,
    level: &str,
    difficulty: Option<f32>,
    id: Option<i32>,
) {
    if !sender_enabled() {
        return;
    }
    // Clear LAST_SENT_STATUS so leaving SongScene back to LibraryPage always re-sends "正在选取谱面"!
    if let Some(cell) = LAST_SENT_STATUS.get() {
        if let Ok(mut g) = cell.lock() {
            g.clear();
        }
    }
    let _ = init_sender().try_send(SenderCmd::GameMsg(ClientMsg::ChartPreview {
        name: name.to_string(),
        composer: composer.to_string(),
        charter: charter.to_string(),
        illustrator: illustrator.to_string(),
        level: level.to_string(),
        difficulty,
        id,
    }));
}

pub fn get_peer_chart_preview() -> Option<PeerChartPreview> {
    PEER_CHART_PREVIEW
        .get()
        .and_then(|c| c.lock().ok().and_then(|g| g.clone()))
}

fn set_peer_chart_preview(preview: Option<PeerChartPreview>) {
    if let Ok(mut g) = PEER_CHART_PREVIEW.get_or_init(|| Mutex::new(None)).lock() {
        *g = preview;
    }
}

pub fn send_chart_preview_cover(jpeg: Vec<u8>) {
    if !sender_enabled() || jpeg.is_empty() {
        return;
    }
    use base64::Engine as _;
    let jpeg_b64 = base64::engine::general_purpose::STANDARD.encode(jpeg);
    let _ = init_sender().try_send(SenderCmd::GameMsg(ClientMsg::ChartPreviewCover { jpeg_b64 }));
}

pub fn send_status(status: impl Into<String>) {
    if !sender_enabled() {
        return;
    }
    let s = status.into();
    let cell = LAST_SENT_STATUS.get_or_init(|| Mutex::new(String::new()));
    if let Ok(mut g) = cell.lock() {
        if *g == s {
            return;
        }
        *g = s.clone();
    }
    let _ = init_sender().try_send(SenderCmd::GameMsg(ClientMsg::StatusUpdate { status: s }));
}

pub(crate) fn push_toast(msg: impl Into<String>, kind: ToastKind) {
    let q = TOAST_QUEUE.get_or_init(|| Mutex::new(VecDeque::new()));
    if let Ok(mut guard) = q.lock() {
        guard.push_back((msg.into(), kind));
    }
}

pub fn poll_global_toasts() {
    let Some(q) = TOAST_QUEUE.get() else {
        return;
    };
    let Ok(mut guard) = q.lock() else {
        return;
    };
    while let Some((msg, kind)) = guard.pop_front() {
        let builder = show_message(msg).duration(3.2);
        match kind {
            ToastKind::Info => {
                let _ = builder;
            }
            ToastKind::Ok => {
                let _ = builder.ok();
            }
            ToastKind::Warn => {
                let _ = builder.warn();
            }
        }
    }
}

fn set_connected_peer(peer: Option<String>) {
    let disconnected = peer.is_none();
    let cell = CONNECTED_PEER.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = cell.lock() {
        *guard = peer;
    }
    if disconnected {
        set_peer_chart_preview(None);
    }
}

pub fn get_connected_peer() -> Option<String> {
    CONNECTED_PEER
        .get()
        .and_then(|c| c.lock().ok().and_then(|g| g.clone()))
}

pub fn set_in_game_scene(in_game: bool) {
    IN_GAME_SCENE.store(in_game, Ordering::Relaxed);
}

pub fn is_in_game_scene() -> bool {
    IN_GAME_SCENE.load(Ordering::Relaxed)
}

pub fn sender_enabled() -> bool {
    #[cfg(feature = "client")]
    {
        true
    }
    #[cfg(not(feature = "client"))]
    {
        false
    }
}

pub fn receiver_enabled() -> bool {
    #[cfg(any(feature = "server", target_arch = "wasm32"))]
    {
        true
    }
    #[cfg(not(any(feature = "server", target_arch = "wasm32")))]
    {
        false
    }
}

pub fn ensure_started() {
    if receiver_enabled() {
        init_receiver();
    } else if sender_enabled() {
        let _ = init_sender();
    }
}

pub fn render_sender_hud(ui: &mut Ui) {
    if !sender_enabled() || is_in_game_scene() {
        return;
    }
    let (label, color) = if let Some(peer) = get_connected_peer() {
        (format!("已连接到 {peer}"), Color::from_rgba(80, 235, 130, 235))
    } else {
        ("等待连接".to_string(), Color::from_rgba(255, 200, 90, 235))
    };
    let x = -0.97;
    let y = -ui.top + 0.025;
    let tr = ui.text(&label).pos(x, y).size(0.32).measure();
    ui.fill_rect(tr.feather(0.012), semi_black(0.55));
    ui.text(label).pos(x, y).size(0.32).color(color).draw();
}

// ==================== HOST AUDIO PREFS & CUSTOM CPAL BACKEND ====================

#[derive(Clone, Serialize, Deserialize)]
pub struct HostAudioPrefs {
    pub music_volume: f32,
    pub sfx_volume: f32,
    pub output_device: Option<String>,
}

impl Default for HostAudioPrefs {
    fn default() -> Self {
        Self {
            music_volume: 1.0,
            sfx_volume: 0.8,
            output_device: None,
        }
    }
}

static HOST_AUDIO_PREFS: OnceCell<Mutex<HostAudioPrefs>> = OnceCell::new();

fn host_audio_prefs_path() -> PathBuf {
    let p = PathBuf::from("cache");
    let _ = std::fs::create_dir_all(&p);
    p.join("mirror_host_audio.json")
}

fn get_host_audio_prefs_lock() -> &'static Mutex<HostAudioPrefs> {
    HOST_AUDIO_PREFS.get_or_init(|| {
        let loaded = std::fs::read_to_string(host_audio_prefs_path())
            .ok()
            .and_then(|s| serde_json::from_str::<HostAudioPrefs>(&s).ok())
            .unwrap_or_default();
        Mutex::new(loaded)
    })
}

pub fn get_host_audio_prefs() -> HostAudioPrefs {
    get_host_audio_prefs_lock()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

fn update_host_audio_prefs(f: impl FnOnce(&mut HostAudioPrefs)) {
    if let Ok(mut g) = get_host_audio_prefs_lock().lock() {
        f(&mut g);
        if let Ok(json) = serde_json::to_string_pretty(&*g) {
            let _ = std::fs::write(host_audio_prefs_path(), json);
        }
    }
}

pub fn set_host_audio_prefs(f: impl FnOnce(&mut HostAudioPrefs)) {
    update_host_audio_prefs(f);
}

pub fn get_local_lan_ip() -> String {
    local_lan_ip()
}

pub fn get_valid_lan_ips() -> Vec<(String, String)> {
    list_valid_lan_ips()
}

#[cfg(any(target_os = "android", target_env = "ohos", target_arch = "wasm32"))]
pub fn list_output_audio_devices() -> Vec<String> {
    Vec::new()
}

#[cfg(not(any(target_os = "android", target_env = "ohos", target_arch = "wasm32")))]
pub fn list_output_audio_devices() -> Vec<String> {
    use cpal::traits::{DeviceTrait, HostTrait};
    let host = cpal::default_host();
    let mut names = Vec::new();
    if let Ok(devices) = host.output_devices() {
        for dev in devices {
            if let Ok(name) = dev.name() {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    names
}

#[cfg(not(any(target_os = "android", target_env = "ohos", target_arch = "wasm32")))]
pub fn create_host_audio_manager(config: &Config) -> Result<sasa::AudioManager> {
    use sasa::backend::cpal::*;
    let prefs = get_host_audio_prefs();
    sasa::AudioManager::new(CpalBackend::new(CpalSettings {
        preferred_sample_rate: config.preferred_sample_rate,
        buffer_size: config.audio_buffer_size,
        device_name: prefs.output_device,
    }))
}

// ==================== SENDER (Tablet / OHOS) ====================

enum SenderCmd {
    LaunchChart {
        chart_dir: Option<PathBuf>,
        info: Box<ChartInfo>,
        config: Box<Config>,
    },
    FastFrame(Vec<u8>),
    GameMsg(ClientMsg),
}

static SENDER_TX: OnceCell<SyncSender<SenderCmd>> = OnceCell::new();
static LAST_FRAME_SENT: OnceCell<Mutex<(Instant, bool, u8)>> = OnceCell::new();

fn compute_chart_hash(dir: &Path, info: &ChartInfo) -> Result<(String, Vec<(String, PathBuf, u64)>, u64)> {
    let mut hasher = Sha256::new();
    let mut files = Vec::new();
    let mut total_bytes = 0u64;
    for entry in WalkDir::new(dir).follow_links(true) {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(dir)?
            .to_string_lossy()
            .replace('\\', "/");
        let len = entry.metadata()?.len();
        total_bytes += len;
        files.push((rel, entry.path().to_path_buf(), len));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    for (rel, path, len) in &files {
        hasher.update(rel.as_bytes());
        hasher.update(len.to_le_bytes());
        if rel == "info.yml" || rel == &info.chart {
            if let Ok(bytes) = std::fs::read(path) {
                hasher.update(&bytes);
            }
        }
    }
    let hash: String = hasher.finalize().encode_hex();
    Ok((hash[..24].to_string(), files, total_bytes))
}

fn discover_host_once(udp: &UdpSocket) -> Option<SocketAddr> {
    let bcast = SocketAddr::from(([255, 255, 255, 255], DISCOVERY_PORT));
    let _ = udp.send_to(DISCOVER_MAGIC, bcast);
    let deadline = Instant::now() + Duration::from_millis(250);
    let mut buf = [0u8; 256];
    while Instant::now() < deadline {
        match udp.recv_from(&mut buf) {
            Ok((n, src)) => {
                if let Ok(text) = std::str::from_utf8(&buf[..n]) {
                    if let Some(port_str) = text.strip_prefix(REPLY_PREFIX) {
                        if let Ok(port) = port_str.trim().parse::<u16>() {
                            return Some(SocketAddr::new(src.ip(), port));
                        }
                    }
                }
            }
            Err(_) => thread::sleep(Duration::from_millis(15)),
        }
    }
    None
}

fn handle_chart_upload(
    stream: &mut TcpStream,
    chart_dir: Option<PathBuf>,
    info: ChartInfo,
    config: Config,
) -> std::io::Result<()> {
    let Some(dir) = chart_dir.filter(|p| p.exists()) else {
        return Ok(());
    };
    let Ok((chart_hash, files, total_bytes)) = compute_chart_hash(&dir, &info) else {
        return Ok(());
    };
    let chart_name = info.name.clone();
    let (screen_w, screen_h) = get_local_screen_size();
    write_json(
        stream,
        &ClientMsg::PrepareChart {
            chart_hash: chart_hash.clone(),
            chart_name: chart_name.clone(),
            info,
            config,
            screen_w,
            screen_h,
        },
    )?;
    stream.flush()?;

    // Read until we get matching ChartStatus (skipping HostMsg::Ping / stale frames!)
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut cached_res = None;
    for _ in 0..32 {
        let (tag, payload) = read_frame(stream)?;
        if tag != FRAME_JSON {
            continue;
        }
        match serde_json::from_slice::<HostMsg>(&payload) {
            Ok(HostMsg::ChartStatus {
                chart_hash: resp_hash,
                cached,
            }) => {
                if resp_hash == chart_hash {
                    cached_res = Some(cached);
                    break;
                }
            }
            Ok(HostMsg::Ping) | Ok(HostMsg::TimeSyncResp { .. }) => continue,
            Ok(HostMsg::ChartReady) => {
                PC_CHART_READY.store(true, Ordering::SeqCst);
            }
            Ok(HostMsg::HelloAck { assigned_slot, .. }) => {
                ASSIGNED_HUB_SLOT.store(assigned_slot, Ordering::SeqCst);
            }
            Ok(HostMsg::OffloadConfig {
                audio_offload,
                shader_offload,
            }) => {
                TABLET_AUDIO_OFFLOAD.store(audio_offload, Ordering::SeqCst);
                TABLET_SHADER_OFFLOAD.store(shader_offload, Ordering::SeqCst);
            }
            _ => continue,
        }
    }
    let Some(cached) = cached_res else {
        return Ok(());
    };
    if cached {
        push_toast(format!("电脑已有《{chart_name}》缓存，直接同步开局"), ToastKind::Ok);
        return Ok(());
    }

    push_toast(
        format!(
            "正在向电脑上传谱面《{chart_name}》({:.1} MB)...",
            total_bytes as f64 / (1024.0 * 1024.0)
        ),
        ToastKind::Info,
    );
    write_json(
        stream,
        &ClientMsg::ChartFilesBegin {
            chart_hash: chart_hash.clone(),
            total_files: files.len(),
            total_bytes,
        },
    )?;
    for (rel_path, full_path, _) in files {
        let data = std::fs::read(&full_path)?;
        write_json(
            stream,
            &ClientMsg::ChartFileHeader {
                rel_path,
                size: data.len() as u64,
            },
        )?;
        write_frame(stream, FRAME_BIN, &data)?;
    }
    write_json(stream, &ClientMsg::ChartFilesCommit { chart_hash })?;
    stream.flush()?;
    push_toast(format!("谱面《{chart_name}》已同步至电脑"), ToastKind::Ok);
    Ok(())
}

fn init_sender() -> &'static SyncSender<SenderCmd> {
    SENDER_TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<SenderCmd>(256);
        let (inbound_tx, inbound_rx) = mpsc::sync_channel::<TcpStream>(2);

        thread::Builder::new()
            .name("phira-mirror-tablet-udp".to_string())
            .spawn(move || {
                let Ok(sock) = UdpSocket::bind(("0.0.0.0", TABLET_UDP_PORT)) else {
                    return;
                };
                let reply = format!("{PONG_PREFIX}{TABLET_TCP_PORT}");
                let mut buf = [0u8; 256];
                loop {
                    if let Ok((n, src)) = sock.recv_from(&mut buf) {
                        if !tablet_tournament_mode() && &buf[..n] == PING_MAGIC {
                            let _ = sock.send_to(reply.as_bytes(), src);
                        }
                    }
                }
            })
            .ok();

        thread::Builder::new()
            .name("phira-mirror-tablet-tcp".to_string())
            .spawn(move || {
                let Ok(listener) = TcpListener::bind(("0.0.0.0", TABLET_TCP_PORT)) else {
                    return;
                };
                for stream in listener.incoming().flatten() {
                    let _ = inbound_tx.try_send(stream);
                }
            })
            .ok();

        thread::Builder::new()
            .name("phira-mirror-sender".to_string())
            .spawn(move || {
                let Ok(udp) = UdpSocket::bind("0.0.0.0:0") else {
                    return;
                };
                let _ = udp.set_broadcast(true);
                let _ = udp.set_nonblocking(true);

                let mut tcp: Option<TcpStream> = None;
                let mut pending_peer_ip: Option<String> = None;
                let mut last_host_addr: Option<SocketAddr> = None;
                let mut last_discover = Instant::now() - Duration::from_secs(5);
                let mut reject_backoff_until: Option<Instant> = None;
                let mut last_reject_toast: Option<(bool, Instant)> = None;
                let mut last_ping = Instant::now();
                let mut last_rtt_probe = Instant::now();
                let mut rtt_probe_sent_at: Option<Instant> = None;
                let mut last_ready_resend = Instant::now();
                let mut last_rx = Instant::now();
                let mut sync_samples: Vec<(u64, i64)> = Vec::with_capacity(3);
                let mut tournament_pending_meta: Option<(String, String, ChartInfo)> = None;
                let mut tournament_rx_done: u64 = 0;
                let mut tournament_rx_total: u64 = 1;

                let build_hello = || {
                    let (screen_w, screen_h) = get_local_screen_size();
                    let tm = tablet_tournament_mode();
                    ClientMsg::Hello {
                        device: if tm {
                            "Tournament Tablet".to_string()
                        } else {
                            "HarmonyOS Tablet".to_string()
                        },
                        screen_w,
                        screen_h,
                        protocol_version: MIRROR_PROTOCOL_VERSION,
                        client_id: local_client_id().to_string(),
                        player_name: String::new(),
                        slot_hint: None,
                        tournament_mode: tm,
                    }
                };

                loop {
                    if TABLET_TOURNAMENT_RECONNECT.swap(false, Ordering::SeqCst) {
                        if let Some(s) = tcp.take() {
                            let _ = s.shutdown(std::net::Shutdown::Both);
                        }
                        pending_peer_ip = None;
                        last_host_addr = None;
                        reject_backoff_until = None;
                        last_reject_toast = None;
                        set_connected_peer(None);
                        reset_barrier();
                        tournament_pending_meta = None;
                    }

                    let in_tournament = tablet_tournament_mode();
                    let backoff_active = reject_backoff_until.is_some_and(|until| Instant::now() < until);
                    if in_tournament || backoff_active {
                        while inbound_rx.try_recv().is_ok() {}
                    } else if tcp.is_none() {
                        if let Ok(mut stream) = inbound_rx.try_recv() {
                            let _ = stream.set_nodelay(true);
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                            if write_json(&mut stream, &build_hello()).is_ok() {
                                let peer_ip = stream
                                    .peer_addr()
                                    .map(|a| a.ip().to_string())
                                    .unwrap_or_else(|_| "PC".to_string());
                                if let Ok(addr) = stream.peer_addr() {
                                    last_host_addr = Some(SocketAddr::new(addr.ip(), TCP_PORT));
                                }
                                pending_peer_ip = Some(peer_ip);
                                last_rx = Instant::now();
                                last_ping = Instant::now();
                                sync_samples.clear();
                                tcp = Some(stream);
                            }
                        }
                    }

                    if tcp.is_none() && !backoff_active && last_discover.elapsed() >= Duration::from_millis(800) {
                        last_discover = Instant::now();
                        // Tournament mode: NEVER broadcast/discover; ONLY connect directly to the specified PC IP.
                        let target = if in_tournament {
                            tablet_tournament_host().and_then(|ip| format!("{ip}:{TCP_PORT}").parse::<SocketAddr>().ok())
                        } else {
                            last_host_addr.or_else(|| discover_host_once(&udp))
                        };
                        if let Some(target) = target {
                            if tcp.is_none() {
                                match TcpStream::connect_timeout(&target, Duration::from_millis(1500)) {
                                    Ok(mut stream) => {
                                        let _ = stream.set_nodelay(true);
                                        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                                        if write_json(&mut stream, &build_hello()).is_ok() {
                                            if !in_tournament {
                                                last_host_addr = Some(target);
                                            }
                                            pending_peer_ip = Some(target.ip().to_string());
                                            last_rx = Instant::now();
                                            last_ping = Instant::now();
                                            sync_samples.clear();
                                            tcp = Some(stream);
                                        }
                                    }
                                    Err(_) => {
                                        if !in_tournament && last_host_addr == Some(target) {
                                            last_host_addr = None;
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if tcp.is_some() {
                        while inbound_rx.try_recv().is_ok() {}
                    }

                    // Bidirectional high-frequency heartbeat (400ms) + non-blocking HostMsg drain
                    if let Some(stream) = tcp.as_mut() {
                        let mut disconnected = false;
                        let _ = stream.set_nonblocking(true);
                        loop {
                            let mut peek_buf = [0u8; 1];
                            match stream.peek(&mut peek_buf) {
                                Ok(0) => {
                                    disconnected = true;
                                    break;
                                }
                                Ok(_) => {
                                    let _ = stream.set_nonblocking(false);
                                    let _ = stream.set_read_timeout(Some(Duration::from_millis(2500)));
                                    match read_frame(stream) {
                                        Ok((FRAME_JSON, payload)) => {
                                            last_rx = Instant::now();
                                            if let Ok(msg) = serde_json::from_slice::<HostMsg>(&payload) {
                                                match msg {
                                                    HostMsg::Ping => {}
                                                    HostMsg::HelloAck { assigned_slot, .. } => {
                                                        ASSIGNED_HUB_SLOT.store(assigned_slot, Ordering::SeqCst);
                                                        reject_backoff_until = None;
                                                        last_reject_toast = None;
                                                        if let Some(ip) = pending_peer_ip.take() {
                                                            set_connected_peer(Some(ip));
                                                        }
                                                        if tablet_tournament_mode() {
                                                            if tablet_tournament_status().as_deref().is_some_and(|s| {
                                                                s.starts_with("连接被拒绝") || s.starts_with("电脑已切换")
                                                            }) {
                                                                set_tablet_tournament_status(None);
                                                            }
                                                            sync_samples.clear();
                                                            rtt_probe_sent_at = Some(Instant::now());
                                                            let _ = write_json(stream, &ClientMsg::TimeSyncReq { t0_ms: mono_ms() });
                                                            let _ = stream.flush();
                                                        } else if let Some(last_s) =
                                                            LAST_SENT_STATUS.get().and_then(|c| c.lock().ok().map(|g| g.clone()))
                                                        {
                                                            if !last_s.is_empty() {
                                                                let _ = write_json(stream, &ClientMsg::StatusUpdate { status: last_s });
                                                                let _ = stream.flush();
                                                            }
                                                        }
                                                    }
                                                    HostMsg::ChartReady => {
                                                        PC_CHART_READY.store(true, Ordering::SeqCst);
                                                    }
                                                    HostMsg::TimeSyncResp { t0_ms, host_ms } => {
                                                        let t1_ms = mono_ms();
                                                        let rtt = t1_ms.saturating_sub(t0_ms);
                                                        let offset = host_ms as i64 - (t0_ms + rtt / 2) as i64;
                                                        rtt_probe_sent_at = None;
                                                        let _ = write_json(
                                                            stream,
                                                            &ClientMsg::RttReport {
                                                                rtt_ms: rtt.min(9999) as u32,
                                                            },
                                                        );
                                                        let _ = stream.flush();
                                                        sync_samples.push((rtt, offset));
                                                        if sync_samples.len() < 3 {
                                                            rtt_probe_sent_at = Some(Instant::now());
                                                            let _ = write_json(stream, &ClientMsg::TimeSyncReq { t0_ms: mono_ms() });
                                                            let _ = stream.flush();
                                                        } else {
                                                            // Pick minimum-RTT sample (least Wi-Fi queueing asymmetry)
                                                            let (best_rtt, best_offset) = sync_samples
                                                                .iter()
                                                                .copied()
                                                                .min_by_key(|&(r, _)| r)
                                                                .unwrap_or((rtt, offset));
                                                            sync_samples.clear();
                                                            TABLET_CLOCK_OFFSET_MS.store(best_offset, Ordering::SeqCst);
                                                            let _ = write_json(
                                                                stream,
                                                                &ClientMsg::RttReport {
                                                                    rtt_ms: best_rtt.min(9999) as u32,
                                                                },
                                                            );
                                                            let _ = stream.flush();
                                                            if !tablet_tournament_mode() && TIME_SYNC_REQUESTED.load(Ordering::Relaxed) {
                                                                let lead_ms: u64 = (350 + best_rtt.saturating_mul(2)).clamp(350, 750);
                                                                let target_local = t1_ms + lead_ms;
                                                                let target_host = (target_local as i64 + best_offset).max(0) as u64;
                                                                SYNC_START_LOCAL_MS.store(target_local, Ordering::SeqCst);
                                                                let _ = write_json(
                                                                    stream,
                                                                    &ClientMsg::StartAt {
                                                                        target_host_ms: target_host,
                                                                    },
                                                                );
                                                                let _ = stream.flush();
                                                            }
                                                        }
                                                    }
                                                    HostMsg::ChartStatus { .. } => {}
                                                    HostMsg::OffloadConfig {
                                                        audio_offload,
                                                        shader_offload,
                                                    } => {
                                                        if tablet_tournament_mode() {
                                                            TABLET_AUDIO_OFFLOAD.store(false, Ordering::SeqCst);
                                                            TABLET_SHADER_OFFLOAD.store(false, Ordering::SeqCst);
                                                        } else {
                                                            TABLET_AUDIO_OFFLOAD.store(audio_offload, Ordering::SeqCst);
                                                            TABLET_SHADER_OFFLOAD.store(shader_offload, Ordering::SeqCst);
                                                        }
                                                    }
                                                    HostMsg::TournamentPrepareChart {
                                                        chart_hash,
                                                        chart_name,
                                                        info,
                                                        judge_mode,
                                                    } => {
                                                        TABLET_TOURNAMENT_JUDGE_MODE.store(judge_mode, Ordering::SeqCst);
                                                        TABLET_TOURNAMENT_PAUSED.store(false, Ordering::SeqCst);
                                                        TABLET_TOURNAMENT_ABORTED.store(false, Ordering::SeqCst);
                                                        let cache_root = tablet_tournament_cache_root();
                                                        let chart_dir = cache_root.join(&chart_hash);
                                                        let cached = chart_dir.join(".complete").exists();
                                                        let _ = write_json(
                                                            stream,
                                                            &ClientMsg::TournamentChartStatus {
                                                                chart_hash: chart_hash.clone(),
                                                                cached,
                                                            },
                                                        );
                                                        let _ = stream.flush();
                                                        if cached {
                                                            reset_barrier();
                                                            set_tablet_tournament_status(Some(format!(
                                                                "赛事谱面《{chart_name}》已就绪，等待 PC 开打"
                                                            )));
                                                            if let Ok(mut g) = TABLET_TOURNAMENT_LAUNCH.get_or_init(|| Mutex::new(None)).lock() {
                                                                *g = Some((chart_dir, info));
                                                            }
                                                        } else {
                                                            let _ = std::fs::remove_dir_all(&chart_dir);
                                                            let _ = std::fs::create_dir_all(&chart_dir);
                                                            tournament_pending_meta = Some((chart_hash, chart_name.clone(), info));
                                                            set_tablet_tournament_status(Some(format!("正在接收赛事谱面《{chart_name}》...")));
                                                        }
                                                    }
                                                    HostMsg::TournamentChartFilesBegin { total_bytes, .. } => {
                                                        tournament_rx_total = total_bytes.max(1);
                                                        tournament_rx_done = 0;
                                                    }
                                                    HostMsg::TournamentChartFileHeader { rel_path, .. } => {
                                                        if let Ok((FRAME_BIN, data)) = read_frame(stream) {
                                                            last_rx = Instant::now();
                                                            if let Some((chart_hash, chart_name, _)) = &tournament_pending_meta {
                                                                if let Some(clean_rel) = sanitize_rel_path(&rel_path) {
                                                                    let out_path = tablet_tournament_cache_root().join(chart_hash).join(clean_rel);
                                                                    if let Some(parent) = out_path.parent() {
                                                                        let _ = std::fs::create_dir_all(parent);
                                                                    }
                                                                    let _ = std::fs::write(out_path, &data);
                                                                }
                                                                tournament_rx_done += data.len() as u64;
                                                                let pct = ((tournament_rx_done as f64 / tournament_rx_total as f64) * 100.0).min(100.0);
                                                                set_tablet_tournament_status(Some(format!(
                                                                    "正在接收赛事谱面《{chart_name}》({pct:.0}%)"
                                                                )));
                                                            }
                                                        }
                                                    }
                                                    HostMsg::TournamentChartFilesCommit { chart_hash } => {
                                                        if let Some((meta_hash, chart_name, info)) = tournament_pending_meta.take() {
                                                            if meta_hash == chart_hash {
                                                                let chart_dir = tablet_tournament_cache_root().join(&chart_hash);
                                                                let _ = std::fs::write(chart_dir.join(".complete"), b"ok");
                                                                reset_barrier();
                                                                set_tablet_tournament_status(Some(format!(
                                                                    "赛事谱面《{chart_name}》已就绪，等待 PC 开打"
                                                                )));
                                                                if let Ok(mut g) = TABLET_TOURNAMENT_LAUNCH.get_or_init(|| Mutex::new(None)).lock() {
                                                                    *g = Some((chart_dir, info));
                                                                }
                                                            }
                                                        }
                                                    }
                                                    HostMsg::TournamentConfig { judge_mode } => {
                                                        TABLET_TOURNAMENT_JUDGE_MODE.store(judge_mode, Ordering::SeqCst);
                                                    }
                                                    HostMsg::TournamentPause { paused } => {
                                                        TABLET_TOURNAMENT_PAUSED.store(paused, Ordering::SeqCst);
                                                    }
                                                    HostMsg::TournamentAbort => {
                                                        TABLET_TOURNAMENT_PAUSED.store(false, Ordering::SeqCst);
                                                        TABLET_TOURNAMENT_ABORTED.store(true, Ordering::SeqCst);
                                                        reset_barrier();
                                                    }
                                                    HostMsg::TournamentStartAt { target_host_ms } => {
                                                        TABLET_TOURNAMENT_PAUSED.store(false, Ordering::SeqCst);
                                                        TABLET_TOURNAMENT_ABORTED.store(false, Ordering::SeqCst);
                                                        let offset = TABLET_CLOCK_OFFSET_MS.load(Ordering::Relaxed);
                                                        let target_local = (target_host_ms as i64 - offset).max(1) as u64;
                                                        SYNC_START_LOCAL_MS.store(target_local, Ordering::SeqCst);
                                                    }
                                                    HostMsg::ModeRejected {
                                                        host_tournament,
                                                        switched,
                                                        message,
                                                    } => {
                                                        disconnected = true;
                                                        pending_peer_ip = None;
                                                        last_host_addr = None;
                                                        reject_backoff_until =
                                                            Some(Instant::now() + Duration::from_secs(4));
                                                        set_tablet_tournament_status(Some(message.clone()));
                                                        if tablet_tournament_mode() {
                                                            TABLET_TOURNAMENT_PAUSED.store(false, Ordering::SeqCst);
                                                            TABLET_TOURNAMENT_ABORTED.store(true, Ordering::SeqCst);
                                                        }
                                                        let should_toast = switched
                                                            || last_reject_toast.map_or(true, |(prev_htm, t)| {
                                                                prev_htm != host_tournament
                                                                    || t.elapsed() >= Duration::from_secs(10)
                                                            });
                                                        if should_toast {
                                                            last_reject_toast = Some((host_tournament, Instant::now()));
                                                            push_toast(message, ToastKind::Warn);
                                                        }
                                                        break;
                                                    }
                                                }
                                            }
                                        }
                                        Ok((FRAME_OFFLOAD_BG, payload)) => {
                                            last_rx = Instant::now();
                                            enqueue_tablet_offload_bg_jpeg(payload);
                                        }
                                        Ok(_) => {
                                            last_rx = Instant::now();
                                        }
                                        Err(_) => {
                                            disconnected = true;
                                            break;
                                        }
                                    }
                                    let _ = stream.set_nonblocking(true);
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                    break;
                                }
                                Err(_) => {
                                    disconnected = true;
                                    break;
                                }
                            }
                        }
                        let _ = stream.set_nonblocking(false);

                        if !disconnected && last_rx.elapsed() > Duration::from_secs(12) {
                            disconnected = true;
                        }
                        if !disconnected
                            && !tablet_tournament_mode()
                            && TABLET_CHART_READY.load(Ordering::SeqCst)
                            && PC_CHART_READY.load(Ordering::SeqCst)
                            && SYNC_START_LOCAL_MS.load(Ordering::SeqCst) == 0
                            && !TIME_SYNC_REQUESTED.swap(true, Ordering::SeqCst)
                        {
                            sync_samples.clear();
                            let _ = write_json(stream, &ClientMsg::TimeSyncReq { t0_ms: mono_ms() });
                            let _ = stream.flush();
                        }
                        if !disconnected && last_ping.elapsed() >= Duration::from_millis(400) {
                            last_ping = Instant::now();
                            if write_json(stream, &ClientMsg::Ping).is_err() {
                                disconnected = true;
                            }
                        }
                        if !disconnected && last_rtt_probe.elapsed() >= Duration::from_millis(2000) {
                            last_rtt_probe = Instant::now();
                            rtt_probe_sent_at = Some(Instant::now());
                            if write_json(stream, &ClientMsg::TimeSyncReq { t0_ms: mono_ms() }).is_err() {
                                disconnected = true;
                            } else {
                                let _ = stream.flush();
                            }
                        }
                        if rtt_probe_sent_at.is_some_and(|t| t.elapsed() > Duration::from_millis(250)) {
                            rtt_probe_sent_at = None;
                        }
                        if !disconnected
                            && tablet_tournament_mode()
                            && TABLET_CHART_READY.load(Ordering::SeqCst)
                            && last_ready_resend.elapsed() >= Duration::from_millis(1200)
                        {
                            last_ready_resend = Instant::now();
                            if write_json(stream, &ClientMsg::ChartReady).is_err() {
                                disconnected = true;
                            } else {
                                let _ = stream.flush();
                            }
                        }
                        if disconnected {
                            tcp = None;
                            pending_peer_ip = None;
                            TABLET_AUDIO_OFFLOAD.store(false, Ordering::SeqCst);
                            TABLET_SHADER_OFFLOAD.store(false, Ordering::SeqCst);
                            set_connected_peer(None);
                            reset_barrier();
                        }
                    }

                    let poll_wait = if rtt_probe_sent_at.is_some() {
                        Duration::from_millis(1)
                    } else {
                        Duration::from_millis(40)
                    };
                    match rx.recv_timeout(poll_wait) {
                        Ok(cmd) => {
                            let Some(stream) = tcp.as_mut() else {
                                continue;
                            };
                            let res = match cmd {
                                SenderCmd::LaunchChart {
                                    chart_dir,
                                    info,
                                    config,
                                } => {
                                    reset_barrier();
                                    let r = handle_chart_upload(stream, chart_dir, *info, *config);
                                    last_rx = Instant::now();
                                    last_ping = Instant::now();
                                    r
                                }
                                SenderCmd::FastFrame(bytes) => {
                                    last_ping = Instant::now();
                                    write_frame(stream, FRAME_FAST_SYNC, &bytes)
                                }
                                SenderCmd::GameMsg(msg) => {
                                    last_ping = Instant::now();
                                    write_json(stream, &msg)
                                }
                            };
                            if res.is_err() {
                                tcp = None;
                                set_connected_peer(None);
                                reset_barrier();
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            })
            .ok();
        tx
    })
}

pub fn notify_chart_launch(chart_dir: Option<PathBuf>, info: &ChartInfo, config: &Config) {
    if !sender_enabled() {
        return;
    }
    let _ = init_sender().try_send(SenderCmd::LaunchChart {
        chart_dir,
        info: Box::new(info.clone()),
        config: Box::new(config.clone()),
    });
}

pub fn send_frame(
    state_phase: u8,
    tm_now: f64,
    res_time: f64,
    paused: bool,
    touches: &[(f32, f32)],
    judgements: &[MirrorJudgeEvent],
) {
    if !sender_enabled() || get_connected_peer().is_none() {
        return;
    }
    // Throttle pure clock/touch frames to 60Hz; send immediately if judgements or pause/phase changed!
    let cell = LAST_FRAME_SENT.get_or_init(|| Mutex::new((Instant::now() - Duration::from_secs(1), false, 255)));
    if let Ok(mut g) = cell.lock() {
        let urgent = !judgements.is_empty() || g.1 != paused || g.2 != state_phase;
        if !urgent && g.0.elapsed() < Duration::from_millis(16) {
            return;
        }
        *g = (Instant::now(), paused, state_phase);
    }
    let bytes = encode_fast_frame(state_phase, tm_now, res_time, paused, touches, judgements);
    let _ = init_sender().try_send(SenderCmd::FastFrame(bytes));
}

pub fn send_reset() {
    if !sender_enabled() {
        return;
    }
    let _ = init_sender().try_send(SenderCmd::GameMsg(ClientMsg::Reset));
}

pub fn send_chart_end() {
    if !sender_enabled() {
        return;
    }
    let _ = init_sender().try_send(SenderCmd::GameMsg(ClientMsg::ChartEnd));
}

// ==================== RECEIVER (PC / Desktop) ====================

#[derive(Default)]
struct ReceiverShared {
    transfer_progress: Option<(String, u64, u64)>,
    pending_launch: Option<(PathBuf, ChartInfo, Config)>,
    game_events: VecDeque<GameSyncEvent>,
}

static RECEIVER_SHARED: OnceCell<Mutex<ReceiverShared>> = OnceCell::new();
static HOST_HAS_CLIENT: AtomicBool = AtomicBool::new(false);

fn mirror_cache_root() -> PathBuf {
    #[cfg(all(not(any(target_os = "android", target_os = "ios", target_env = "ohos", target_arch = "wasm32")), feature = "server"))]
    let p = crate::embedded_assets::desktop_app_dir("server").join("cache").join("mirror_charts");
    #[cfg(all(not(any(target_os = "android", target_os = "ios", target_env = "ohos", target_arch = "wasm32")), not(feature = "server")))]
    let p = crate::embedded_assets::desktop_app_dir("client").join("cache").join("mirror_charts");
    #[cfg(any(target_os = "android", target_os = "ios", target_env = "ohos", target_arch = "wasm32"))]
    let p = PathBuf::from("cache").join("mirror_charts");
    let _ = std::fs::create_dir_all(&p);
    p
}

fn sanitize_rel_path(rel: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for comp in Path::new(rel).components() {
        if let std::path::Component::Normal(s) = comp {
            out.push(s);
        } else {
            return None;
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

fn sanitize_host_config(mut config: Config) -> Config {
    let audio_prefs = get_host_audio_prefs();
    config.res_pack_path = None;
    config.interactive = false;
    config.double_click_to_pause = false;
    config.use_keyboard = false;
    config.audio_buffer_size = None;
    config.preferred_sample_rate = None;
    config.offset = 0.0;
    config.mods.remove(Mods::AUTOPLAY);
    config.volume_music = audio_prefs.music_volume;
    config.volume_sfx = audio_prefs.sfx_volume;
    config
}

fn is_private_lan_ipv4(v4: std::net::Ipv4Addr) -> bool {
    let o = v4.octets();
    // 192.168.0.0/16, 10.0.0.0/8, 172.16.0.0/12
    (o[0] == 192 && o[1] == 168)
        || o[0] == 10
        || (o[0] == 172 && (16..=31).contains(&o[1]))
}

fn is_ignored_adapter(name: &str, desc: &str) -> bool {
    let lower = format!("{} {}", name.to_lowercase(), desc.to_lowercase());
    const BLOCKED: &[&str] = &[
        "meta", "clash", "mihomo", "zerotier", "vmware", "virtualbox", "vethernet", "wsl",
        "hyper-v", "loopback", "tailscale", "wireguard", "wintun", "tun", "tap",
    ];
    BLOCKED.iter().any(|k| lower.contains(k))
}

fn collect_pc_probe_targets() -> (Vec<SocketAddr>, Vec<SocketAddr>) {
    #[allow(unused_mut)]
    let mut udp_targets = vec![SocketAddr::from(([255, 255, 255, 255], TABLET_UDP_PORT))];
    #[allow(unused_mut)]
    let mut direct_tcp_targets = vec![SocketAddr::from(([127, 0, 0, 1], TABLET_TCP_PORT))];

    #[cfg(all(target_os = "windows", feature = "server"))]
    if let Ok(adapters) = ipconfig::get_adapters() {
        for adapter in adapters {
            if is_ignored_adapter(adapter.friendly_name(), adapter.description()) {
                continue;
            }
            for gw in adapter.gateways() {
                if let IpAddr::V4(v4) = gw {
                    if is_private_lan_ipv4(*v4) {
                        let udp_gw = SocketAddr::new(IpAddr::V4(*v4), TABLET_UDP_PORT);
                        if !udp_targets.contains(&udp_gw) {
                            udp_targets.push(udp_gw);
                        }
                        let tcp_gw = SocketAddr::new(IpAddr::V4(*v4), TABLET_TCP_PORT);
                        if !direct_tcp_targets.contains(&tcp_gw) {
                            direct_tcp_targets.push(tcp_gw);
                        }
                    }
                }
            }
            for (ip, prefix) in adapter.prefixes() {
                if let IpAddr::V4(v4) = ip {
                    if !is_private_lan_ipv4(*v4) {
                        continue;
                    }
                    let plen = (*prefix).clamp(16, 30);
                    let mask = !0u32 << (32 - plen);
                    let ip_u32 = u32::from(*v4);
                    let bcast = std::net::Ipv4Addr::from(ip_u32 | !mask);
                    let bcast_addr = SocketAddr::new(IpAddr::V4(bcast), TABLET_UDP_PORT);
                    if !udp_targets.contains(&bcast_addr) {
                        udp_targets.push(bcast_addr);
                    }
                    let gw_guess = std::net::Ipv4Addr::from((ip_u32 & mask) | 1);
                    let gw_udp = SocketAddr::new(IpAddr::V4(gw_guess), TABLET_UDP_PORT);
                    if !udp_targets.contains(&gw_udp) {
                        udp_targets.push(gw_udp);
                    }
                }
            }
        }
    }
    (udp_targets, direct_tcp_targets)
}

fn handle_client_connection(mut stream: TcpStream, peer_addr: SocketAddr) {
    let _ = stream.set_nodelay(true);
    // Strict handshake: require valid ClientMsg::Hello within 2.5s (Wi-Fi friendly)
    let _ = stream.set_read_timeout(Some(Duration::from_millis(2500)));
    let Ok((tag, payload)) = read_frame(&mut stream) else {
        return;
    };
    if tag != FRAME_JSON {
        return;
    }
    let Ok(ClientMsg::Hello {
        device,
        screen_w,
        screen_h,
        protocol_version: _,
        client_id,
        player_name,
        slot_hint,
        tournament_mode,
    }) = serde_json::from_slice::<ClientMsg>(&payload)
    else {
        return;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(8)));

    // Strict mode isolation: Normal Host rejects Tournament Client; Tournament Host rejects Normal Client!
    let client_tm = tournament_mode || device == "Tournament Tablet";
    let host_tm = host_tournament_mode();
    if client_tm != host_tm {
        let reject_msg = if host_tm {
            "连接被拒绝：电脑当前处于赛事模式，请连点主页左侧 9 次进入赛事模式".to_string()
        } else {
            "连接被拒绝：电脑当前处于普通模式，请连点 9 次退出赛事模式".to_string()
        };
        let _ = write_json(
            &mut stream,
            &HostMsg::ModeRejected {
                host_tournament: host_tm,
                switched: false,
                message: reject_msg,
            },
        );
        let _ = stream.flush();
        thread::sleep(Duration::from_millis(35));
        let _ = stream.shutdown(std::net::Shutdown::Both);
        return;
    }

    let peer_ip = peer_addr.ip().to_string();
    let session_id = if client_id.is_empty() {
        format!("ip-{peer_ip}")
    } else {
        client_id
    };
    let (cmd_tx, cmd_rx) = mpsc::channel::<HostCmd>();
    // Auto-dispatch already-selected tournament chart to late-joining tournament devices!
    if host_tm && !TOURNAMENT_ROUND_PLAYING.load(Ordering::Relaxed) {
        if let Some((c_dir, c_hash, c_info)) = HOST_TOURNAMENT_CHART
            .get()
            .and_then(|c| c.lock().ok().and_then(|g| g.clone()))
        {
            let _ = cmd_tx.send(HostCmd::SendChart {
                chart_hash: c_hash,
                chart_name: c_info.name.clone(),
                info: c_info,
                chart_dir: c_dir,
                judge_mode: HOST_TOURNAMENT_JUDGE_MODE.load(Ordering::Relaxed),
            });
        }
    }
    let Some((assigned_slot, hub_mode)) = hub_register_client(
        session_id.clone(),
        device,
        player_name,
        peer_ip.clone(),
        screen_w,
        screen_h,
        slot_hint,
        cmd_tx,
    ) else {
        return;
    };
    if write_json(
        &mut stream,
        &HostMsg::HelloAck {
            protocol_version: MIRROR_PROTOCOL_VERSION,
            assigned_slot,
            hub_mode,
        },
    )
    .is_err()
    {
        hub_unregister_client(&session_id);
        return;
    }
    let _ = stream.flush();
    HOST_HAS_CLIENT.store(true, Ordering::SeqCst);
    set_peer_screen_size(screen_w, screen_h);
    set_connected_peer(Some(peer_ip.clone()));
    set_peer_status(None);
    set_peer_status_tag(None);
    if !host_tm {
        reset_barrier();
    } else {
        refresh_tournament_delay_if_allowed();
    }
    HOST_SEND_OFFLOAD.store(true, Ordering::SeqCst);
    push_toast(
        format!(
            "已连接{}设备 #{}: {peer_ip}",
            if host_tm { "参赛" } else { "平板" },
            assigned_slot + 1
        ),
        ToastKind::Ok,
    );

    let cache_root = mirror_cache_root();
    let mut pending_meta: Option<(String, String, ChartInfo, Config)> = None;
    let mut pending_out_chart: Option<(String, PathBuf)> = None;
    let mut active_chart: Option<(PathBuf, String, ChartInfo, Config)> = None;
    let mut recorded_frames: Vec<Vec<u8>> = Vec::new();
    let mut receiving_total: u64 = 0;
    let mut receiving_done: u64 = 0;
    let mut last_rx = Instant::now();
    let mut last_tx = Instant::now();
    let mut closed_by_mode_switch = false;

    let flush_replay = |active: &mut Option<(PathBuf, String, ChartInfo, Config)>, frames: &mut Vec<Vec<u8>>| {
        if frames.len() >= 30 {
            if let Some((dir, hash, info, cfg)) = active.clone() {
                let raw = std::mem::take(frames);
                thread::spawn(move || {
                    match crate::rephi::save_rephi(&dir, &hash, &info, &cfg, &raw) {
                        Ok(path) => {
                            let fname = path
                                .file_name()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_default();
                            push_toast(format!("已自动保存回放: {fname}"), ToastKind::Ok);
                        }
                        Err(err) => {
                            tracing::warn!("save_rephi failed: {err:?}");
                        }
                    }
                });
            }
        }
        frames.clear();
    };

    'conn: loop {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                HostCmd::SendChart {
                    chart_hash,
                    chart_name,
                    info,
                    chart_dir,
                    judge_mode,
                } => {
                    pending_out_chart = Some((chart_hash.clone(), chart_dir));
                    if write_json(
                        &mut stream,
                        &HostMsg::TournamentPrepareChart {
                            chart_hash,
                            chart_name,
                            info,
                            judge_mode,
                        },
                    )
                    .is_err()
                    {
                        break 'conn;
                    }
                    let _ = stream.flush();
                    last_tx = Instant::now();
                }
                HostCmd::SetConfig { judge_mode } => {
                    if write_json(&mut stream, &HostMsg::TournamentConfig { judge_mode }).is_err() {
                        break 'conn;
                    }
                    let _ = stream.flush();
                    last_tx = Instant::now();
                }
                HostCmd::SetPaused { paused } => {
                    if write_json(&mut stream, &HostMsg::TournamentPause { paused }).is_err() {
                        break 'conn;
                    }
                    let _ = stream.flush();
                    last_tx = Instant::now();
                }
                HostCmd::Abort => {
                    if write_json(&mut stream, &HostMsg::TournamentAbort).is_err() {
                        break 'conn;
                    }
                    let _ = stream.flush();
                    last_tx = Instant::now();
                }
                HostCmd::StartAt { target_host_ms } => {
                    if write_json(&mut stream, &HostMsg::TournamentStartAt { target_host_ms }).is_err() {
                        break 'conn;
                    }
                    let _ = stream.flush();
                    last_tx = Instant::now();
                }
                HostCmd::DisconnectModeSwitch { host_tournament } => {
                    let msg = if host_tournament {
                        "电脑已切换至赛事模式并断开连接，请连点主页左侧 9 次进入赛事模式".to_string()
                    } else {
                        "电脑已切换至普通模式并断开连接，请连点 9 次退出赛事模式".to_string()
                    };
                    let _ = write_json(
                        &mut stream,
                        &HostMsg::ModeRejected {
                            host_tournament,
                            switched: true,
                            message: msg,
                        },
                    );
                    let _ = stream.flush();
                    thread::sleep(Duration::from_millis(35));
                    let _ = stream.shutdown(std::net::Shutdown::Both);
                    closed_by_mode_switch = true;
                    break 'conn;
                }
            }
        }
        if HOST_SEND_OFFLOAD.swap(false, Ordering::SeqCst) {
            if write_json(
                &mut stream,
                &HostMsg::OffloadConfig {
                    audio_offload: HOST_AUDIO_OFFLOAD.load(Ordering::Relaxed),
                    shader_offload: HOST_SHADER_OFFLOAD.load(Ordering::Relaxed),
                },
            )
            .is_err()
            {
                break;
            }
            let _ = stream.flush();
            last_tx = Instant::now();
        }
        if HOST_SEND_READY.swap(false, Ordering::SeqCst) {
            if write_json(&mut stream, &HostMsg::ChartReady).is_err() {
                break;
            }
            let _ = stream.flush();
            last_tx = Instant::now();
        }
        #[cfg(not(any(target_os = "android", target_env = "ohos", target_arch = "wasm32")))]
        {
            let mut to_send = Vec::new();
            if let Ok(mut q) = host_offload_out_q().lock() {
                for _ in 0..2 {
                    if let Some(p) = q.pop_front() {
                        to_send.push(p);
                    } else {
                        break;
                    }
                }
            }
            for payload in to_send {
                if write_frame(&mut stream, FRAME_OFFLOAD_BG, &payload).is_err() {
                    break;
                }
                last_tx = Instant::now();
            }
        }
        if last_tx.elapsed() >= Duration::from_millis(400) {
            if write_json(&mut stream, &HostMsg::Ping).is_err() {
                break;
            }
            last_tx = Instant::now();
        }
        let (tag, payload) = match read_frame(&mut stream) {
            Ok(f) => {
                last_rx = Instant::now();
                f
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::TimedOut
                    || e.kind() == std::io::ErrorKind::WouldBlock =>
            {
                let limit = if pending_meta.is_some() { 40 } else { 15 };
                if last_rx.elapsed() > Duration::from_secs(limit) {
                    break;
                }
                continue;
            }
            Err(_) => break,
        };
        if tag == FRAME_FAST_SYNC {
            if let Some(ev) = decode_fast_frame(&payload) {
                if let GameSyncEvent::Frame {
                    res_time,
                    ref touches,
                    ref judgements,
                    ..
                } = ev
                {
                    let total_notes = HOST_TOURNAMENT_TOTAL_NOTES.load(Ordering::Relaxed);
                    let is_challenge = host_tournament_judge_mode() == crate::config::JudgeMode::Challenge;
                    if let Ok(mut g) = hub_registry().lock() {
                        let mut snap_to_push: Option<(f64, SlotDelayedSnapshot)> = None;
                        if let Some(s) = g.sessions.get_mut(&session_id) {
                            if !judgements.is_empty() {
                                for j in judgements {
                                    if let MirrorJudgeEvent::Judged { kind, .. } = *j {
                                        match kind {
                                            0 => {
                                                s.perfect += 1;
                                                s.combo += 1;
                                                s.max_combo = s.max_combo.max(s.combo);
                                            }
                                            1 => {
                                                s.good += 1;
                                                s.combo += 1;
                                                s.max_combo = s.max_combo.max(s.combo);
                                            }
                                            2 => {
                                                s.bad += 1;
                                                s.combo = 0;
                                            }
                                            _ => {
                                                s.miss += 1;
                                                s.combo = 0;
                                            }
                                        }
                                    }
                                }
                                let judged = s.perfect + s.good + s.bad + s.miss;
                                if judged > 0 {
                                    let denom = if total_notes > 0 { total_notes } else { judged } as f64;
                                    let acc_rt = (s.perfect as f64 + s.good as f64 * 0.65) / judged as f64;
                                    let acc_full = (s.perfect as f64 + s.good as f64 * 0.65) / denom;
                                    s.live_acc = (acc_rt * 100.0) as f32;
                                    s.live_score = if s.perfect == total_notes && total_notes > 0 {
                                        1_000_000
                                    } else if is_challenge {
                                        (acc_full * 1_000_000.0).round().clamp(0.0, 1_000_000.0) as u32
                                    } else {
                                        let combo_part = (s.max_combo as f64 / denom) * 100_000.0;
                                        (acc_full * 900_000.0 + combo_part).round().clamp(0.0, 1_000_000.0) as u32
                                    };
                                    s.total_score = s.base_total_score + s.live_score as u64;
                                    snap_to_push = Some((
                                        res_time,
                                        SlotDelayedSnapshot {
                                            live_acc: s.live_acc,
                                            live_score: s.live_score,
                                            combo: s.combo,
                                            total_score: s.total_score,
                                        },
                                    ));
                                }
                            }
                        }
                        if host_tournament_mode() {
                            let tl = g.timelines.entry(assigned_slot).or_default();
                            // Keep rolling touch buffer (~4s) for delayed playback at T_play
                            tl.touches.push_back((res_time, touches.clone()));
                            while tl.touches.len() > 360 {
                                tl.touches.pop_front();
                            }
                            for j in judgements {
                                let jt = match *j {
                                    MirrorJudgeEvent::HoldStart { time, .. } => time,
                                    MirrorJudgeEvent::Judged { time, .. } => time,
                                };
                                tl.judgements.push((jt, j.clone()));
                            }
                            if let Some(snap) = snap_to_push {
                                tl.snapshots.push(snap);
                            }
                        }
                    }
                }
                if !host_tournament_mode() && assigned_slot == get_active_hub_slot() {
                    recorded_frames.push(payload.clone());
                    if let Some(shared) = RECEIVER_SHARED.get() {
                        if let Ok(mut g) = shared.lock() {
                            crate::weblive::push_sync_event(ev.clone());
                            g.game_events.push_back(ev);
                            while g.game_events.len() > 2048 {
                                g.game_events.pop_front();
                            }
                        }
                    }
                }
            }
            continue;
        }
        if tag != FRAME_JSON {
            continue;
        }
        let Ok(msg) = serde_json::from_slice::<ClientMsg>(&payload) else {
            continue;
        };
        match msg {
            ClientMsg::Hello { screen_w, screen_h, .. } => {
                set_peer_screen_size(screen_w, screen_h);
            }
            ClientMsg::Ping => {
                // Keep-alive / handshake
            }
            ClientMsg::StatusUpdate { status } => {
                hub_update_client(&session_id, |s| {
                    s.status = Some(status.clone());
                    s.status_tag = None;
                });
                set_peer_status(Some(status.clone()));
                set_peer_status_tag(None);
                set_preview_cover_path(None);
                set_peer_chart_preview(None);
                crate::track_window::set_preview_cover(None);
                if let Some(m) = PEER_PREVIEW_META.get() {
                    if let Ok(mut g) = m.lock() {
                        *g = None;
                    }
                }
                if !status.trim().is_empty() {
                    crate::smtc::set_placeholder(status);
                }
            }
            ClientMsg::ChartPreview {
                name,
                composer,
                charter,
                illustrator,
                level,
                difficulty,
                id,
            } => {
                set_peer_status(Some(format!("当前选择 {name} {level}")));
                set_peer_status_tag(id.map(|i| format!("#{i}")));
                set_preview_cover_path(None);
                set_peer_chart_preview(Some(PeerChartPreview {
                    name: name.clone(),
                    composer: composer.clone(),
                    charter,
                    illustrator,
                    level: level.clone(),
                    difficulty,
                    id,
                }));
                crate::track_window::set_preview_cover(None);
                let album = format!("Phira Live · {level}");
                if let Ok(mut g) = PEER_PREVIEW_META.get_or_init(|| Mutex::new(None)).lock() {
                    *g = Some((name.clone(), composer.clone(), album.clone()));
                }
                crate::smtc::set_preview_track(name, composer, album, None);
            }
            ClientMsg::ChartPreviewCover { jpeg_b64 } => {
                use base64::Engine as _;
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&jpeg_b64) {
                    let cover_file = cache_root.join("preview_cover.jpg");
                    if std::fs::write(&cover_file, &bytes).is_ok() {
                        set_preview_cover_path(Some(cover_file.clone()));
                        crate::track_window::set_preview_cover(Some(cover_file.clone()));
                        if let Some((name, composer, album)) = PEER_PREVIEW_META
                            .get()
                            .and_then(|c| c.lock().ok().and_then(|g| g.clone()))
                        {
                            crate::smtc::set_preview_track(name, composer, album, Some(cover_file));
                        }
                    }
                }
            }
            ClientMsg::ChartReady => {
                hub_update_client(&session_id, |s| s.chart_ready = true);
                TABLET_CHART_READY.store(true, Ordering::SeqCst);
            }
            ClientMsg::RttReport { rtt_ms } => {
                hub_update_client(&session_id, |s| s.rtt_ms = Some(rtt_ms));
                // Update live RTT in PLD immediately, but ONLY update broadcast delay when paused or not playing!
                refresh_tournament_delay_if_allowed();
            }
            ClientMsg::TournamentChartStatus { chart_hash, cached } => {
                if !cached {
                    if let Some((out_hash, out_dir)) = pending_out_chart.take() {
                        if out_hash == chart_hash {
                            let mut files: Vec<(String, PathBuf, u64)> = Vec::new();
                            let mut total_bytes = 0u64;
                            for entry in WalkDir::new(&out_dir).into_iter().flatten() {
                                if !entry.file_type().is_file() {
                                    continue;
                                }
                                let p = entry.path();
                                if p.file_name().is_some_and(|n| n == ".complete") {
                                    continue;
                                }
                                if let Ok(rel) = p.strip_prefix(&out_dir) {
                                    let rel_s = rel.to_string_lossy().replace('\\', "/");
                                    let sz = entry.metadata().map(|m| m.len()).unwrap_or(0);
                                    total_bytes += sz;
                                    files.push((rel_s, p.to_path_buf(), sz));
                                }
                            }
                            if write_json(
                                &mut stream,
                                &HostMsg::TournamentChartFilesBegin {
                                    chart_hash: chart_hash.clone(),
                                    total_files: files.len(),
                                    total_bytes,
                                },
                            )
                            .is_ok()
                            {
                                let mut ok = true;
                                for (rel_path, full_path, _) in files {
                                    if let Ok(data) = std::fs::read(&full_path) {
                                        if write_json(
                                            &mut stream,
                                            &HostMsg::TournamentChartFileHeader {
                                                rel_path,
                                                size: data.len() as u64,
                                            },
                                        )
                                        .is_err()
                                            || write_frame(&mut stream, FRAME_BIN, &data).is_err()
                                        {
                                            ok = false;
                                            break;
                                        }
                                    }
                                }
                                if ok {
                                    let _ = write_json(&mut stream, &HostMsg::TournamentChartFilesCommit { chart_hash });
                                    let _ = stream.flush();
                                    last_tx = Instant::now();
                                } else {
                                    break;
                                }
                            } else {
                                break;
                            }
                        }
                    }
                } else {
                    pending_out_chart = None;
                }
            }
            ClientMsg::TimeSyncReq { t0_ms } => {
                let _ = write_json(
                    &mut stream,
                    &HostMsg::TimeSyncResp {
                        t0_ms,
                        host_ms: mono_ms(),
                    },
                );
                let _ = stream.flush();
                last_tx = Instant::now();
            }
            ClientMsg::StartAt { target_host_ms } => {
                SYNC_START_LOCAL_MS.store(target_host_ms, Ordering::SeqCst);
            }
            ClientMsg::EndingAction { action } => {
                if assigned_slot == get_active_hub_slot() {
                    ENDING_ACTION.store(action, Ordering::SeqCst);
                }
            }
            ClientMsg::PrepareChart {
                chart_hash,
                chart_name,
                info,
                config,
                screen_w,
                screen_h,
            } => {
                set_peer_screen_size(screen_w, screen_h);
                let chart_dir = cache_root.join(&chart_hash);
                let marker = chart_dir.join(".complete");
                let cached = marker.exists();
                let _ = write_json(
                    &mut stream,
                    &HostMsg::ChartStatus {
                        chart_hash: chart_hash.clone(),
                        cached,
                    },
                );
                let _ = stream.flush();
                last_tx = Instant::now();
                if cached {
                    reset_barrier();
                    let host_cfg = sanitize_host_config(config);
                    active_chart = Some((chart_dir.clone(), chart_hash.clone(), info.clone(), host_cfg.clone()));
                    recorded_frames.clear();
                    if let Some(shared) = RECEIVER_SHARED.get() {
                        if let Ok(mut g) = shared.lock() {
                            g.game_events.clear();
                            g.transfer_progress = None;
                            g.pending_launch = Some((chart_dir, info, host_cfg));
                        }
                    }
                } else {
                    let _ = std::fs::remove_dir_all(&chart_dir);
                    let _ = std::fs::create_dir_all(&chart_dir);
                    pending_meta = Some((chart_hash, chart_name, info, config));
                }
            }
            ClientMsg::ChartFilesBegin {
                chart_hash,
                total_bytes,
                ..
            } => {
                receiving_total = total_bytes.max(1);
                receiving_done = 0;
                let name = pending_meta
                    .as_ref()
                    .filter(|m| m.0 == chart_hash)
                    .map(|m| m.1.clone())
                    .unwrap_or_else(|| chart_hash.clone());
                if let Some(shared) = RECEIVER_SHARED.get() {
                    if let Ok(mut g) = shared.lock() {
                        g.transfer_progress = Some((name, 0, receiving_total));
                    }
                }
            }
            ClientMsg::ChartFileHeader { rel_path, .. } => {
                let Ok((bin_tag, data)) = read_frame(&mut stream) else {
                    break;
                };
                if bin_tag != FRAME_BIN {
                    break;
                }
                if let Some((chart_hash, chart_name, _, _)) = &pending_meta {
                    if let Some(clean_rel) = sanitize_rel_path(&rel_path) {
                        let out_path = cache_root.join(chart_hash).join(clean_rel);
                        if let Some(parent) = out_path.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        let _ = std::fs::write(out_path, &data);
                    }
                    receiving_done += data.len() as u64;
                    if let Some(shared) = RECEIVER_SHARED.get() {
                        if let Ok(mut g) = shared.lock() {
                            g.transfer_progress =
                                Some((chart_name.clone(), receiving_done, receiving_total));
                        }
                    }
                }
            }
            ClientMsg::ChartFilesCommit { chart_hash } => {
                if let Some((meta_hash, _, info, config)) = pending_meta.take() {
                    if meta_hash == chart_hash {
                        let chart_dir = cache_root.join(&chart_hash);
                        let _ = std::fs::write(chart_dir.join(".complete"), b"ok");
                        reset_barrier();
                        let host_cfg = sanitize_host_config(config);
                        active_chart = Some((chart_dir.clone(), chart_hash.clone(), info.clone(), host_cfg.clone()));
                        recorded_frames.clear();
                        if let Some(shared) = RECEIVER_SHARED.get() {
                            if let Ok(mut g) = shared.lock() {
                                g.game_events.clear();
                                g.transfer_progress = None;
                                g.pending_launch = Some((chart_dir, info, host_cfg));
                            }
                        }
                    }
                }
            }
            ClientMsg::Reset => {
                if assigned_slot == get_active_hub_slot() {
                    recorded_frames.clear();
                    if let Some(shared) = RECEIVER_SHARED.get() {
                        if let Ok(mut g) = shared.lock() {
                            crate::weblive::push_sync_event(GameSyncEvent::Reset);
                            g.game_events.push_back(GameSyncEvent::Reset);
                        }
                    }
                }
            }
            ClientMsg::ChartEnd => {
                hub_update_client(&session_id, |s| {
                    s.chart_ready = false;
                });
                if !host_tournament_mode() && assigned_slot == get_active_hub_slot() {
                    flush_replay(&mut active_chart, &mut recorded_frames);
                    if let Some(shared) = RECEIVER_SHARED.get() {
                        if let Ok(mut g) = shared.lock() {
                            crate::weblive::push_sync_event(GameSyncEvent::ChartEnd);
                            g.game_events.push_back(GameSyncEvent::ChartEnd);
                        }
                    }
                }
            }
        }
    }

    flush_replay(&mut active_chart, &mut recorded_frames);
    if closed_by_mode_switch {
        return;
    }
    hub_unregister_client(&session_id);
    let remaining = list_hub_clients();
    HOST_HAS_CLIENT.store(!remaining.is_empty(), Ordering::SeqCst);
    if host_tournament_mode() {
        refresh_tournament_delay_if_allowed();
        if let Some(first) = remaining.first() {
            if !remaining.iter().any(|c| c.slot == get_active_hub_slot()) {
                set_active_hub_slot(first.slot);
            }
            set_connected_peer(Some(first.peer_ip.clone()));
        } else {
            set_connected_peer(None);
        }
        push_toast(format!("参赛设备已断开连接: {peer_ip}"), ToastKind::Warn);
        return;
    }
    if get_connected_peer().as_deref() == Some(peer_ip.as_str()) {
        set_connected_peer(None);
        set_peer_status(None);
        set_peer_status_tag(None);
        set_preview_cover_path(None);
        crate::track_window::set_preview_cover(None);
    }
    crate::track_window::clear_active_chart();
    crate::smtc::stop();
    reset_barrier();
    // Stop PC gameplay immediately on disconnect in normal mode instead of continuing to play!
    if let Some(shared) = RECEIVER_SHARED.get() {
        if let Ok(mut g) = shared.lock() {
            g.transfer_progress = None;
            crate::weblive::push_sync_event(GameSyncEvent::ChartEnd);
            g.game_events.push_back(GameSyncEvent::ChartEnd);
        }
    }
    push_toast(format!("平板已断开连接: {peer_ip}，已停止播放"), ToastKind::Warn);
}

fn init_receiver() -> &'static Mutex<ReceiverShared> {
    RECEIVER_SHARED.get_or_init(|| {
        thread::Builder::new()
            .name("phira-mirror-udp-discover".to_string())
            .spawn(move || {
                let Ok(sock) = UdpSocket::bind(("0.0.0.0", DISCOVERY_PORT)) else {
                    tracing::warn!("PhiraMirror: failed to bind UDP {DISCOVERY_PORT}");
                    return;
                };
                let reply = format!("{REPLY_PREFIX}{TCP_PORT}");
                let mut buf = [0u8; 256];
                loop {
                    if let Ok((n, src)) = sock.recv_from(&mut buf) {
                        if !host_tournament_mode() && &buf[..n] == DISCOVER_MAGIC {
                            let _ = sock.send_to(reply.as_bytes(), src);
                        }
                    }
                }
            })
            .ok();

        thread::Builder::new()
            .name("phira-mirror-tcp-host".to_string())
            .spawn(move || {
                let Ok(listener) = TcpListener::bind(("0.0.0.0", TCP_PORT)) else {
                    tracing::warn!("PhiraMirror: failed to bind TCP {TCP_PORT}");
                    return;
                };
                for incoming in listener.incoming().flatten() {
                    if let Ok(addr) = incoming.peer_addr() {
                        thread::spawn(move || handle_client_connection(incoming, addr));
                    }
                }
            })
            .ok();

        thread::Builder::new()
            .name("phira-mirror-pc-outbound".to_string())
            .spawn(move || {
                let Ok(udp) = UdpSocket::bind("0.0.0.0:0") else {
                    return;
                };
                let _ = udp.set_broadcast(true);
                let _ = udp.set_read_timeout(Some(Duration::from_millis(200)));
                let mut buf = [0u8; 256];

                loop {
                    if host_tournament_mode() || HOST_HAS_CLIENT.load(Ordering::SeqCst) {
                        thread::sleep(Duration::from_millis(800));
                        continue;
                    }
                    let (udp_targets, tcp_targets) = collect_pc_probe_targets();
                    for target in &udp_targets {
                        let _ = udp.send_to(PING_MAGIC, target);
                    }
                    let mut candidate: Option<SocketAddr> = None;
                    let deadline = Instant::now() + Duration::from_millis(250);
                    while Instant::now() < deadline {
                        if let Ok((n, src)) = udp.recv_from(&mut buf) {
                            if let Ok(text) = std::str::from_utf8(&buf[..n]) {
                                if let Some(port_str) = text.strip_prefix(PONG_PREFIX) {
                                    if let Ok(port) = port_str.trim().parse::<u16>() {
                                        candidate = Some(SocketAddr::new(src.ip(), port));
                                        break;
                                    }
                                }
                            }
                        } else {
                            break;
                        }
                    }

                    let mut candidates = Vec::new();
                    if let Some(c) = candidate {
                        candidates.push(c);
                    }
                    for t in tcp_targets {
                        if !candidates.contains(&t) {
                            candidates.push(t);
                        }
                    }

                    for addr in candidates {
                        if HOST_HAS_CLIENT.load(Ordering::SeqCst) {
                            break;
                        }
                        if let Ok(stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(180)) {
                            thread::spawn(move || handle_client_connection(stream, addr));
                            thread::sleep(Duration::from_millis(300));
                            if HOST_HAS_CLIENT.load(Ordering::SeqCst) {
                                break;
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(900));
                }
            })
            .ok();

        Mutex::new(ReceiverShared::default())
    })
}

pub fn enable_wasm_receiver() {
    let _ = RECEIVER_SHARED.get_or_init(|| Mutex::new(ReceiverShared::default()));
}

pub fn push_wasm_game_event(ev: GameSyncEvent) {
    let shared = RECEIVER_SHARED.get_or_init(|| Mutex::new(ReceiverShared::default()));
    if let Ok(mut g) = shared.lock() {
        g.game_events.push_back(ev);
        while g.game_events.len() > 2048 {
            g.game_events.pop_front();
        }
    }
}

pub fn clear_wasm_game_events() {
    if let Some(shared) = RECEIVER_SHARED.get() {
        if let Ok(mut g) = shared.lock() {
            g.game_events.clear();
        }
    }
}

pub fn drain_game_events() -> Vec<GameSyncEvent> {
    if !receiver_enabled() {
        return Vec::new();
    }
    #[cfg(target_arch = "wasm32")]
    let shared = match RECEIVER_SHARED.get() {
        Some(s) => s,
        None => return Vec::new(),
    };
    #[cfg(not(target_arch = "wasm32"))]
    let shared = init_receiver();
    if let Ok(mut g) = shared.lock() {
        g.game_events.drain(..).collect()
    } else {
        Vec::new()
    }
}

pub fn has_pending_launch() -> bool {
    if !receiver_enabled() {
        return false;
    }
    RECEIVER_SHARED
        .get()
        .and_then(|s| s.lock().ok().map(|g| g.pending_launch.is_some()))
        .unwrap_or(false)
}

pub fn take_chart_end_signal() -> bool {
    if !receiver_enabled() {
        return false;
    }
    let Some(shared) = RECEIVER_SHARED.get() else {
        return false;
    };
    let Ok(mut g) = shared.lock() else {
        return false;
    };
    if g.game_events.iter().any(|e| matches!(e, GameSyncEvent::ChartEnd)) {
        g.game_events.clear();
        true
    } else {
        false
    }
}

fn local_lan_ip() -> String {
    #[cfg(all(windows, feature = "server"))]
    {
        if let Ok(adapters) = ipconfig::get_adapters() {
            for adapter in adapters {
                if is_ignored_adapter(adapter.friendly_name(), adapter.description()) {
                    continue;
                }
                for ip in adapter.ip_addresses() {
                    if let IpAddr::V4(v4) = ip {
                        if is_private_lan_ipv4(*v4) {
                            return v4.to_string();
                        }
                    }
                }
            }
        }
    }
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("8.8.8.8:80")?;
            s.local_addr()
        })
        .map(|a| match a.ip() {
            IpAddr::V4(v4) => v4.to_string(),
            IpAddr::V6(v6) => v6.to_string(),
        })
        .unwrap_or_else(|_| "0.0.0.0".to_string())
}

pub fn toggle_main_stream_hotkey() {
    update_virtual_cam_config(|c| c.enabled = !c.enabled);
    if get_virtual_cam_config().enabled {
        copy_text_to_clipboard(VCAM_UDP_URL);
        push_toast("已复制媒体源 (主画面推流已开启)", ToastKind::Ok);
    } else {
        push_toast("主画面推流已关闭", ToastKind::Info);
    }
}

pub fn toggle_tap_stream_hotkey() {
    if crate::track_window::toggle_stream() {
        copy_text_to_clipboard(TAP_STREAM_UDP_URL);
        push_toast("已复制媒体源 (Tap 推流已开启)", ToastKind::Ok);
    } else {
        push_toast("Tap 推流已关闭", ToastKind::Info);
    }
}

pub fn toggle_tap_window_hotkey() {
    crate::track_window::toggle_window();
    if crate::track_window::is_open() {
        push_toast("Tap 窗口已开启", ToastKind::Info);
    } else {
        push_toast("Tap 窗口已关闭", ToastKind::Info);
    }
}

// ==================== PC DEDICATED HOST SCENE ====================

pub struct MirrorHostScene {
    load_task: LocalTask<Result<LoadingScene>>,
    next_scene: Option<NextScene>,
    lan_ip: String,
    last_chart_name: Option<String>,
    audio_devices: Vec<String>,
    btn_music_minus: RectButton,
    btn_music_plus: RectButton,
    btn_sfx_minus: RectButton,
    btn_sfx_plus: RectButton,
    btn_dev_prev: RectButton,
    btn_dev_next: RectButton,
    btn_dev_refresh: RectButton,
    btn_offline_render: RectButton,
    btn_tournament_toggle: RectButton,
    btn_tournament_pick: RectButton,
    btn_tournament_start: RectButton,
    btn_device_slots: [RectButton; 6],
    valid_ips: Vec<(String, String)>,
    tournament_picking: std::sync::Arc<AtomicBool>,
    btn_panel_tap_win: RectButton,
    btn_panel_main_stream: RectButton,
    btn_panel_tap_stream: RectButton,
    btn_panel_audio_offload: RectButton,
    btn_panel_shader_offload: RectButton,
    btn_panel_close: RectButton,
    show_panel: bool,
    bg_tex: Option<Texture2D>,
    preview_bg_tex: Option<Texture2D>,
    preview_thumb_tex: Option<(Texture2D, f32)>,
    preview_cover_ver: u64,
    shared_canvas_tex: Option<Texture2D>,
    shared_canvas_ver: u64,
    bgm_audio: Option<sasa::AudioManager>,
    bgm: Option<sasa::Music>,
    bgm_device_key: Option<String>,
    bgm_vol: f32,
}

fn try_create_waiting_bgm(vol: f32) -> Option<(sasa::AudioManager, sasa::Music)> {
    let bytes = crate::embedded_assets::read_asset("bgm.ogg")
        .or_else(|| crate::embedded_assets::read_asset("ending.ogg"))?;
    let clip = sasa::AudioClip::new(bytes).ok()?;
    let mut audio = crate::ext::create_audio_manger(&Config::default()).ok()?;
    let mut music = audio
        .create_music(
            clip,
            sasa::MusicParams {
                amplifier: vol * 0.75,
                loop_mix_time: 0.0,
                ..Default::default()
            },
        )
        .ok()?;
    let _ = music.play();
    Some((audio, music))
}

impl MirrorHostScene {
    pub fn new() -> Self {
        init_receiver();
        crate::track_window::start_offscreen_worker();
        crate::meta_window::start_offscreen_worker();
        let lan_ip = local_lan_ip();
        crate::weblive::set_lan_ip(lan_ip.clone());
        crate::weblive::start_server();
        crate::smtc::set_placeholder("正在等待连接".to_string());
        let bg_tex = crate::embedded_assets::read_asset("background.jpg")
            .and_then(|bytes| image::load_from_memory(&bytes).ok())
            .map(|img| {
            let rgba = img.resize_exact(320, 180, image::imageops::FilterType::Triangle).blur(6.0).to_rgba8();
            let tex = Texture2D::from_rgba8(rgba.width() as u16, rgba.height() as u16, rgba.as_raw());
            tex.set_filter(FilterMode::Linear);
            tex
        });
        #[cfg(not(any(target_os = "android", target_env = "ohos")))]
        let audio_devices = list_output_audio_devices();
        #[cfg(any(target_os = "android", target_env = "ohos"))]
        let audio_devices = Vec::new();
        let prefs = get_host_audio_prefs();
        let (bgm_audio, bgm) = match try_create_waiting_bgm(prefs.music_volume) {
            Some((a, m)) => (Some(a), Some(m)),
            None => (None, None),
        };
        Self {
            load_task: None,
            next_scene: None,
            lan_ip,
            last_chart_name: None,
            audio_devices,
            btn_music_minus: RectButton::new(),
            btn_music_plus: RectButton::new(),
            btn_sfx_minus: RectButton::new(),
            btn_sfx_plus: RectButton::new(),
            btn_dev_prev: RectButton::new(),
            btn_dev_next: RectButton::new(),
            btn_dev_refresh: RectButton::new(),
            btn_offline_render: RectButton::new(),
            btn_tournament_toggle: RectButton::new(),
            btn_tournament_pick: RectButton::new(),
            btn_tournament_start: RectButton::new(),
            btn_device_slots: std::array::from_fn(|_| RectButton::new()),
            valid_ips: list_valid_lan_ips(),
            tournament_picking: std::sync::Arc::new(AtomicBool::new(false)),
            btn_panel_tap_win: RectButton::new(),
            btn_panel_main_stream: RectButton::new(),
            btn_panel_tap_stream: RectButton::new(),
            btn_panel_audio_offload: RectButton::new(),
            btn_panel_shader_offload: RectButton::new(),
            btn_panel_close: RectButton::new(),
            show_panel: false,
            bg_tex,
            preview_bg_tex: None,
            preview_thumb_tex: None,
            preview_cover_ver: 0,
            shared_canvas_tex: None,
            shared_canvas_ver: u64::MAX,
            bgm_audio,
            bgm,
            bgm_device_key: prefs.output_device,
            bgm_vol: prefs.music_volume,
        }
    }

    fn sync_waiting_bgm(&mut self) {
        let prefs = get_host_audio_prefs();
        if self.bgm_device_key != prefs.output_device || (self.bgm_vol - prefs.music_volume).abs() > 0.01 {
            self.bgm = None;
            self.bgm_audio = None;
            if let Some((a, m)) = try_create_waiting_bgm(prefs.music_volume) {
                self.bgm_audio = Some(a);
                self.bgm = Some(m);
            }
            self.bgm_device_key = prefs.output_device;
            self.bgm_vol = prefs.music_volume;
        }
    }

    fn cycle_device(&mut self, delta: isize) {
        let total = self.audio_devices.len() + 1; // 0 = 系统默认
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
        update_host_audio_prefs(|p| p.output_device = next_name);
    }
}

impl Default for MirrorHostScene {
    fn default() -> Self {
        Self::new()
    }
}

impl Scene for MirrorHostScene {
    fn enter(&mut self, _tm: &mut TimeManager, _target: Option<RenderTarget>) -> Result<()> {
        if let Some(bgm) = self.bgm.as_mut() {
            if bgm.paused() {
                let _ = bgm.play();
            }
        }
        Ok(())
    }

    fn touch(&mut self, _tm: &mut TimeManager, touch: &Touch) -> Result<bool> {
        if !self.show_panel {
            return Ok(true);
        }
        if self.btn_panel_close.touch(touch) {
            self.show_panel = false;
            return Ok(true);
        }
        if self.btn_music_minus.touch(touch) {
            update_host_audio_prefs(|p| p.music_volume = ((p.music_volume * 10.0).round() / 10.0 - 0.1).clamp(0.0, 1.5));
            self.sync_waiting_bgm();
            return Ok(true);
        }
        if self.btn_music_plus.touch(touch) {
            update_host_audio_prefs(|p| p.music_volume = ((p.music_volume * 10.0).round() / 10.0 + 0.1).clamp(0.0, 1.5));
            self.sync_waiting_bgm();
            return Ok(true);
        }
        if self.btn_sfx_minus.touch(touch) {
            update_host_audio_prefs(|p| p.sfx_volume = ((p.sfx_volume * 10.0).round() / 10.0 - 0.1).clamp(0.0, 1.5));
            return Ok(true);
        }
        if self.btn_sfx_plus.touch(touch) {
            update_host_audio_prefs(|p| p.sfx_volume = ((p.sfx_volume * 10.0).round() / 10.0 + 0.1).clamp(0.0, 1.5));
            return Ok(true);
        }
        if self.btn_dev_prev.touch(touch) {
            self.cycle_device(-1);
            self.sync_waiting_bgm();
            return Ok(true);
        }
        if self.btn_dev_next.touch(touch) {
            self.cycle_device(1);
            self.sync_waiting_bgm();
            return Ok(true);
        }
        if self.btn_dev_refresh.touch(touch) {
            #[cfg(not(any(target_os = "android", target_env = "ohos")))]
            {
                self.audio_devices = list_output_audio_devices();
            }
            push_toast(format!("已刷新音频设备（共 {} 个）", self.audio_devices.len()), ToastKind::Info);
            return Ok(true);
        }
        if self.btn_panel_tap_win.touch(touch) {
            toggle_tap_window_hotkey();
            return Ok(true);
        }
        if self.btn_panel_main_stream.touch(touch) {
            toggle_main_stream_hotkey();
            return Ok(true);
        }
        if self.btn_panel_tap_stream.touch(touch) {
            toggle_tap_stream_hotkey();
            return Ok(true);
        }
        if self.btn_tournament_toggle.touch(touch) {
            let next = !host_tournament_mode();
            set_host_tournament_mode(next);
            self.valid_ips = list_valid_lan_ips();
            push_toast(
                if next {
                    "已开启赛事模式（停止主动发现，支持多平板直连）"
                } else {
                    "已退出赛事模式（恢复普通单平板模式）"
                },
                if next { ToastKind::Ok } else { ToastKind::Info },
            );
            return Ok(true);
        }
        if host_tournament_mode() {
            let clients = list_hub_clients();
            for (i, client) in clients.iter().take(6).enumerate() {
                if self.btn_device_slots[i].touch(touch) {
                    set_active_hub_slot(client.slot);
                    set_connected_peer(Some(client.peer_ip.clone()));
                    push_toast(
                        format!("当前展示设备已切换为 #{} ({})", client.slot + 1, client.peer_ip),
                        ToastKind::Info,
                    );
                    return Ok(true);
                }
            }
            if self.btn_tournament_pick.touch(touch) {
                #[cfg(all(feature = "server", not(any(target_os = "android", target_os = "ios", target_env = "ohos", target_arch = "wasm32"))))]
                if !self.tournament_picking.swap(true, Ordering::SeqCst) {
                    let picking = std::sync::Arc::clone(&self.tournament_picking);
                    thread::spawn(move || {
                        let picked = rfd::FileDialog::new()
                            .set_title("选择赛事谱面 (.pez / .zip)")
                            .add_filter("Phira Chart", &["pez", "zip"])
                            .pick_file();
                        picking.store(false, Ordering::SeqCst);
                        if let Some(path) = picked {
                            if let Err(err) = host_tournament_select_chart_from_zip(path) {
                                push_toast(format!("加载赛事谱面失败: {err}"), ToastKind::Warn);
                            }
                        }
                    });
                }
                return Ok(true);
            }
            if self.btn_tournament_start.touch(touch) {
                match host_tournament_start_all() {
                    Ok(_) => {
                        self.show_panel = false;
                    }
                    Err(err) => {
                        push_toast(format!("无法开始: {err}"), ToastKind::Warn);
                    }
                }
                return Ok(true);
            }
        } else {
            if self.btn_panel_audio_offload.touch(touch) {
                let on = toggle_host_audio_offload();
                push_toast(
                    if on {
                        "平板音频卸载: 已开启（下次进歌生效，平板静音由电脑出声）"
                    } else {
                        "平板音频卸载: 已关闭（恢复平板本地音频）"
                    },
                    if on { ToastKind::Ok } else { ToastKind::Info },
                );
                return Ok(true);
            }
            if self.btn_panel_shader_offload.touch(touch) {
                let on = toggle_host_shader_offload();
                push_toast(
                    if on {
                        "平板 Shader 卸载: 已开启（下次进歌平板免 Shader，电脑满特效）"
                    } else {
                        "平板 Shader 卸载: 已关闭（平板恢复本地 Shader）"
                    },
                    if on { ToastKind::Ok } else { ToastKind::Info },
                );
                return Ok(true);
            }
            if self.btn_offline_render.touch(touch) {
                self.show_panel = false;
                if let Some(bgm) = self.bgm.as_mut() {
                    let _ = bgm.pause();
                }
                self.next_scene = Some(NextScene::Overlay(Box::new(
                    crate::rephi::OfflineRenderSetupScene::new(),
                )));
                return Ok(true);
            }
        }
        Ok(true)
    }

    fn update(&mut self, _tm: &mut TimeManager) -> Result<()> {
        self.sync_waiting_bgm();
        if take_open_offline_render_request() {
            self.show_panel = false;
            if let Some(bgm) = self.bgm.as_mut() {
                let _ = bgm.pause();
            }
            self.next_scene = Some(NextScene::Overlay(Box::new(
                crate::rephi::OfflineRenderSetupScene::new(),
            )));
            return Ok(());
        }
        if let Some(audio) = self.bgm_audio.as_mut() {
            let _ = audio.recover_if_needed();
        }
        let pver = get_preview_cover_ver();
        if pver != self.preview_cover_ver {
            self.preview_cover_ver = pver;
            if let Some(p) = get_preview_cover_path() {
                if let Ok(bytes) = std::fs::read(&p) {
                    if let Ok(img) = image::load_from_memory(&bytes) {
                        let aspect = (img.width().max(1) as f32 / img.height().max(1) as f32).clamp(0.6, 2.6);
                        let thumb_rgba = img.to_rgba8();
                        let thumb_tex = Texture2D::from_rgba8(
                            thumb_rgba.width() as u16,
                            thumb_rgba.height() as u16,
                            thumb_rgba.as_raw(),
                        );
                        thumb_tex.set_filter(FilterMode::Linear);
                        self.preview_thumb_tex = Some((thumb_tex, aspect));

                        let blur_rgba = img
                            .resize_exact(320, 180, image::imageops::FilterType::Triangle)
                            .blur(6.0)
                            .to_rgba8();
                        let blur_tex = Texture2D::from_rgba8(
                            blur_rgba.width() as u16,
                            blur_rgba.height() as u16,
                            blur_rgba.as_raw(),
                        );
                        blur_tex.set_filter(FilterMode::Linear);
                        self.preview_bg_tex = Some(blur_tex);
                    }
                }
            } else {
                self.preview_thumb_tex = None;
                self.preview_bg_tex = None;
            }
        }
        if self.load_task.is_none() {
            let launch = init_receiver()
                .lock()
                .ok()
                .and_then(|mut g| g.pending_launch.take());
            if let Some((chart_dir, info, config)) = launch {
                self.last_chart_name = Some(info.name.clone());
                let cover_path = chart_dir.join(&info.illustration);
                let cover_opt = cover_path.exists().then_some(cover_path);
                let probed_len = std::fs::read(chart_dir.join(&info.music))
                    .ok()
                    .and_then(|b| {
                        sasa::AudioClip::probe_length(b.clone())
                            .or_else(|| sasa::AudioClip::new(b).ok().map(|c| c.length()))
                    })
                    .unwrap_or(180.0);
                crate::track_window::set_chart_cover(cover_opt.clone());
                crate::weblive::set_cover(cover_opt.clone());
                crate::weblive::set_active_chart_bundle(chart_dir.clone(), info.clone(), config.clone());
                crate::smtc::set_paused_track(
                    info.name.clone(),
                    info.composer.clone(),
                    info.level.clone(),
                    cover_opt,
                    probed_len,
                );
                match fs::fs_from_file(&chart_dir) {
                    Ok(fs) => {
                        self.load_task = Some(Box::pin(LoadingScene::new(
                            GameMode::View,
                            info,
                            config,
                            fs,
                            None,
                            None,
                            None,
                            None,
                            None,
                        )));
                    }
                    Err(err) => {
                        show_error(err.context("加载同步谱面目录失败"));
                    }
                }
            }
        }

        if let Some(task) = &mut self.load_task {
            if let Some(res) = poll_future(task.as_mut()) {
                self.load_task = None;
                match res {
                    Ok(scene) => {
                        if let Some(bgm) = self.bgm.as_mut() {
                            let _ = bgm.pause();
                        }
                        self.next_scene = Some(NextScene::Overlay(Box::new(scene)));
                    }
                    Err(err) => {
                        show_error(err.context("初始化镜像谱面失败"));
                    }
                }
            }
        }
        Ok(())
    }

    fn render(&mut self, tm: &mut TimeManager, ui: &mut Ui) -> Result<()> {
        let art_ver = crate::companion_ui::shared_artwork_version();
        if self.shared_canvas_ver != art_ver || self.shared_canvas_tex.is_none() {
            // Sample PL's exact bottom-left slice [0..2348, 400..2160] from the unified 3072x2160 blurred canvas
            // so PL, PLT, and PLM share one continuous seamless background in non-gameplay!
            let (ver, rgba) = crate::companion_ui::sample_shared_canvas_rgba(
                294,
                220,
                0.0,
                400.0 / 2160.0,
                2348.0 / 3072.0,
                1.0,
            );
            if let Some(old) = self.shared_canvas_tex.take() {
                crate::ext::queue_texture_deletion(old);
            }
            let tex = Texture2D::from_rgba8(294, 220, &rgba);
            tex.set_filter(FilterMode::Linear);
            self.shared_canvas_tex = Some(tex);
            self.shared_canvas_ver = ver;
        }

        set_camera(&ui.camera());
        let sr = ui.screen_rect();
        if let Some(tex) = self.shared_canvas_tex.or(self.preview_bg_tex).or(self.bg_tex) {
            ui.fill_rect(sr, (tex, sr, crate::ext::ScaleType::Fit, WHITE));
            // Light veil on PL so PL stays bright & clear while PLT/PLM's original alpha=146 frosted veil distinguishes them
            ui.fill_rect(sr, Color::from_rgba(8, 12, 20, 36));
        } else {
            ui.fill_rect(sr, Color::from_rgba(16, 18, 24, 255));
        }

        let transfer = init_receiver()
            .lock()
            .ok()
            .and_then(|g| g.transfer_progress.clone());
        let mut transfer_drawn = false;

        // Shared Song Showcase Card renderer (used by Tournament Preparation & Normal Song Preview)
        let draw_song_stage = |ui: &mut Ui,
                               top_right: Option<&str>,
                               meta_line: &str,
                               title: &str,
                               rows: &[(&str, &str)],
                               thumb_tex: Option<(Texture2D, f32)>| {
            let top_y = -ui.top + 0.078;
            ui.text("/")
                .pos(-0.91, top_y)
                .anchor(0.0, 0.5)
                .no_baseline()
                .size(0.64)
                .color(Color::from_rgba(88, 214, 255, 255))
                .draw_using(&crate::core::BOLD_FONT);
            ui.text("Phira Live")
                .pos(-0.87, top_y)
                .anchor(0.0, 0.5)
                .no_baseline()
                .size(0.62)
                .color(WHITE)
                .draw_using(&crate::core::BOLD_FONT);

            if let Some(tr_txt) = top_right {
                ui.text(tr_txt)
                    .pos(0.91, top_y)
                    .anchor(1.0, 0.5)
                    .no_baseline()
                    .size(0.36)
                    .color(Color::from_rgba(182, 206, 236, 235))
                    .draw_using(&crate::core::BOLD_FONT);
            }

            let stage = Rect::new(-0.91, -0.48, 1.82, 0.94);
            ui.fill_rect(stage, Color::from_rgba(8, 13, 24, 192));
            ui.fill_rect(
                Rect::new(stage.x, stage.y, stage.w, 0.004),
                Color::from_rgba(255, 255, 255, 42),
            );
            ui.fill_rect(
                Rect::new(stage.x, stage.bottom() - 0.004, stage.w, 0.004),
                Color::from_rgba(255, 255, 255, 28),
            );
            ui.fill_rect(
                Rect::new(stage.x, stage.y, 0.008, stage.h),
                Color::from_rgba(82, 214, 255, 245),
            );

            // Left: High-Res Cover Art (y = -0.41..+0.16, well above bottom divider at +0.245)
            let cov_r = Rect::new(-0.85, -0.41, 0.86, 0.57);
            ui.fill_rect(
                Rect::new(cov_r.x - 0.005, cov_r.y - 0.005, cov_r.w + 0.010, cov_r.h + 0.010),
                Color::from_rgba(255, 255, 255, 52),
            );
            if let Some((thumb, _)) = thumb_tex {
                ui.fill_rect(cov_r, (thumb, cov_r, crate::ext::ScaleType::CropCenter, WHITE));
            } else {
                ui.fill_rect(cov_r, Color::from_rgba(16, 24, 38, 245));
            }

            // Right: ID/Level, Song Title, Metadata Rows (y = -0.115..+0.131, zero overlap with divider at +0.245)
            let rx0 = 0.06;
            let rw = 0.79;
            ui.text(meta_line)
                .pos(rx0, -0.375)
                .anchor(0.0, 0.5)
                .no_baseline()
                .size(0.38)
                .color(Color::from_rgba(255, 222, 118, 248))
                .draw_using(&crate::core::PGR_FONT);

            ui.text(title)
                .pos(rx0, -0.275)
                .anchor(0.0, 0.5)
                .no_baseline()
                .size(0.68)
                .max_width(rw)
                .color(WHITE)
                .draw_using(&crate::core::BOLD_FONT);

            ui.fill_rect(
                Rect::new(rx0, -0.185, rw, 0.003),
                Color::from_rgba(255, 255, 255, 28),
            );

            let mut cy = -0.115;
            for &(lbl, val) in rows {
                ui.text(lbl)
                    .pos(rx0, cy)
                    .anchor(0.0, 0.5)
                    .no_baseline()
                    .size(0.32)
                    .color(Color::from_rgba(142, 170, 206, 225))
                    .draw_using(&crate::core::BOLD_FONT);
                let disp_v = if val.trim().is_empty() { "-" } else { val.trim() };
                ui.text(disp_v)
                    .pos(rx0 + 0.125, cy)
                    .anchor(0.0, 0.5)
                    .no_baseline()
                    .size(0.35)
                    .max_width(rw - 0.135)
                    .color(Color::from_rgba(238, 244, 255, 248))
                    .draw();
                cy += 0.082;
            }

            // Bottom Strip Divider inside Stage (y = +0.245, footer center at +0.350)
            ui.fill_rect(
                Rect::new(-0.85, 0.245, 1.70, 0.003),
                Color::from_rgba(255, 255, 255, 22),
            );
        };

        if host_tournament_mode() {
            let clients = list_hub_clients();
            let ready_cnt = clients.iter().filter(|c| c.chart_ready).count();
            let jm_str = match host_tournament_judge_mode() {
                crate::config::JudgeMode::Default => "默认",
                crate::config::JudgeMode::Phigros => "Phigros",
                crate::config::JudgeMode::Challenge => "课题模式",
            };
            let delay_ms = tournament_uniform_delay_ms();

            if let Some(brief) = get_tournament_chart_briefing() {
                let top_right = format!("{jm_str}  ·  延迟 {delay_ms}ms");
                let meta_line = match brief.info.id {
                    Some(id) => format!("#{id}  ·  {} ({:.1})", brief.info.level, brief.info.difficulty),
                    None => format!("{} ({:.1})", brief.info.level, brief.info.difficulty),
                };
                let mins = (brief.track_length as u32) / 60;
                let secs = (brief.track_length as u32) % 60;
                let dur_val = format!("{mins}:{secs:02}");
                let rows = [
                    ("曲师", brief.info.composer.as_str()),
                    ("谱师", brief.info.charter.as_str()),
                    ("画师", brief.info.illustrator.as_str()),
                    ("时长", dur_val.as_str()),
                ];
                draw_song_stage(
                    ui,
                    Some(top_right.as_str()),
                    &meta_line,
                    &brief.info.name,
                    &rows,
                    self.preview_thumb_tex,
                );

                let foot_y = 0.350;
                let all_ready = !clients.is_empty() && ready_cnt == clients.len();
                let (wait_txt, wait_col) = if clients.is_empty() {
                    ("等待设备连接".to_string(), Color::from_rgba(255, 214, 105, 240))
                } else if all_ready {
                    (format!("就绪 {ready_cnt}/{}  ·  等待开始", clients.len()), Color::from_rgba(98, 242, 168, 248))
                } else {
                    (format!("就绪 {ready_cnt}/{}", clients.len()), Color::from_rgba(255, 214, 105, 245))
                };
                ui.text(wait_txt)
                    .pos(-0.85, foot_y)
                    .anchor(0.0, 0.5)
                    .no_baseline()
                    .size(0.36)
                    .color(wait_col)
                    .draw_using(&crate::core::BOLD_FONT);

                let mut px = 0.85;
                for c in clients.iter().rev().take(8) {
                    let seat = (b'A' + (c.slot % 26)) as char;
                    let st_txt = if c.chart_ready {
                        format!("{seat} 就绪")
                    } else {
                        format!("{seat} 加载中")
                    };
                    let pw = if c.chart_ready { 0.145 } else { 0.175 };
                    px -= pw;
                    let pr = Rect::new(px, foot_y - 0.036, pw, 0.072);
                    ui.fill_rect(
                        pr,
                        if c.chart_ready {
                            Color::from_rgba(24, 96, 68, 210)
                        } else {
                            Color::from_rgba(96, 74, 22, 210)
                        },
                    );
                    ui.fill_rect(
                        Rect::new(pr.x, pr.y, 0.006, pr.h),
                        if c.chart_ready {
                            Color::from_rgba(92, 242, 164, 255)
                        } else {
                            Color::from_rgba(255, 212, 98, 255)
                        },
                    );
                    ui.text(st_txt)
                        .pos(pr.center().x + 0.003, pr.center().y)
                        .anchor(0.5, 0.5)
                        .no_baseline()
                        .size(0.30)
                        .color(WHITE)
                        .draw_using(&crate::core::BOLD_FONT);
                    px -= 0.016;
                }
            } else {
                let tr = ui
                    .text("Phira Live")
                    .pos(0.025, -0.06)
                    .anchor(0.5, 0.5)
                    .no_baseline()
                    .size(1.05)
                    .color(WHITE)
                    .draw_using(&crate::core::BOLD_FONT);
                ui.text("/")
                    .pos(tr.x - 0.025, -0.06)
                    .anchor(1.0, 0.5)
                    .no_baseline()
                    .size(1.05)
                    .color(Color::from_rgba(92, 210, 255, 255))
                    .draw_using(&crate::core::BOLD_FONT);

                let sub = if clients.is_empty() {
                    "等待设备连接".to_string()
                } else {
                    format!("已连接 {} 台设备  ·  等待选择谱面", clients.len())
                };
                ui.text(sub)
                    .pos(0.0, 0.09)
                    .anchor(0.5, 0.5)
                    .no_baseline()
                    .size(0.46)
                    .color(if clients.is_empty() {
                        Color::from_rgba(255, 214, 105, 245)
                    } else {
                        Color::from_rgba(105, 245, 155, 248)
                    })
                    .draw_using(&crate::core::BOLD_FONT);
            }
        } else if let Some(preview) = get_peer_chart_preview() {
            // Normal Mode Song Preview: reuse Tournament Stage Card layout cleanly
            let peer_label = get_connected_peer().map(|p| format!("已连接 {p}"));
            let level_part = match preview.difficulty {
                Some(d) if d > 0.0 => format!("{} ({d:.1})", preview.level),
                _ => preview.level.clone(),
            };
            let meta_line = match preview.id {
                Some(id) => format!("#{id}  ·  {level_part}"),
                None => level_part,
            };
            let rows = [
                ("曲师", preview.composer.as_str()),
                ("谱师", preview.charter.as_str()),
                ("画师", preview.illustrator.as_str()),
            ];
            draw_song_stage(
                ui,
                peer_label.as_deref(),
                &meta_line,
                &preview.name,
                &rows,
                self.preview_thumb_tex,
            );

            let foot_y = 0.350;
            if let Some((ref name, done, total)) = transfer {
                transfer_drawn = true;
                let ratio = (done as f32 / total.max(1) as f32).clamp(0.0, 1.0);
                ui.text(format!(
                    "正在接收 {name}  {:.1}/{:.1} MB ({:.0}%)",
                    done as f64 / 1048576.0,
                    total as f64 / 1048576.0,
                    ratio * 100.0
                ))
                .pos(-0.85, foot_y)
                .anchor(0.0, 0.5)
                .no_baseline()
                .size(0.32)
                .max_width(0.90)
                .color(Color::from_rgba(110, 218, 255, 248))
                .draw_using(&crate::core::BOLD_FONT);
                let bar_bg = Rect::new(0.10, foot_y - 0.014, 0.75, 0.028);
                ui.fill_rect(bar_bg, semi_white(0.18));
                ui.fill_rect(
                    Rect::new(bar_bg.x, bar_bg.y, bar_bg.w * ratio, bar_bg.h),
                    Color::from_rgba(70, 195, 255, 255),
                );
            } else {
                ui.text("等待开始")
                    .pos(-0.85, foot_y)
                    .anchor(0.0, 0.5)
                    .no_baseline()
                    .size(0.36)
                    .color(Color::from_rgba(105, 245, 155, 245))
                    .draw_using(&crate::core::BOLD_FONT);
            }
        } else {
            // Clean minimalist idle display (Normal Mode, no song selected)
            let title_y = -0.06;
            let tr = ui
                .text("Phira Live")
                .pos(0.025, title_y)
                .anchor(0.5, 0.5)
                .no_baseline()
                .size(1.05)
                .color(WHITE)
                .draw_using(&crate::core::BOLD_FONT);
            ui.text("/")
                .pos(tr.x - 0.025, title_y)
                .anchor(1.0, 0.5)
                .no_baseline()
                .size(1.05)
                .color(Color::from_rgba(92, 210, 255, 255))
                .draw_using(&crate::core::BOLD_FONT);

            let status_y = 0.09;
            if let Some(peer) = get_connected_peer() {
                let status_line = get_peer_status()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| format!("已连接到 {peer}"));
                if let Some(tag) = get_peer_status_tag() {
                    let main_w = ui.text(&status_line).size(0.48).measure().w;
                    let tag_w = ui.text(&tag).size(0.42).measure().w;
                    let gap = 0.025;
                    let total_w = main_w + gap + tag_w;
                    let start_x = -total_w * 0.5;
                    ui.text(status_line)
                        .pos(start_x, status_y)
                        .anchor(0.0, 0.5)
                        .size(0.48)
                        .color(Color::from_rgba(105, 245, 155, 255))
                        .draw();
                    ui.text(tag)
                        .pos(start_x + main_w + gap, status_y)
                        .anchor(0.0, 0.5)
                        .size(0.42)
                        .color(Color::new(0.62, 0.67, 0.76, 0.90))
                        .draw();
                } else {
                    ui.text(status_line)
                        .pos(0.0, status_y)
                        .anchor(0.5, 0.5)
                        .size(0.48)
                        .max_width(1.6)
                        .color(Color::from_rgba(105, 245, 155, 255))
                        .draw();
                }
            } else {
                ui.text("正在等待连接")
                    .pos(0.0, status_y)
                    .anchor(0.5, 0.5)
                    .size(0.48)
                    .color(Color::from_rgba(255, 214, 105, 255))
                    .draw();
            }
        }

        if !transfer_drawn {
            if let Some((name, done, total)) = transfer {
                let ratio = (done as f32 / total.max(1) as f32).clamp(0.0, 1.0);
                let bar_bg = Rect::new(-0.48, 0.27, 0.96, 0.032);
                ui.fill_rect(bar_bg, semi_white(0.18));
                ui.fill_rect(
                    Rect::new(bar_bg.x, bar_bg.y, bar_bg.w * ratio, bar_bg.h),
                    Color::from_rgba(70, 195, 255, 255),
                );
                ui.text(format!(
                    "正在接收谱面《{name}》 {:.2} / {:.2} MB ({:.0}%)",
                    done as f64 / 1048576.0,
                    total as f64 / 1048576.0,
                    ratio * 100.0
                ))
                .pos(0.0, 0.34)
                .anchor(0.5, 0.5)
                .size(0.32)
                .color(WHITE)
                .draw();
            } else if self.load_task.is_some() {
                ui.full_loading("正在加载同步谱面...", tm.now() as f32);
            }
        } else if self.load_task.is_some() {
            ui.full_loading("正在加载同步谱面...", tm.now() as f32);
        }

        // Control Panel Overlay (toggled by Ctrl + ,)
        if self.show_panel {
            ui.fill_rect(sr, Color::from_rgba(8, 10, 16, 175));
            let card = Rect::new(-0.78, -0.47, 1.56, 0.94);
            ui.fill_rect(card, Color::from_rgba(22, 27, 38, 245));

            ui.text("控制面板")
                .pos(-0.70, -0.39)
                .anchor(0.0, 0.5)
                .size(0.56)
                .color(WHITE)
                .draw();

            let r_close = Rect::new(0.56, -0.425, 0.14, 0.070);
            self.btn_panel_close.set(ui, r_close);
            ui.fill_rect(r_close, semi_white(0.15));
            ui.text("关闭")
                .pos(r_close.center().x, r_close.center().y)
                .anchor(0.5, 0.5)
                .size(0.34)
                .color(WHITE)
                .draw();

            let prefs = get_host_audio_prefs();
            let y1 = -0.24;
            ui.text(format!("音乐音量: {:.0}%", prefs.music_volume * 100.0))
                .pos(-0.70, y1)
                .anchor(0.0, 0.5)
                .size(0.38)
                .color(WHITE)
                .draw();
            let r_mm = Rect::new(-0.26, y1 - 0.032, 0.09, 0.064);
            self.btn_music_minus.set(ui, r_mm);
            ui.fill_rect(r_mm, semi_white(0.16));
            ui.text("-").pos(r_mm.center().x, r_mm.center().y).anchor(0.5, 0.5).size(0.45).color(WHITE).draw();

            let r_mp = Rect::new(-0.14, y1 - 0.032, 0.09, 0.064);
            self.btn_music_plus.set(ui, r_mp);
            ui.fill_rect(r_mp, semi_white(0.16));
            ui.text("+").pos(r_mp.center().x, r_mp.center().y).anchor(0.5, 0.5).size(0.45).color(WHITE).draw();

            ui.text(format!("打击音效: {:.0}%", prefs.sfx_volume * 100.0))
                .pos(0.04, y1)
                .anchor(0.0, 0.5)
                .size(0.38)
                .color(WHITE)
                .draw();
            let r_sm = Rect::new(0.48, y1 - 0.032, 0.09, 0.064);
            self.btn_sfx_minus.set(ui, r_sm);
            ui.fill_rect(r_sm, semi_white(0.16));
            ui.text("-").pos(r_sm.center().x, r_sm.center().y).anchor(0.5, 0.5).size(0.45).color(WHITE).draw();

            let r_sp = Rect::new(0.60, y1 - 0.032, 0.09, 0.064);
            self.btn_sfx_plus.set(ui, r_sp);
            ui.fill_rect(r_sp, semi_white(0.16));
            ui.text("+").pos(r_sp.center().x, r_sp.center().y).anchor(0.5, 0.5).size(0.45).color(WHITE).draw();

            let y2 = -0.09;
            let dev_label = prefs.output_device.as_deref().unwrap_or("系统默认输出设备");
            ui.text(format!("输出设备: {dev_label}"))
                .pos(-0.70, y2)
                .anchor(0.0, 0.5)
                .size(0.35)
                .max_width(0.95)
                .color(Color::from_rgba(140, 210, 255, 255))
                .draw();
            let r_dp = Rect::new(0.30, y2 - 0.032, 0.09, 0.064);
            self.btn_dev_prev.set(ui, r_dp);
            ui.fill_rect(r_dp, semi_white(0.16));
            ui.text("<").pos(r_dp.center().x, r_dp.center().y).anchor(0.5, 0.5).size(0.42).color(WHITE).draw();

            let r_dn = Rect::new(0.41, y2 - 0.032, 0.09, 0.064);
            self.btn_dev_next.set(ui, r_dn);
            ui.fill_rect(r_dn, semi_white(0.16));
            ui.text(">").pos(r_dn.center().x, r_dn.center().y).anchor(0.5, 0.5).size(0.42).color(WHITE).draw();

            let r_dr = Rect::new(0.52, y2 - 0.032, 0.17, 0.064);
            self.btn_dev_refresh.set(ui, r_dr);
            ui.fill_rect(r_dr, Color::from_rgba(55, 115, 185, 210));
            ui.text("刷新").pos(r_dr.center().x, r_dr.center().y).anchor(0.5, 0.5).size(0.34).color(WHITE).draw();

            let y3 = 0.04;
            let r_tw = Rect::new(-0.70, y3, 0.44, 0.078);
            self.btn_panel_tap_win.set(ui, r_tw);
            ui.fill_rect(r_tw, if crate::track_window::is_open() { Color::from_rgba(50, 165, 95, 225) } else { semi_white(0.14) });
            ui.text(if crate::track_window::is_open() { "Tap 窗口: 开 (F8)" } else { "Tap 窗口: 关 (F8)" })
                .pos(r_tw.center().x, r_tw.center().y).anchor(0.5, 0.5).size(0.32).color(WHITE).draw();

            let r_ms = Rect::new(-0.22, y3, 0.44, 0.078);
            self.btn_panel_main_stream.set(ui, r_ms);
            ui.fill_rect(r_ms, if get_virtual_cam_config().enabled { Color::from_rgba(50, 165, 95, 225) } else { semi_white(0.14) });
            ui.text(if get_virtual_cam_config().enabled { "主画面推流: 开 (F9)" } else { "主画面推流: 关 (F9)" })
                .pos(r_ms.center().x, r_ms.center().y).anchor(0.5, 0.5).size(0.32).color(WHITE).draw();

            let r_ts = Rect::new(0.26, y3, 0.44, 0.078);
            self.btn_panel_tap_stream.set(ui, r_ts);
            ui.fill_rect(r_ts, if crate::track_window::is_stream_enabled() { Color::from_rgba(50, 165, 95, 225) } else { semi_white(0.14) });
            ui.text(if crate::track_window::is_stream_enabled() { "Tap 推流: 开 (F10)" } else { "Tap 推流: 关 (F10)" })
                .pos(r_ts.center().x, r_ts.center().y).anchor(0.5, 0.5).size(0.32).color(WHITE).draw();

            if host_tournament_mode() {
                // Tournament mode: hide both offload toggles and offline render;
                // show all valid NIC IPs, connected device selector, chart picker, and synchronized start.
                let r_exit_tm = Rect::new(0.24, -0.425, 0.29, 0.070);
                self.btn_tournament_toggle.set(ui, r_exit_tm);
                ui.fill_rect(r_exit_tm, Color::from_rgba(195, 75, 65, 225));
                ui.text("退出赛事模式")
                    .pos(r_exit_tm.center().x, r_exit_tm.center().y)
                    .anchor(0.5, 0.5)
                    .size(0.32)
                    .color(WHITE)
                    .draw();

                let ip_line = if self.valid_ips.is_empty() {
                    format!("有效网卡 IP: {}", self.lan_ip)
                } else {
                    let joined: Vec<String> = self
                        .valid_ips
                        .iter()
                        .map(|(name, ip)| format!("{name}: {ip}"))
                        .collect();
                    format!("有效网卡 IP: {}", joined.join("  |  "))
                };
                ui.text(ip_line)
                    .pos(-0.70, 0.145)
                    .anchor(0.0, 0.5)
                    .size(0.28)
                    .max_width(1.40)
                    .color(Color::from_rgba(140, 225, 255, 240))
                    .draw();

                let clients = list_hub_clients();
                let active_slot = get_active_hub_slot();
                let ready_cnt = clients.iter().filter(|c| c.chart_ready).count();
                ui.text(format!(
                    "已连接设备 ({} 台，已就绪 {}/{}) — 点击切换当前展示：",
                    clients.len(),
                    ready_cnt,
                    clients.len()
                ))
                .pos(-0.70, 0.195)
                .anchor(0.0, 0.5)
                .size(0.27)
                .color(semi_white(0.82))
                .draw();

                if clients.is_empty() {
                    ui.text("暂无已连接平板，请在平板主页连点左侧 9 次输入上方 IP 加入")
                        .pos(-0.70, 0.245)
                        .anchor(0.0, 0.5)
                        .size(0.26)
                        .color(Color::from_rgba(255, 214, 105, 225))
                        .draw();
                } else {
                    for (i, client) in clients.iter().take(6).enumerate() {
                        let col = (i % 3) as f32;
                        let row = (i / 3) as f32;
                        let r_dev = Rect::new(-0.70 + col * 0.475, 0.220 + row * 0.056, 0.455, 0.048);
                        self.btn_device_slots[i].set(ui, r_dev);
                        let is_active = client.slot == active_slot;
                        ui.fill_rect(
                            r_dev,
                            if is_active {
                                Color::from_rgba(50, 165, 95, 230)
                            } else {
                                semi_white(0.14)
                            },
                        );
                        let state = if client.chart_ready { "就绪" } else { "等待" };
                        let tag = if is_active { "★" } else { "" };
                        ui.text(format!("#{}{} {} [{}]", client.slot + 1, tag, client.peer_ip, state))
                            .pos(r_dev.center().x, r_dev.center().y)
                            .anchor(0.5, 0.5)
                            .size(0.25)
                            .color(WHITE)
                            .draw();
                    }
                }

                let chart_label = get_host_tournament_chart_name()
                    .map(|n| format!("选谱: {n}"))
                    .unwrap_or_else(|| "选择赛事谱面 (.pez/.zip)".to_string());
                let r_pick = Rect::new(-0.70, 0.340, 0.86, 0.064);
                self.btn_tournament_pick.set(ui, r_pick);
                ui.fill_rect(r_pick, Color::from_rgba(55, 115, 185, 230));
                ui.text(chart_label)
                    .pos(r_pick.center().x, r_pick.center().y)
                    .anchor(0.5, 0.5)
                    .size(0.30)
                    .max_width(0.82)
                    .color(WHITE)
                    .draw();

                let r_start = Rect::new(0.19, 0.340, 0.51, 0.064);
                self.btn_tournament_start.set(ui, r_start);
                ui.fill_rect(r_start, Color::from_rgba(48, 175, 102, 235));
                ui.text("同时开打")
                    .pos(r_start.center().x, r_start.center().y)
                    .anchor(0.5, 0.5)
                    .size(0.34)
                    .color(WHITE)
                    .draw();
            } else {
                let y4 = 0.16;
                let ao = host_audio_offload();
                let r_ao = Rect::new(-0.70, y4, 0.68, 0.078);
                self.btn_panel_audio_offload.set(ui, r_ao);
                ui.fill_rect(r_ao, if ao { Color::from_rgba(50, 165, 95, 225) } else { semi_white(0.14) });
                ui.text(if ao { "平板音频卸载: 开（电脑出声）" } else { "平板音频卸载: 关" })
                    .pos(r_ao.center().x, r_ao.center().y).anchor(0.5, 0.5).size(0.32).color(WHITE).draw();

                let so = host_shader_offload();
                let r_so = Rect::new(0.02, y4, 0.68, 0.078);
                self.btn_panel_shader_offload.set(ui, r_so);
                ui.fill_rect(r_so, if so { Color::from_rgba(50, 165, 95, 225) } else { semi_white(0.14) });
                ui.text(if so { "平板 Shader 卸载: 开（电脑满特效）" } else { "平板 Shader 卸载: 关" })
                    .pos(r_so.center().x, r_so.center().y).anchor(0.5, 0.5).size(0.32).color(WHITE).draw();

                let r_off = Rect::new(-0.70, 0.28, 0.68, 0.078);
                self.btn_offline_render.set(ui, r_off);
                ui.fill_rect(r_off, Color::from_rgba(55, 115, 185, 230));
                ui.text("离线渲染 (.rephi)")
                    .pos(r_off.center().x, r_off.center().y)
                    .anchor(0.5, 0.5)
                    .size(0.36)
                    .color(WHITE)
                    .draw();

                let r_tm = Rect::new(0.02, 0.28, 0.68, 0.078);
                self.btn_tournament_toggle.set(ui, r_tm);
                ui.fill_rect(r_tm, Color::from_rgba(165, 110, 42, 230));
                ui.text("赛事模式 (实验)")
                    .pos(r_tm.center().x, r_tm.center().y)
                    .anchor(0.5, 0.5)
                    .size(0.36)
                    .color(WHITE)
                    .draw();
            }

            ui.text(format!("WebLive: http://{}:{}", self.lan_ip, crate::weblive::WEBLIVE_PORT))
                .pos(0.0, 0.415)
                .anchor(0.5, 0.5)
                .size(0.30)
                .color(Color::from_rgba(130, 210, 255, 235))
                .draw();
        }

        Ok(())
    }

    fn next_scene(&mut self, _tm: &mut TimeManager) -> NextScene {
        self.next_scene.take().unwrap_or_default()
    }
}
