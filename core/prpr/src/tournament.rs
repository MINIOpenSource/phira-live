//! Tournament management engine for Phira Live:
//! - Persistent device-to-player roster & seat/team binding (`tournament_roster.json`)
//! - Match formats (`Points`, `BO1`, `BO3`, `BO5`, `BO7`), Red vs Blue series tracking, and remake rollback
//! - Persistent Map Pool (`tournament_pool.json`) & Client-Server Collaborative Ban/Pick (BP) state machine
//! - Multi-screen broadcast layout state (`1P Single` / `2P Dual` / `4P Quad`) within the single Spout2 canvas

use crate::info::ChartInfo;
use once_cell::sync::OnceCell;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::Mutex,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
pub enum TournamentFormat {
    #[default]
    Points,
    Bo1,
    Bo3,
    Bo5,
    Bo7,
}

impl TournamentFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::Points => "积分赛",
            Self::Bo1 => "BO1",
            Self::Bo3 => "BO3",
            Self::Bo5 => "BO5",
            Self::Bo7 => "BO7",
        }
    }

    pub fn is_bo(self) -> bool {
        !matches!(self, Self::Points)
    }

    pub fn target_wins(self) -> u8 {
        match self {
            Self::Points => 0,
            Self::Bo1 => 1,
            Self::Bo3 => 2,
            Self::Bo5 => 3,
            Self::Bo7 => 4,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
pub enum TournamentViewMode {
    #[default]
    Single = 0,
    Dual = 1,
    Quad = 2,
}

impl TournamentViewMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Single => "单屏",
            Self::Dual => "双屏",
            Self::Quad => "四屏",
        }
    }
}

pub fn team_label(team: u8) -> &'static str {
    match team {
        1 => "红方",
        2 => "蓝方",
        _ => "个人",
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RosterBinding {
    pub client_id: String,
    pub player_name: String,
    pub preferred_slot: u8,
    /// 0 = none/individual, 1 = Red, 2 = Blue
    #[serde(default)]
    pub team: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PoolItemStatus {
    #[default]
    Available,
    Banned {
        by_team: u8,
        by_name: String,
    },
    Picked {
        by_team: u8,
        by_name: String,
    },
    Played {
        winner_team: u8,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TournamentPoolEntry {
    pub chart_key: String,
    pub tag: String,
    pub title: String,
    pub composer: String,
    #[serde(default)]
    pub charter: String,
    #[serde(default)]
    pub illustrator: String,
    pub level: String,
    pub difficulty: f32,
    #[serde(default)]
    pub total_notes: u32,
    #[serde(default)]
    pub track_length: f64,
    #[serde(default)]
    pub avg_nps: f32,
    #[serde(default)]
    pub peak_nps: u32,
    #[serde(default)]
    pub status: PoolItemStatus,
    pub chart_dir: PathBuf,
    #[serde(default)]
    pub cover_path: Option<PathBuf>,
    #[serde(default)]
    pub cover_thumb_b64: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PoolChartWire {
    pub chart_key: String,
    pub tag: String,
    pub title: String,
    pub composer: String,
    #[serde(default)]
    pub charter: String,
    #[serde(default)]
    pub illustrator: String,
    pub level: String,
    pub difficulty: f32,
    #[serde(default)]
    pub total_notes: u32,
    #[serde(default)]
    pub track_length: f32,
    #[serde(default)]
    pub avg_nps: f32,
    #[serde(default)]
    pub peak_nps: u32,
    /// 0 = Available, 1 = Banned, 2 = Picked, 3 = Played
    pub status_code: u8,
    pub status_team: u8,
    pub status_by: String,
    #[serde(default)]
    pub cover_jpeg_b64: String,
}

impl From<&TournamentPoolEntry> for PoolChartWire {
    fn from(e: &TournamentPoolEntry) -> Self {
        let (status_code, status_team, status_by) = match &e.status {
            PoolItemStatus::Available => (0, 0, String::new()),
            PoolItemStatus::Banned { by_team, by_name } => (1, *by_team, by_name.clone()),
            PoolItemStatus::Picked { by_team, by_name } => (2, *by_team, by_name.clone()),
            PoolItemStatus::Played { winner_team } => (3, *winner_team, String::new()),
        };
        Self {
            chart_key: e.chart_key.clone(),
            tag: e.tag.clone(),
            title: e.title.clone(),
            composer: e.composer.clone(),
            charter: e.charter.clone(),
            illustrator: e.illustrator.clone(),
            level: e.level.clone(),
            difficulty: e.difficulty,
            total_notes: e.total_notes,
            track_length: e.track_length as f32,
            avg_nps: e.avg_nps,
            peak_nps: e.peak_nps,
            status_code,
            status_team,
            status_by,
            cover_jpeg_b64: e.cover_thumb_b64.clone(),
        }
    }
}

pub fn encode_cover_thumb_b64(cover_path: &std::path::Path) -> String {
    use base64::Engine as _;
    let Ok(raw) = std::fs::read(cover_path) else {
        return String::new();
    };
    let Ok(img) = image::load_from_memory(&raw) else {
        return String::new();
    };
    let rgb = img
        .resize_to_fill(320, 180, image::imageops::FilterType::Triangle)
        .to_rgb8();
    let mut out = Vec::with_capacity(16 * 1024);
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 78);
    if enc
        .encode(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
        .is_err()
    {
        return String::new();
    }
    base64::engine::general_purpose::STANDARD.encode(&out)
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct TournamentSyncPayload {
    pub my_slot: u8,
    pub my_name: String,
    pub my_team: u8,
    pub format_label: String,
    pub is_bo: bool,
    pub target_wins: u8,
    pub red_name: String,
    pub blue_name: String,
    pub red_wins: u8,
    pub blue_wins: u8,
    pub turn_active: bool,
    pub turn_team: u8,
    pub turn_slot: Option<u8>,
    pub turn_is_pick: bool,
    pub picked_key: Option<String>,
    pub pool: Vec<PoolChartWire>,
}

impl TournamentSyncPayload {
    pub fn is_my_turn(&self) -> bool {
        if !self.turn_active {
            return false;
        }
        if let Some(req_slot) = self.turn_slot {
            return self.my_slot == req_slot;
        }
        if self.turn_team > 0 {
            if self.my_team > 0 {
                return self.my_team == self.turn_team;
            }
            // Fallback when teams haven't been tagged explicitly: Slot A (0) = Red (1), Slot B (1) = Blue (2)
            return (self.turn_team == 1 && self.my_slot == 0)
                || (self.turn_team == 2 && self.my_slot == 1);
        }
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BpTurn {
    pub team: u8,
    pub slot: Option<u8>,
    pub is_pick: bool,
}

#[derive(Clone, Debug)]
pub struct MatchSeriesSummary {
    pub format: TournamentFormat,
    pub red_name: String,
    pub blue_name: String,
    pub red_wins: u8,
    pub blue_wins: u8,
    pub target_wins: u8,
    pub last_round_winner: Option<u8>,
    pub current_turn: Option<BpTurn>,
    pub bp_queue_remaining: usize,
    pub picked_key: Option<String>,
    pub auto_dispatch_pick: bool,
    pub view_mode: TournamentViewMode,
    pub dual_left: u8,
    pub dual_right: u8,
}

#[derive(Serialize, Deserialize, Default)]
struct PersistedPoolFile {
    format: TournamentFormat,
    red_name: String,
    blue_name: String,
    auto_dispatch_pick: bool,
    pool: Vec<TournamentPoolEntry>,
}

struct TournamentEngine {
    roster: HashMap<String, RosterBinding>,
    format: TournamentFormat,
    red_name: String,
    blue_name: String,
    red_wins: u8,
    blue_wins: u8,
    last_round_winner: Option<u8>,
    round_series_counted: bool,
    pool: Vec<TournamentPoolEntry>,
    current_turn: Option<BpTurn>,
    bp_queue: VecDeque<BpTurn>,
    picked_key: Option<String>,
    auto_dispatch_pick: bool,
    view_mode: TournamentViewMode,
    dual_left: u8,
    dual_right: u8,
}

impl Default for TournamentEngine {
    fn default() -> Self {
        Self {
            roster: HashMap::new(),
            format: TournamentFormat::Points,
            red_name: "红方".to_string(),
            blue_name: "蓝方".to_string(),
            red_wins: 0,
            blue_wins: 0,
            last_round_winner: None,
            round_series_counted: false,
            pool: Vec::new(),
            current_turn: None,
            bp_queue: VecDeque::new(),
            picked_key: None,
            auto_dispatch_pick: false,
            view_mode: TournamentViewMode::Single,
            dual_left: 0,
            dual_right: 1,
        }
    }
}

impl TournamentEngine {
    fn server_dir() -> Option<PathBuf> {
        #[cfg(all(target_os = "windows", feature = "server"))]
        {
            let dir = crate::embedded_assets::desktop_app_dir("server");
            let _ = std::fs::create_dir_all(&dir);
            Some(dir)
        }
        #[cfg(not(all(target_os = "windows", feature = "server")))]
        {
            None
        }
    }

    fn load_from_disk() -> Self {
        let mut eng = Self::default();
        if let Some(dir) = Self::server_dir() {
            if let Ok(raw) = std::fs::read_to_string(dir.join("tournament_roster.json")) {
                if let Ok(list) = serde_json::from_str::<Vec<RosterBinding>>(&raw) {
                    for item in list {
                        eng.roster.insert(item.client_id.clone(), item);
                    }
                }
            }
            if let Ok(raw) = std::fs::read_to_string(dir.join("tournament_pool.json")) {
                if let Ok(saved) = serde_json::from_str::<PersistedPoolFile>(&raw) {
                    eng.format = saved.format;
                    if !saved.red_name.trim().is_empty() {
                        eng.red_name = saved.red_name;
                    }
                    if !saved.blue_name.trim().is_empty() {
                        eng.blue_name = saved.blue_name;
                    }
                    eng.auto_dispatch_pick = saved.auto_dispatch_pick;
                    eng.pool = saved
                        .pool
                        .into_iter()
                        .filter(|e| e.chart_dir.join("info.yml").exists())
                        .map(|mut e| {
                            if e.cover_thumb_b64.is_empty() {
                                if let Some(ref cp) = e.cover_path {
                                    e.cover_thumb_b64 = encode_cover_thumb_b64(cp);
                                }
                            }
                            e
                        })
                        .collect();
                    eng.picked_key = eng
                        .pool
                        .iter()
                        .find(|e| matches!(e.status, PoolItemStatus::Picked { .. }))
                        .map(|e| e.chart_key.clone());
                }
            }
        }
        eng
    }

    fn save_roster(&self) {
        if let Some(dir) = Self::server_dir() {
            let mut list: Vec<&RosterBinding> = self.roster.values().collect();
            list.sort_by_key(|r| r.preferred_slot);
            if let Ok(json) = serde_json::to_string_pretty(&list) {
                let _ = std::fs::write(dir.join("tournament_roster.json"), json);
            }
        }
    }

    fn save_pool(&self) {
        if let Some(dir) = Self::server_dir() {
            let payload = PersistedPoolFile {
                format: self.format,
                red_name: self.red_name.clone(),
                blue_name: self.blue_name.clone(),
                auto_dispatch_pick: self.auto_dispatch_pick,
                pool: self.pool.clone(),
            };
            if let Ok(json) = serde_json::to_string_pretty(&payload) {
                let _ = std::fs::write(dir.join("tournament_pool.json"), json);
            }
        }
    }

    fn next_auto_tag(&self, level_str: &str) -> String {
        let upper = level_str.to_ascii_uppercase();
        let prefix = if upper.contains("AT") {
            "AT"
        } else if upper.contains("IN") {
            "IN"
        } else if upper.contains("HD") {
            "HD"
        } else if upper.contains("EZ") {
            "EZ"
        } else if upper.contains("SP") {
            "SP"
        } else {
            "MP"
        };
        let mut idx = 1u32;
        loop {
            let cand = format!("{prefix}{idx}");
            if !self.pool.iter().any(|p| p.tag.eq_ignore_ascii_case(&cand)) {
                return cand;
            }
            idx += 1;
        }
    }
}

static ENGINE: OnceCell<Mutex<TournamentEngine>> = OnceCell::new();
static CLIENT_SYNC_STATE: OnceCell<Mutex<Option<TournamentSyncPayload>>> = OnceCell::new();

fn engine() -> &'static Mutex<TournamentEngine> {
    ENGINE.get_or_init(|| Mutex::new(TournamentEngine::load_from_disk()))
}

// ==================== CLIENT-SIDE SYNC CACHE ====================

pub fn set_client_sync_state(state: Option<TournamentSyncPayload>) {
    if let Ok(mut g) = CLIENT_SYNC_STATE.get_or_init(|| Mutex::new(None)).lock() {
        *g = state;
    }
}

pub fn get_client_sync_state() -> Option<TournamentSyncPayload> {
    CLIENT_SYNC_STATE
        .get()
        .and_then(|c| c.lock().ok().and_then(|g| g.clone()))
}

// ==================== ROSTER & SEAT BINDING ====================

pub fn lookup_roster(client_id: &str) -> Option<RosterBinding> {
    engine()
        .lock()
        .ok()
        .and_then(|g| g.roster.get(client_id).cloned())
}

pub fn list_roster() -> Vec<RosterBinding> {
    if let Ok(g) = engine().lock() {
        let mut v: Vec<RosterBinding> = g.roster.values().cloned().collect();
        v.sort_by_key(|r| r.preferred_slot);
        v
    } else {
        Vec::new()
    }
}

pub fn reserved_roster_slots_except(client_id: &str) -> Vec<u8> {
    if let Ok(g) = engine().lock() {
        g.roster
            .values()
            .filter(|r| r.client_id != client_id)
            .map(|r| r.preferred_slot)
            .collect()
    } else {
        Vec::new()
    }
}

pub fn upsert_roster_binding(client_id: &str, player_name: String, slot: u8, team: u8) {
    if client_id.is_empty() {
        return;
    }
    if let Ok(mut g) = engine().lock() {
        g.roster.insert(
            client_id.to_string(),
            RosterBinding {
                client_id: client_id.to_string(),
                player_name,
                preferred_slot: slot,
                team: team.min(2),
            },
        );
        g.save_roster();
    }
}

pub fn remove_roster_binding(client_id: &str) {
    if let Ok(mut g) = engine().lock() {
        if g.roster.remove(client_id).is_some() {
            g.save_roster();
        }
    }
}

// ==================== SERIES, FORMAT & MULTI-VIEW ====================

pub fn get_match_summary() -> MatchSeriesSummary {
    if let Ok(g) = engine().lock() {
        MatchSeriesSummary {
            format: g.format,
            red_name: g.red_name.clone(),
            blue_name: g.blue_name.clone(),
            red_wins: g.red_wins,
            blue_wins: g.blue_wins,
            target_wins: g.format.target_wins(),
            last_round_winner: g.last_round_winner,
            current_turn: g.current_turn,
            bp_queue_remaining: g.bp_queue.len(),
            picked_key: g.picked_key.clone(),
            auto_dispatch_pick: g.auto_dispatch_pick,
            view_mode: g.view_mode,
            dual_left: g.dual_left,
            dual_right: g.dual_right,
        }
    } else {
        MatchSeriesSummary {
            format: TournamentFormat::Points,
            red_name: "红方".to_string(),
            blue_name: "蓝方".to_string(),
            red_wins: 0,
            blue_wins: 0,
            target_wins: 0,
            last_round_winner: None,
            current_turn: None,
            bp_queue_remaining: 0,
            picked_key: None,
            auto_dispatch_pick: false,
            view_mode: TournamentViewMode::Single,
            dual_left: 0,
            dual_right: 1,
        }
    }
}

pub fn set_tournament_format(fmt: TournamentFormat) {
    if let Ok(mut g) = engine().lock() {
        if g.format != fmt {
            g.format = fmt;
            g.red_wins = 0;
            g.blue_wins = 0;
            g.last_round_winner = None;
            g.round_series_counted = false;
            g.save_pool();
        }
    }
}

pub fn set_team_names(red: Option<String>, blue: Option<String>) {
    if let Ok(mut g) = engine().lock() {
        if let Some(r) = red {
            let t = r.trim();
            g.red_name = if t.is_empty() { "红方".to_string() } else { t.to_string() };
        }
        if let Some(b) = blue {
            let t = b.trim();
            g.blue_name = if t.is_empty() { "蓝方".to_string() } else { t.to_string() };
        }
        g.save_pool();
    }
}

pub fn adjust_series_wins(team: u8, delta: i8) {
    if let Ok(mut g) = engine().lock() {
        let cap = g.format.target_wins().max(9);
        match team {
            1 => {
                g.red_wins = (g.red_wins as i16 + delta as i16).clamp(0, cap as i16) as u8;
            }
            2 => {
                g.blue_wins = (g.blue_wins as i16 + delta as i16).clamp(0, cap as i16) as u8;
            }
            _ => {}
        }
    }
}

pub fn reset_series_scores() {
    if let Ok(mut g) = engine().lock() {
        g.red_wins = 0;
        g.blue_wins = 0;
        g.last_round_winner = None;
        g.round_series_counted = false;
    }
}

pub fn mark_new_round_dispatched() {
    if let Ok(mut g) = engine().lock() {
        g.round_series_counted = false;
        g.last_round_winner = None;
    }
}

pub fn toggle_auto_dispatch_pick() -> bool {
    if let Ok(mut g) = engine().lock() {
        g.auto_dispatch_pick = !g.auto_dispatch_pick;
        g.save_pool();
        g.auto_dispatch_pick
    } else {
        false
    }
}

pub fn get_view_mode() -> TournamentViewMode {
    engine().lock().map(|g| g.view_mode).unwrap_or_default()
}

pub fn set_view_mode(mode: TournamentViewMode) {
    if let Ok(mut g) = engine().lock() {
        g.view_mode = mode;
    }
}

pub fn get_dual_slots() -> (u8, u8) {
    engine().lock().map(|g| (g.dual_left, g.dual_right)).unwrap_or((0, 1))
}

pub fn set_dual_slots(left: u8, right: u8) {
    if let Ok(mut g) = engine().lock() {
        g.dual_left = left;
        g.dual_right = if right == left { (left + 1) % 6 } else { right };
    }
}

/// Evaluates round outcome from `(slot, team, name, score, acc)` tuples when entering Settlement.
/// Updates BO series score once per round and marks any matching pool map as `Played`.
pub fn commit_round_series_result(
    players: &[(u8, u8, String, u32, f64)],
    active_chart_hash: Option<&str>,
) -> Option<u8> {
    let mut g = engine().lock().ok()?;
    if g.round_series_counted {
        return g.last_round_winner;
    }
    g.round_series_counted = true;

    let mut winner_team = 0u8;
    if players.len() >= 2 {
        let has_explicit_teams =
            players.iter().any(|p| p.1 == 1) && players.iter().any(|p| p.1 == 2);
        let (red_score, red_acc, blue_score, blue_acc) = if has_explicit_teams {
            let mut rs = 0u64;
            let mut ra = 0.0f64;
            let mut rc = 0u32;
            let mut bs = 0u64;
            let mut ba = 0.0f64;
            let mut bc = 0u32;
            for &(_, tm, _, sc, acc) in players {
                if tm == 1 {
                    rs += sc as u64;
                    ra += acc;
                    rc += 1;
                } else if tm == 2 {
                    bs += sc as u64;
                    ba += acc;
                    bc += 1;
                }
            }
            (
                rs / rc.max(1) as u64,
                ra / rc.max(1) as f64,
                bs / bc.max(1) as u64,
                ba / bc.max(1) as f64,
            )
        } else {
            let mut sorted = players.to_vec();
            sorted.sort_by_key(|p| p.0);
            (
                sorted[0].3 as u64,
                sorted[0].4,
                sorted[1].3 as u64,
                sorted[1].4,
            )
        };

        if red_score > blue_score || (red_score == blue_score && red_acc > blue_acc + 1e-7) {
            winner_team = 1;
        } else if blue_score > red_score || (red_score == blue_score && blue_acc > red_acc + 1e-7) {
            winner_team = 2;
        }
    } else if players.len() == 1 && players[0].1 > 0 {
        winner_team = players[0].1;
    }

    if g.format.is_bo() {
        let target = g.format.target_wins();
        if winner_team == 1 && g.red_wins < target {
            g.red_wins += 1;
        } else if winner_team == 2 && g.blue_wins < target {
            g.blue_wins += 1;
        }
    }
    g.last_round_winner = Some(winner_team);

    let key_to_mark = active_chart_hash
        .map(|s| s.to_string())
        .or_else(|| g.picked_key.clone());
    if let Some(key) = key_to_mark {
        if let Some(item) = g.pool.iter_mut().find(|e| e.chart_key == key) {
            item.status = PoolItemStatus::Played { winner_team };
        }
        if g.picked_key.as_deref() == Some(key.as_str()) {
            g.picked_key = None;
        }
        g.save_pool();
    }

    Some(winner_team)
}

/// Rolls back the series point and pool `Played` status for the current round on Remake (`重赛本局`).
pub fn rollback_round_for_remake(active_chart_hash: Option<&str>) {
    if let Ok(mut g) = engine().lock() {
        if g.round_series_counted {
            if g.format.is_bo() {
                match g.last_round_winner {
                    Some(1) => g.red_wins = g.red_wins.saturating_sub(1),
                    Some(2) => g.blue_wins = g.blue_wins.saturating_sub(1),
                    _ => {}
                }
            }
            g.round_series_counted = false;
            g.last_round_winner = None;
        }
        if let Some(key) = active_chart_hash {
            if let Some(item) = g.pool.iter_mut().find(|e| e.chart_key == key) {
                if matches!(item.status, PoolItemStatus::Played { .. }) {
                    item.status = PoolItemStatus::Picked {
                        by_team: 0,
                        by_name: "重赛".to_string(),
                    };
                    g.picked_key = Some(key.to_string());
                    g.save_pool();
                }
            }
        }
    }
}

// ==================== MAP POOL & COLLABORATIVE BAN/PICK ====================

pub fn list_pool() -> Vec<TournamentPoolEntry> {
    engine().lock().map(|g| g.pool.clone()).unwrap_or_default()
}

pub fn get_pool_entry(chart_key: &str) -> Option<TournamentPoolEntry> {
    engine()
        .lock()
        .ok()
        .and_then(|g| g.pool.iter().find(|e| e.chart_key == chart_key).cloned())
}

#[allow(clippy::too_many_arguments)]
pub fn add_or_update_pool_chart(
    chart_key: String,
    chart_dir: PathBuf,
    cover_path: Option<PathBuf>,
    info: &ChartInfo,
    total_notes: u32,
    track_length: f64,
    avg_nps: f32,
    peak_nps: u32,
) -> String {
    let cover_thumb_b64 = cover_path
        .as_deref()
        .map(encode_cover_thumb_b64)
        .unwrap_or_default();
    let mut g = engine().lock().unwrap();
    if let Some(existing) = g.pool.iter_mut().find(|e| e.chart_key == chart_key) {
        existing.title = info.name.clone();
        existing.composer = info.composer.clone();
        existing.charter = info.charter.clone();
        existing.illustrator = info.illustrator.clone();
        existing.level = info.level.clone();
        existing.difficulty = info.difficulty;
        existing.total_notes = total_notes;
        existing.track_length = track_length;
        existing.avg_nps = avg_nps;
        existing.peak_nps = peak_nps;
        existing.chart_dir = chart_dir;
        existing.cover_path = cover_path;
        existing.cover_thumb_b64 = cover_thumb_b64;
        let tag = existing.tag.clone();
        g.save_pool();
        return tag;
    }
    let tag = g.next_auto_tag(&info.level);
    g.pool.push(TournamentPoolEntry {
        chart_key,
        tag: tag.clone(),
        title: info.name.clone(),
        composer: info.composer.clone(),
        charter: info.charter.clone(),
        illustrator: info.illustrator.clone(),
        level: info.level.clone(),
        difficulty: info.difficulty,
        total_notes,
        track_length,
        avg_nps,
        peak_nps,
        status: PoolItemStatus::Available,
        chart_dir,
        cover_path,
        cover_thumb_b64,
    });
    g.save_pool();
    tag
}

pub fn set_pool_item_tag(chart_key: &str, new_tag: String) -> bool {
    if let Ok(mut g) = engine().lock() {
        if let Some(item) = g.pool.iter_mut().find(|e| e.chart_key == chart_key) {
            let clean = new_tag.trim().to_ascii_uppercase();
            if !clean.is_empty() {
                item.tag = clean;
                g.save_pool();
                return true;
            }
        }
    }
    false
}

pub fn remove_pool_item(chart_key: &str) -> bool {
    if let Ok(mut g) = engine().lock() {
        if let Some(pos) = g.pool.iter().position(|e| e.chart_key == chart_key) {
            g.pool.remove(pos);
            if g.picked_key.as_deref() == Some(chart_key) {
                g.picked_key = None;
            }
            g.save_pool();
            return true;
        }
    }
    false
}

pub fn clear_pool() {
    if let Ok(mut g) = engine().lock() {
        g.pool.clear();
        g.picked_key = None;
        g.current_turn = None;
        g.bp_queue.clear();
        g.save_pool();
    }
}

pub fn reset_pool_statuses() {
    if let Ok(mut g) = engine().lock() {
        for item in &mut g.pool {
            item.status = PoolItemStatus::Available;
        }
        g.picked_key = None;
        g.current_turn = None;
        g.bp_queue.clear();
        g.save_pool();
    }
}

pub fn set_pool_item_status_manual(chart_key: &str, status: PoolItemStatus) {
    if let Ok(mut g) = engine().lock() {
        if matches!(status, PoolItemStatus::Picked { .. }) {
            for other in &mut g.pool {
                if other.chart_key != chart_key && matches!(other.status, PoolItemStatus::Picked { .. }) {
                    other.status = PoolItemStatus::Available;
                }
            }
            g.picked_key = Some(chart_key.to_string());
        } else if g.picked_key.as_deref() == Some(chart_key) {
            g.picked_key = None;
        }
        if let Some(item) = g.pool.iter_mut().find(|e| e.chart_key == chart_key) {
            item.status = status;
        }
        g.save_pool();
    }
}

/// Starts a standard rhythm-game Ban/Pick sequence (`first_team`: 1 = Red first, 2 = Blue first).
pub fn start_standard_bp(first_team: u8) {
    let first = if first_team == 2 { 2u8 } else { 1u8 };
    let second = if first == 1 { 2u8 } else { 1u8 };
    if let Ok(mut g) = engine().lock() {
        let avail_non_tb = g
            .pool
            .iter()
            .filter(|e| matches!(e.status, PoolItemStatus::Available) && !e.tag.eq_ignore_ascii_case("TB"))
            .count();
        let max_games: usize = match g.format {
            TournamentFormat::Bo1 => 1,
            TournamentFormat::Bo3 => 3,
            TournamentFormat::Bo5 => 5,
            TournamentFormat::Bo7 => 7,
            TournamentFormat::Points => 5,
        };
        if !g.format.is_bo() {
            let mut q = VecDeque::new();
            for _ in 0..max_games {
                q.push_back(BpTurn { team: 0, slot: None, is_pick: true });
            }
            g.current_turn = q.pop_front();
            g.bp_queue = q;
            return;
        }
        let mut q = VecDeque::new();
        // Only schedule opening Bans if pool has enough spare maps beyond max_games
        if avail_non_tb >= max_games + 2 {
            q.push_back(BpTurn { team: first, slot: None, is_pick: false });
            q.push_back(BpTurn { team: second, slot: None, is_pick: false });
        }
        for round_idx in 0..max_games {
            let tm = if round_idx % 2 == 0 { first } else { second };
            q.push_back(BpTurn { team: tm, slot: None, is_pick: true });
        }
        g.current_turn = q.pop_front();
        g.bp_queue = q;
    }
}

pub fn assign_bp_turn(team: u8, slot: Option<u8>, is_pick: bool) {
    if let Ok(mut g) = engine().lock() {
        g.current_turn = Some(BpTurn { team, slot, is_pick });
    }
}

pub fn clear_bp_turn() {
    if let Ok(mut g) = engine().lock() {
        g.current_turn = None;
        g.bp_queue.clear();
    }
}

/// Called when returning from Settlement back to Map Pool stage:
/// - If series reached decider (`target-1 : target-1`) and an Available `TB` map exists, auto-locks `TB`!
/// - Otherwise pops the next scheduled `BpTurn` if the series is still ongoing.
pub fn advance_bp_after_round() -> Option<TournamentPoolEntry> {
    let mut g = engine().lock().ok()?;
    let target = g.format.target_wins();
    if g.format.is_bo() && (g.red_wins >= target || g.blue_wins >= target) {
        g.current_turn = None;
        g.bp_queue.clear();
        return None;
    }
    if g.format.is_bo() && target >= 2 && g.red_wins == target - 1 && g.blue_wins == target - 1 {
        if let Some(tb_idx) = g.pool.iter().position(|e| {
            matches!(e.status, PoolItemStatus::Available) && e.tag.eq_ignore_ascii_case("TB")
        }) {
            g.pool[tb_idx].status = PoolItemStatus::Picked {
                by_team: 0,
                by_name: "决胜局 TB".to_string(),
            };
            let entry = g.pool[tb_idx].clone();
            g.picked_key = Some(entry.chart_key.clone());
            g.current_turn = None;
            g.bp_queue.clear();
            g.save_pool();
            return Some(entry);
        }
    }
    if g.current_turn.is_none() {
        g.current_turn = g.bp_queue.pop_front();
    }
    None
}

/// Processes a Ban or Pick action from a connected player (or director override).
/// Returns `Ok((updated_entry, auto_dispatch))` on success.
pub fn apply_bp_action(
    actor_slot: u8,
    actor_team: u8,
    actor_name: &str,
    chart_key: &str,
    is_pick: bool,
    director_override: bool,
) -> Result<(TournamentPoolEntry, bool), String> {
    let mut g = engine().lock().map_err(|_| "状态锁繁忙".to_string())?;
    let mut effective_team = actor_team;

    if !director_override {
        let Some(turn) = g.current_turn else {
            return Err("当前未处于选图/禁图回合".to_string());
        };
        if turn.is_pick != is_pick {
            return Err(if turn.is_pick {
                "当前回合需要选图 (PICK)".to_string()
            } else {
                "当前回合需要禁图 (BAN)".to_string()
            });
        }
        if let Some(req_slot) = turn.slot {
            if actor_slot != req_slot {
                return Err("当前不是你的操作回合".to_string());
            }
        } else if turn.team > 0 {
            let matches_team = if actor_team > 0 {
                actor_team == turn.team
            } else {
                (turn.team == 1 && actor_slot == 0) || (turn.team == 2 && actor_slot == 1)
            };
            if !matches_team {
                return Err("当前轮到对方阵营操作".to_string());
            }
            effective_team = turn.team;
        }
    }

    let Some(idx) = g.pool.iter().position(|e| e.chart_key == chart_key) else {
        return Err("谱面不在当前图池中".to_string());
    };
    if !director_override && !matches!(g.pool[idx].status, PoolItemStatus::Available) {
        return Err("该谱面已被禁用或使用".to_string());
    }
    if !is_pick && g.pool[idx].tag.eq_ignore_ascii_case("TB") && !director_override {
        return Err("TB 不可禁用".to_string());
    }

    let by_label = if !actor_name.trim().is_empty() {
        actor_name.trim().to_string()
    } else if effective_team > 0 {
        team_label(effective_team).to_string()
    } else {
        format!("席位 {}", (b'A' + (actor_slot % 26)) as char)
    };

    if is_pick {
        for (i, other) in g.pool.iter_mut().enumerate() {
            if i != idx && matches!(other.status, PoolItemStatus::Picked { .. }) {
                other.status = PoolItemStatus::Available;
            }
        }
        g.pool[idx].status = PoolItemStatus::Picked {
            by_team: effective_team,
            by_name: by_label,
        };
        g.picked_key = Some(chart_key.to_string());
        // Pause turn queue until this picked map is played!
        g.current_turn = None;
    } else {
        g.pool[idx].status = PoolItemStatus::Banned {
            by_team: effective_team,
            by_name: by_label,
        };
        if !director_override {
            g.current_turn = g.bp_queue.pop_front();
        }
    }

    let entry = g.pool[idx].clone();
    let auto_dispatch = is_pick && g.auto_dispatch_pick;
    g.save_pool();
    Ok((entry, auto_dispatch))
}

pub fn build_sync_payload_for(slot: u8, player_name: &str, team: u8) -> TournamentSyncPayload {
    if let Ok(g) = engine().lock() {
        let (turn_active, turn_team, turn_slot, turn_is_pick) = match g.current_turn {
            Some(t) => (true, t.team, t.slot, t.is_pick),
            None => (false, 0, None, true),
        };
        TournamentSyncPayload {
            my_slot: slot,
            my_name: player_name.to_string(),
            my_team: team,
            format_label: g.format.label().to_string(),
            is_bo: g.format.is_bo(),
            target_wins: g.format.target_wins(),
            red_name: g.red_name.clone(),
            blue_name: g.blue_name.clone(),
            red_wins: g.red_wins,
            blue_wins: g.blue_wins,
            turn_active,
            turn_team,
            turn_slot,
            turn_is_pick,
            picked_key: g.picked_key.clone(),
            pool: g.pool.iter().map(PoolChartWire::from).collect(),
        }
    } else {
        TournamentSyncPayload::default()
    }
}

pub fn reset_tournament_engine_for_test() {
    if let Ok(mut g) = engine().lock() {
        *g = TournamentEngine::default();
    }
}
