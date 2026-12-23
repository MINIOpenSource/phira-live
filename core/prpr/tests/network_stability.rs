use image::{ImageBuffer, Rgb};
use prpr::{
    config::Config,
    info::ChartInfo,
    mirror::{
        compute_tournament_settlement, drain_test_host_events, host_tournament_import_pool_zips,
        host_tournament_start_all, list_hub_clients, notify_tournament_round_ended,
        reset_host_test_state, set_normal_disconnect_grace_ms, start_ephemeral_host_server,
        take_pending_host_launch, GameSyncEvent, HeadlessMirrorClient, MirrorJudgeEvent,
    },
    tournament::{
        get_match_summary, list_pool, set_tournament_format, start_standard_bp,
        toggle_auto_dispatch_pick, upsert_roster_binding, PoolItemStatus, TournamentFormat,
    },
};
use rand::{rngs::StdRng, Rng, SeedableRng};
use std::{
    collections::HashSet,
    io::{Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

// ==================== PROGRAMMABLE L4 NETWORK IMPAIRMENT CONTROLLER ====================

#[derive(Clone, Copy, Debug)]
pub struct ChaosProfile {
    pub base_latency_ms: u64,
    pub jitter_ms: u64,
    pub loss_stall_pct: u8,
    pub stall_min_ms: u64,
    pub stall_max_ms: u64,
    pub bandwidth_kbps: u64,
    pub max_chunk_bytes: usize,
}

impl ChaosProfile {
    pub fn clean_lan() -> Self {
        Self {
            base_latency_ms: 1,
            jitter_ms: 1,
            loss_stall_pct: 0,
            stall_min_ms: 0,
            stall_max_ms: 0,
            bandwidth_kbps: 0,
            max_chunk_bytes: 16384,
        }
    }

    pub fn weak_wifi() -> Self {
        Self {
            base_latency_ms: 28,
            jitter_ms: 35,
            loss_stall_pct: 14,
            stall_min_ms: 70,
            stall_max_ms: 190,
            bandwidth_kbps: 512,
            max_chunk_bytes: 512,
        }
    }

    pub fn severe_packet_loss() -> Self {
        Self {
            base_latency_ms: 45,
            jitter_ms: 55,
            loss_stall_pct: 22,
            stall_min_ms: 110,
            stall_max_ms: 310,
            bandwidth_kbps: 192,
            max_chunk_bytes: 17,
        }
    }
}

#[derive(Default, Debug)]
pub struct ChaosStats {
    pub accepted_conns: AtomicUsize,
    pub severed_conns: AtomicUsize,
    pub injected_stalls: AtomicUsize,
    pub bytes_c2s: AtomicU64,
    pub bytes_s2c: AtomicU64,
}

struct ChaosShared {
    profile: Mutex<ChaosProfile>,
    blackout: AtomicBool,
    shutdown: AtomicBool,
    active_pairs: Mutex<Vec<(TcpStream, TcpStream)>>,
    stats: ChaosStats,
}

pub struct NetChaosProxy {
    listen_addr: SocketAddr,
    shared: Arc<ChaosShared>,
}

impl NetChaosProxy {
    pub fn start(target_addr: SocketAddr, initial_profile: ChaosProfile, seed: u64) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind chaos proxy");
        let listen_addr = listener.local_addr().expect("chaos proxy local_addr");
        let shared = Arc::new(ChaosShared {
            profile: Mutex::new(initial_profile),
            blackout: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            active_pairs: Mutex::new(Vec::new()),
            stats: ChaosStats::default(),
        });

        let accept_shared = Arc::clone(&shared);
        thread::Builder::new()
            .name(format!("chaos-proxy-{}", listen_addr.port()))
            .spawn(move || {
                let mut conn_idx = 0u64;
                for incoming in listener.incoming().flatten() {
                    if accept_shared.shutdown.load(Ordering::SeqCst) {
                        break;
                    }
                    if accept_shared.blackout.load(Ordering::SeqCst) {
                        let _ = incoming.shutdown(Shutdown::Both);
                        continue;
                    }
                    let Ok(upstream) = TcpStream::connect_timeout(&target_addr, Duration::from_millis(800)) else {
                        let _ = incoming.shutdown(Shutdown::Both);
                        continue;
                    };
                    let _ = incoming.set_nodelay(true);
                    let _ = upstream.set_nodelay(true);
                    accept_shared.stats.accepted_conns.fetch_add(1, Ordering::SeqCst);

                    if let (Ok(c_kill), Ok(u_kill)) = (incoming.try_clone(), upstream.try_clone()) {
                        if let Ok(mut g) = accept_shared.active_pairs.lock() {
                            g.push((c_kill, u_kill));
                        }
                    }

                    let Ok(c_read) = incoming.try_clone() else { continue };
                    let Ok(u_read) = upstream.try_clone() else { continue };
                    let c_write = incoming;
                    let u_write = upstream;

                    conn_idx += 1;
                    let s_c2s = Arc::clone(&accept_shared);
                    let seed_c2s = seed ^ (conn_idx.wrapping_mul(0x9E37_79B9_7F4A_7C15));
                    thread::spawn(move || pump_impaired(c_read, u_write, s_c2s, true, seed_c2s));

                    let s_s2c = Arc::clone(&accept_shared);
                    let seed_s2c = seed ^ (conn_idx.wrapping_mul(0xBF58_476D_1CE4_E5B9));
                    thread::spawn(move || pump_impaired(u_read, c_write, s_s2c, false, seed_s2c));
                }
            })
            .expect("spawn chaos proxy acceptor");

        Self {
            listen_addr,
            shared,
        }
    }

    pub fn addr(&self) -> SocketAddr {
        self.listen_addr
    }

    pub fn set_profile(&self, profile: ChaosProfile) {
        if let Ok(mut g) = self.shared.profile.lock() {
            *g = profile;
        }
    }

    pub fn set_blackout(&self, blackout: bool) {
        self.shared.blackout.store(blackout, Ordering::SeqCst);
        if blackout {
            self.sever_all_active_connections();
        }
    }

    pub fn sever_all_active_connections(&self) {
        if let Ok(mut g) = self.shared.active_pairs.lock() {
            for (c, u) in g.drain(..) {
                let _ = c.shutdown(Shutdown::Both);
                let _ = u.shutdown(Shutdown::Both);
                self.shared.stats.severed_conns.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    pub fn stats(&self) -> &ChaosStats {
        &self.shared.stats
    }
}

impl Drop for NetChaosProxy {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        self.sever_all_active_connections();
        let _ = TcpStream::connect_timeout(&self.listen_addr, Duration::from_millis(50));
    }
}

fn pump_impaired(
    mut reader: TcpStream,
    mut writer: TcpStream,
    shared: Arc<ChaosShared>,
    is_c2s: bool,
    seed: u64,
) {
    let (tx, rx) = std::sync::mpsc::sync_channel::<(Instant, Vec<u8>, usize)>(512);
    let writer_shared = Arc::clone(&shared);
    let writer_handle = thread::spawn(move || {
        while let Ok((deliver_at, data, frag_cap)) = rx.recv() {
            if writer_shared.shutdown.load(Ordering::Relaxed)
                || writer_shared.blackout.load(Ordering::Relaxed)
            {
                break;
            }
            let now = Instant::now();
            if deliver_at > now {
                thread::sleep(deliver_at - now);
            }
            if writer_shared.blackout.load(Ordering::Relaxed) {
                break;
            }
            let step = frag_cap.max(1);
            let mut ok = true;
            for slice in data.chunks(step) {
                if writer.write_all(slice).is_err() {
                    ok = false;
                    break;
                }
            }
            if !ok || writer.flush().is_err() {
                break;
            }
            if is_c2s {
                writer_shared
                    .stats
                    .bytes_c2s
                    .fetch_add(data.len() as u64, Ordering::Relaxed);
            } else {
                writer_shared
                    .stats
                    .bytes_s2c
                    .fetch_add(data.len() as u64, Ordering::Relaxed);
            }
        }
        let _ = writer.shutdown(Shutdown::Both);
    });

    let mut rng = StdRng::seed_from_u64(seed);
    let mut raw_buf = [0u8; 4096];
    let mut window_start = Instant::now();
    let mut window_bytes: u64 = 0;
    let mut prev_deliver_at = Instant::now();

    loop {
        if shared.shutdown.load(Ordering::Relaxed) || shared.blackout.load(Ordering::Relaxed) {
            break;
        }
        let prof = shared
            .profile
            .lock()
            .map(|g| *g)
            .unwrap_or_else(|_| ChaosProfile::clean_lan());
        let n = match reader.read(&mut raw_buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if shared.blackout.load(Ordering::Relaxed) {
            break;
        }

        // Bandwidth token-bucket throttling
        if prof.bandwidth_kbps > 0 {
            let bytes_per_sec = prof.bandwidth_kbps * 1024;
            window_bytes += n as u64;
            let expected_secs = window_bytes as f64 / bytes_per_sec as f64;
            let elapsed_secs = window_start.elapsed().as_secs_f64();
            if expected_secs > elapsed_secs {
                let sleep_s = (expected_secs - elapsed_secs).min(1.5);
                thread::sleep(Duration::from_secs_f64(sleep_s));
            }
            if window_start.elapsed() >= Duration::from_millis(500) {
                window_start = Instant::now();
                window_bytes = 0;
            }
        }

        // Simulated TCP packet-loss RTO retransmission stall (Head-of-Line pause)
        let mut extra_stall_ms = 0u64;
        if prof.loss_stall_pct > 0 && rng.gen_range(0..100) < prof.loss_stall_pct {
            let lo = prof.stall_min_ms;
            let hi = prof.stall_max_ms.max(lo);
            extra_stall_ms = rng.gen_range(lo..=hi);
            shared.stats.injected_stalls.fetch_add(1, Ordering::Relaxed);
        }

        let jitter = if prof.jitter_ms > 0 {
            rng.gen_range(0..=prof.jitter_ms)
        } else {
            0
        };
        let target_t = Instant::now() + Duration::from_millis(prof.base_latency_ms + jitter + extra_stall_ms);
        let deliver_at = target_t.max(prev_deliver_at);
        prev_deliver_at = deliver_at;

        if tx
            .send((deliver_at, raw_buf[..n].to_vec(), prof.max_chunk_bytes.max(1)))
            .is_err()
        {
            break;
        }
    }
    drop(tx);
    let _ = reader.shutdown(Shutdown::Both);
    let _ = writer_handle.join();
}

// ==================== SYNTHETIC CHART & PAYLOAD BUILDERS ====================

fn build_valid_wav_bytes(duration_ms: u32) -> Vec<u8> {
    let sample_rate = 8000u32;
    let num_samples = (sample_rate * duration_ms) / 1000;
    let data_bytes = num_samples * 2;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // Mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    out.resize(44 + data_bytes as usize, 0u8);
    out
}

fn build_rpe_chart_json(total_notes: usize) -> String {
    let mut notes = Vec::with_capacity(total_notes);
    for i in 0..total_notes {
        let kind = match i % 4 {
            0 => 1, // Tap
            1 => 2, // Hold
            2 => 4, // Drag
            _ => 3, // Flick
        };
        let beat = i as i32;
        let end_beat = if kind == 2 { beat + 1 } else { beat };
        notes.push(format!(
            r#"{{"type":{kind},"startTime":[{beat},0,4],"endTime":[{end_beat},0,4],"positionX":0.0,"above":1,"isFake":0,"speed":1.0,"size":1.0,"alpha":255,"visibleTime":999999.0,"yOffset":0.0}}"#
        ));
    }
    format!(
        r#"{{"META":{{"RPEVersion":140,"name":"StabilityTest","id":"1001","song":"music.wav","background":"illust.png","composer":"PhiraLive","charter":"NetChaos","level":"IN Lv.15"}},"BPMList":[{{"bpm":120.0,"startTime":[0,0,1]}}],"judgeLineList":[{{"Name":"Main","notes":[{}]}}]"#,
        notes.join(",")
    ) + "}"
}

fn create_synthetic_chart_dir(
    root: &Path,
    folder_name: &str,
    title: &str,
    level: &str,
    total_notes: usize,
    wav_duration_ms: u32,
) -> (PathBuf, ChartInfo) {
    let dir = root.join(folder_name);
    std::fs::create_dir_all(&dir).expect("create chart dir");

    let info = ChartInfo {
        id: Some(70001),
        name: title.to_string(),
        difficulty: 15.4,
        level: level.to_string(),
        charter: "MINI QA".to_string(),
        composer: "Phira Live Audio".to_string(),
        illustrator: "Phira Live Art".to_string(),
        chart: "chart.json".to_string(),
        music: "music.wav".to_string(),
        illustration: "illust.png".to_string(),
        ..Default::default()
    };

    let yml = serde_yaml::to_string(&info).expect("serialize info.yml");
    std::fs::write(dir.join("info.yml"), yml).expect("write info.yml");
    std::fs::write(dir.join("chart.json"), build_rpe_chart_json(total_notes)).expect("write chart.json");
    std::fs::write(dir.join("music.wav"), build_valid_wav_bytes(wav_duration_ms)).expect("write music.wav");

    let img: ImageBuffer<Rgb<u8>, Vec<u8>> = ImageBuffer::from_fn(160, 90, |x, y| {
        Rgb([(x % 255) as u8, ((y * 2) % 255) as u8, 180u8])
    });
    img.save(dir.join("illust.png")).expect("write illust.png");

    (dir, info)
}

fn pack_chart_dir_to_pez(chart_dir: &Path, out_zip: &Path) {
    let f = std::fs::File::create(out_zip).expect("create pez");
    let mut zip = ZipWriter::new(f);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for name in ["info.yml", "chart.json", "music.wav", "illust.png"] {
        zip.start_file(name, opts).expect("zip start_file");
        let bytes = std::fs::read(chart_dir.join(name)).expect("read chart file");
        zip.write_all(&bytes).expect("zip write");
    }
    zip.finish().expect("zip finish");
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    pred()
}

// ==================== END-TO-END STABILITY TEST SUITE ====================

#[test]
fn run_full_weak_network_and_disconnect_stability_suite() {
    let sandbox = TempDir::new().expect("create temp sandbox");
    std::env::set_var("PHIRA_LIVE_DATA_DIR", sandbox.path().join("appdata"));

    let host_addr = start_ephemeral_host_server().expect("start ephemeral host server");
    println!("[Toolchain] Ephemeral Mirror Host listening on {host_addr}");

    // ------------------------------------------------------------------------
    // SCENARIO 1: Normal Mode under Severe Packet-Loss Stalls, 17-Byte TCP
    //             Fragmentation, High Jitter, and 192 KB/s Bandwidth Cap
    // ------------------------------------------------------------------------
    println!("[Scenario 1] Normal Mode: 500 notes + 1200 touch frames under severe packet loss & 17-byte fragmentation...");
    let host_cache_1 = sandbox.path().join("host_cache_1");
    reset_host_test_state(false, Some(host_cache_1));

    let (chart_dir_1, chart_info_1) = create_synthetic_chart_dir(
        sandbox.path(),
        "chart_s1",
        "Severe Loss Symphony",
        "IN Lv.15",
        500,
        6000,
    );
    let proxy_1 = NetChaosProxy::start(host_addr, ChaosProfile::severe_packet_loss(), 0xA11CE01);
    let client_1 = HeadlessMirrorClient::spawn(
        "tab-normal-s1",
        "NormalTester",
        false,
        proxy_1.addr(),
        sandbox.path().join("client_cache_1"),
    );
    assert!(
        wait_until(Duration::from_secs(6), || client_1.is_connected()),
        "Scenario 1: client failed to connect through severe-loss proxy"
    );

    client_1.notify_chart_launch(chart_dir_1, &chart_info_1, &Config::default());
    assert!(
        wait_until(Duration::from_secs(15), || take_pending_host_launch().is_some()),
        "Scenario 1: chart upload did not complete under severe packet loss & fragmentation"
    );

    // Stream 500 notes (including HoldStart + Judged for every 4th note) alongside 120Hz touch frames
    let mut expected_keys_1: HashSet<(u32, u32, u8)> = HashSet::new();
    for i in 0..500u32 {
        let t = 0.5 + i as f64 * 0.02;
        let mut batch = Vec::new();
        if i % 4 == 1 {
            let hs = MirrorJudgeEvent::HoldStart {
                time: t,
                line_id: 0,
                note_id: i,
                perfect: true,
            };
            expected_keys_1.insert(hs.dedup_key());
            batch.push(hs);
        }
        let jd = MirrorJudgeEvent::Judged {
            time: t + 0.005,
            line_id: 0,
            note_id: i,
            kind: 0,
            diff: 0.002,
        };
        expected_keys_1.insert(jd.dedup_key());
        batch.push(jd);

        // Emit two pure touch frames between note hits to test ephemeral coalescing under TCP stalls
        client_1.send_frame(2, t, t, false, &[(0.15, -0.2)], &[]);
        client_1.send_frame(2, t + 0.002, t + 0.002, false, &[(0.18, -0.2)], &[]);
        client_1.send_frame(2, t + 0.005, t + 0.005, false, &[(0.20, -0.2)], &batch);
        if i % 25 == 0 {
            thread::sleep(Duration::from_millis(8));
        }
    }
    client_1.send_chart_end();

    let mut received_keys_1: Vec<(u32, u32, u8)> = Vec::new();
    let mut got_end_1 = false;
    let ok_1 = wait_until(Duration::from_secs(20), || {
        for ev in drain_test_host_events() {
            match ev {
                GameSyncEvent::Frame { judgements, .. } => {
                    for j in judgements {
                        received_keys_1.push(j.dedup_key());
                    }
                }
                GameSyncEvent::ChartEnd => got_end_1 = true,
                GameSyncEvent::Reset => {}
            }
        }
        got_end_1 && received_keys_1.len() == expected_keys_1.len()
    });
    assert!(
        ok_1,
        "Scenario 1: expected {} judgement events + ChartEnd, got {} (got_end={got_end_1})",
        expected_keys_1.len(),
        received_keys_1.len()
    );
    let unique_1: HashSet<_> = received_keys_1.iter().copied().collect();
    assert_eq!(
        unique_1.len(),
        expected_keys_1.len(),
        "Scenario 1: duplicate judgements detected!"
    );
    println!(
        "[Scenario 1] PASS — {}/{} judgements delivered intact across {} injected packet-loss stalls!",
        unique_1.len(),
        expected_keys_1.len(),
        proxy_1.stats().injected_stalls.load(Ordering::Relaxed)
    );
    client_1.shutdown();
    drop(proxy_1);

    // ------------------------------------------------------------------------
    // SCENARIO 2: Normal Mode Mid-Song 1.8s Hard Link Drop + 90 Offline Hits
    //             + Seamless Grace Window Recovery (Zero Premature Abort!)
    // ------------------------------------------------------------------------
    println!("[Scenario 2] Normal Mode: Mid-song 1.8s hard TCP drop + 90 offline judgements catch-up...");
    let host_cache_2 = sandbox.path().join("host_cache_2");
    reset_host_test_state(false, Some(host_cache_2));
    set_normal_disconnect_grace_ms(8_000);

    let (chart_dir_2, chart_info_2) = create_synthetic_chart_dir(
        sandbox.path(),
        "chart_s2",
        "Reconnect Horizon",
        "IN Lv.15",
        300,
        4000,
    );
    let proxy_2 = NetChaosProxy::start(host_addr, ChaosProfile::weak_wifi(), 0xB22CE02);
    let client_2 = HeadlessMirrorClient::spawn(
        "tab-normal-s2",
        "RoamPlayer",
        false,
        proxy_2.addr(),
        sandbox.path().join("client_cache_2"),
    );
    assert!(wait_until(Duration::from_secs(5), || client_2.is_connected()));
    client_2.notify_chart_launch(chart_dir_2, &chart_info_2, &Config::default());
    assert!(wait_until(Duration::from_secs(10), || take_pending_host_launch().is_some()));

    let mut received_notes_2: Vec<u32> = Vec::new();
    let mut premature_chart_end = false;

    // Phase A: 120 notes online
    for i in 0..120u32 {
        let t = 1.0 + i as f64 * 0.03;
        client_2.send_frame(
            2,
            t,
            t,
            false,
            &[(0.0, 0.0)],
            &[MirrorJudgeEvent::Judged {
                time: t,
                line_id: 0,
                note_id: i,
                kind: 0,
                diff: 0.0,
            }],
        );
    }
    assert!(wait_until(Duration::from_secs(6), || {
        for ev in drain_test_host_events() {
            match ev {
                GameSyncEvent::Frame { judgements, .. } => {
                    for j in judgements {
                        if let MirrorJudgeEvent::Judged { note_id, .. } = j {
                            received_notes_2.push(note_id);
                        }
                    }
                }
                GameSyncEvent::ChartEnd => premature_chart_end = true,
                _ => {}
            }
        }
        received_notes_2.len() == 120
    }));
    assert!(!premature_chart_end, "Premature ChartEnd before disconnect!");

    // Phase B: Hard network blackout for 1.8s while player hits 90 notes completely offline!
    proxy_2.set_blackout(true);
    for i in 120..210u32 {
        let t = 1.0 + i as f64 * 0.03;
        client_2.send_frame(
            2,
            t,
            t,
            false,
            &[(-0.3, 0.1)],
            &[MirrorJudgeEvent::Judged {
                time: t,
                line_id: 0,
                note_id: i,
                kind: 0,
                diff: -0.004,
            }],
        );
        if i % 15 == 0 {
            thread::sleep(Duration::from_millis(200));
        }
    }
    thread::sleep(Duration::from_millis(600));

    // Verify PC did NOT emit ChartEnd during the 1.8s blackout AND client retained offline judgements!
    for ev in drain_test_host_events() {
        if matches!(ev, GameSyncEvent::ChartEnd) {
            premature_chart_end = true;
        } else if let GameSyncEvent::Frame { judgements, .. } = ev {
            for j in judgements {
                if let MirrorJudgeEvent::Judged { note_id, .. } = j {
                    received_notes_2.push(note_id);
                }
            }
        }
    }
    assert!(
        !premature_chart_end,
        "Scenario 2: PC prematurely killed GameScene during temporary disconnect!"
    );
    assert!(
        client_2.pending_judgement_count() >= 80,
        "Scenario 2: client failed to spool judgements while disconnected (spooled={})",
        client_2.pending_judgement_count()
    );

    // Phase C: Restore Wi-Fi link, verify fast reconnect + 100% catch-up + remaining 90 notes!
    let recover_t0 = Instant::now();
    proxy_2.set_blackout(false);
    assert!(
        wait_until(Duration::from_secs(4), || client_2.is_connected()),
        "Scenario 2: client did not fast-reconnect after blackout lifted"
    );
    let reconnect_ms = recover_t0.elapsed().as_millis();

    for i in 210..300u32 {
        let t = 1.0 + i as f64 * 0.03;
        client_2.send_frame(
            2,
            t,
            t,
            false,
            &[(0.2, 0.1)],
            &[MirrorJudgeEvent::Judged {
                time: t,
                line_id: 0,
                note_id: i,
                kind: 0,
                diff: 0.003,
            }],
        );
    }
    client_2.send_chart_end();

    let mut clean_end_2 = false;
    let ok_2 = wait_until(Duration::from_secs(10), || {
        for ev in drain_test_host_events() {
            match ev {
                GameSyncEvent::Frame { judgements, .. } => {
                    for j in judgements {
                        if let MirrorJudgeEvent::Judged { note_id, .. } = j {
                            received_notes_2.push(note_id);
                        }
                    }
                }
                GameSyncEvent::ChartEnd => clean_end_2 = true,
                _ => {}
            }
        }
        clean_end_2 && received_notes_2.len() == 300
    });
    assert!(
        ok_2,
        "Scenario 2: expected 300/300 notes + clean ChartEnd, got {} (end={clean_end_2})",
        received_notes_2.len()
    );
    let unique_2: HashSet<u32> = received_notes_2.iter().copied().collect();
    assert_eq!(unique_2.len(), 300, "Scenario 2: missing or duplicate note IDs!");
    println!(
        "[Scenario 2] PASS — Reconnected in {reconnect_ms}ms after 1.8s blackout; 300/300 notes converged with 0 loss!"
    );
    client_2.shutdown();
    drop(proxy_2);

    // ------------------------------------------------------------------------
    // SCENARIO 3: Normal Mode Grace Window Expiration (Permanent Disconnect)
    // ------------------------------------------------------------------------
    println!("[Scenario 3] Normal Mode: Grace window timeout clean stop on permanent disconnect...");
    let host_cache_3 = sandbox.path().join("host_cache_3");
    reset_host_test_state(false, Some(host_cache_3));
    set_normal_disconnect_grace_ms(700);

    let (chart_dir_3, chart_info_3) = create_synthetic_chart_dir(
        sandbox.path(),
        "chart_s3",
        "Grace Timeout Test",
        "HD Lv.12",
        40,
        2000,
    );
    let proxy_3 = NetChaosProxy::start(host_addr, ChaosProfile::clean_lan(), 0xC33CE03);
    let client_3 = HeadlessMirrorClient::spawn(
        "tab-normal-s3",
        "PermanentDrop",
        false,
        proxy_3.addr(),
        sandbox.path().join("client_cache_3"),
    );
    assert!(wait_until(Duration::from_secs(3), || client_3.is_connected()));
    client_3.notify_chart_launch(chart_dir_3, &chart_info_3, &Config::default());
    assert!(wait_until(Duration::from_secs(5), || take_pending_host_launch().is_some()));

    proxy_3.set_blackout(true);
    client_3.shutdown();

    thread::sleep(Duration::from_millis(250));
    let early_end = drain_test_host_events()
        .into_iter()
        .any(|e| matches!(e, GameSyncEvent::ChartEnd));
    assert!(!early_end, "Scenario 3: ChartEnd fired before 700ms grace window expired!");

    let mut expired_end = false;
    assert!(
        wait_until(Duration::from_secs(3), || {
            for ev in drain_test_host_events() {
                if matches!(ev, GameSyncEvent::ChartEnd) {
                    expired_end = true;
                }
            }
            expired_end
        }),
        "Scenario 3: ChartEnd did not fire after grace window expired"
    );
    println!("[Scenario 3] PASS — Held session during grace window and stopped cleanly after timeout!");
    drop(proxy_3);

    // ------------------------------------------------------------------------
    // SCENARIO 4: Mid-Upload Hard TCP Drop — Partial Cache Protection & Auto-Retry
    // ------------------------------------------------------------------------
    println!("[Scenario 4] Mid-transfer TCP drop: preventing corrupt .complete cache & verifying auto-retry...");
    let host_cache_4 = sandbox.path().join("host_cache_4");
    reset_host_test_state(false, Some(host_cache_4.clone()));

    // ~240 KB audio file throttled to 96 KB/s (~2.5s upload) so we can reliably sever mid-transfer!
    let (chart_dir_4, chart_info_4) = create_synthetic_chart_dir(
        sandbox.path(),
        "chart_s4",
        "Partial Upload Guard",
        "AT Lv.16",
        60,
        15000,
    );
    let mut throttled = ChaosProfile::clean_lan();
    throttled.bandwidth_kbps = 96;
    throttled.max_chunk_bytes = 1024;
    let proxy_4 = NetChaosProxy::start(host_addr, throttled, 0xD44CE04);
    let client_4 = HeadlessMirrorClient::spawn(
        "tab-normal-s4",
        "UploadRetry",
        false,
        proxy_4.addr(),
        sandbox.path().join("client_cache_4"),
    );
    assert!(wait_until(Duration::from_secs(3), || client_4.is_connected()));

    let base_bytes = proxy_4.stats().bytes_c2s.load(Ordering::Relaxed);
    client_4.notify_chart_launch(chart_dir_4, &chart_info_4, &Config::default());

    // Wait until ~50 KB of the ~240 KB payload is in flight, then sever TCP!
    assert!(wait_until(Duration::from_secs(4), || {
        proxy_4.stats().bytes_c2s.load(Ordering::Relaxed) >= base_bytes + 45_000
    }));
    proxy_4.set_blackout(true);
    thread::sleep(Duration::from_millis(450));

    // Verify NO `.complete` marker exists anywhere in `host_cache_4`
    let has_corrupt_complete = walkdir::WalkDir::new(&host_cache_4)
        .into_iter()
        .flatten()
        .any(|e| e.file_name() == ".complete");
    assert!(
        !has_corrupt_complete && take_pending_host_launch().is_none(),
        "Scenario 4: corrupt partial transfer was falsely marked .complete!"
    );

    // Lift throttle & blackout -> verify client automatically retries and completes upload!
    proxy_4.set_profile(ChaosProfile::clean_lan());
    proxy_4.set_blackout(false);
    let launched_4 = wait_until(Duration::from_secs(8), || take_pending_host_launch().is_some());
    assert!(
        launched_4,
        "Scenario 4: client failed to auto-retry interrupted chart upload after reconnect"
    );
    println!("[Scenario 4] PASS — Partial cache rejected & cleaned; interrupted upload auto-recovered on reconnect!");
    client_4.shutdown();
    drop(proxy_4);

    // ------------------------------------------------------------------------
    // SCENARIO 5: 4-Device Tournament Mode Concurrent BP + Cover/Metadata Sync
    //             + Mid-Round Staggered Blackouts + Duplicate Replay Immunity
    // ------------------------------------------------------------------------
    println!("[Scenario 5] Tournament 4P: Concurrent BP + cover/meta sync + staggered mid-round drops + dedup...");
    let host_cache_5 = sandbox.path().join("host_cache_5");
    reset_host_test_state(true, Some(host_cache_5));

    // Import 5 maps into BO3 tournament pool (3 max games + 2 opening bans)
    let mut pez_paths = Vec::new();
    for (idx, (title, lvl)) in [
        ("Chronostasis", "IN Lv.15"),
        ("Distorted Fate", "AT Lv.16"),
        ("Luminescence", "IN Lv.15"),
        ("Igallta", "AT Lv.16"),
        ("Rrharil", "AT Lv.16"),
    ]
    .iter()
    .enumerate()
    {
        let (cdir, _) = create_synthetic_chart_dir(
            sandbox.path(),
            &format!("pool_map_{idx}"),
            title,
            lvl,
            200,
            5000,
        );
        let pez = sandbox.path().join(format!("pool_map_{idx}.pez"));
        pack_chart_dir_to_pez(&cdir, &pez);
        pez_paths.push(pez);
    }
    let imported = host_tournament_import_pool_zips(pez_paths).expect("import pool zips");
    assert_eq!(imported, 5);
    let pool_items = list_pool();
    assert_eq!(pool_items.len(), 5);
    for item in &pool_items {
        assert!(!item.cover_thumb_b64.is_empty(), "Pool entry missing cover_thumb_b64");
        assert_eq!(item.total_notes, 200, "Pool entry metadata total_notes mismatch");
        assert!(item.peak_nps > 0, "Pool entry metadata peak_nps missing");
    }

    set_tournament_format(TournamentFormat::Bo3);
    if !get_match_summary().auto_dispatch_pick {
        toggle_auto_dispatch_pick();
    }

    // Pre-bind 4 players to seats A(0, Red=1), B(1, Blue=2), C(2, Red=1), D(3, Blue=2)
    let roster_specs = [
        ("cid-red-a", "Alice", 0u8, 1u8),
        ("cid-blue-b", "Bob", 1u8, 2u8),
        ("cid-red-c", "Carol", 2u8, 1u8),
        ("cid-blue-d", "Dave", 3u8, 2u8),
    ];
    for &(cid, name, slot, team) in &roster_specs {
        upsert_roster_binding(cid, name.to_string(), slot, team);
    }

    let mut proxies_5 = Vec::new();
    let mut clients_5 = Vec::new();
    for (i, &(cid, name, _, _)) in roster_specs.iter().enumerate() {
        let px = NetChaosProxy::start(host_addr, ChaosProfile::weak_wifi(), 0xE550_0000 + i as u64);
        let cl = HeadlessMirrorClient::spawn(
            cid,
            name,
            true,
            px.addr(),
            sandbox.path().join(format!("tm_client_cache_{i}")),
        );
        proxies_5.push(px);
        clients_5.push(cl);
    }

    assert!(
        wait_until(Duration::from_secs(8), || {
            clients_5.iter().all(|c| c.is_connected() && c.tournament_sync_state().is_some())
                && list_hub_clients().len() == 4
        }),
        "Scenario 5: not all 4 tournament clients connected & received TournamentStateSync"
    );

    // Verify roster seat & team bindings + cover/metadata sync arrived on every client
    for (idx, cl) in clients_5.iter().enumerate() {
        assert_eq!(cl.assigned_slot(), idx as u8);
        let sync = cl.tournament_sync_state().unwrap();
        assert_eq!(sync.pool.len(), 5);
        assert!(!sync.pool[0].cover_jpeg_b64.is_empty());
        assert_eq!(sync.pool[0].total_notes, 200);
    }

    // Collaborative BP under chaos:
    // Step 1: Red (Alice, slot 0) bans pool[0]
    // Step 2: Blue (Bob, slot 1) bans pool[1] WHILE Bob's proxy is blacked out for 450ms!
    // Step 3: Red (Carol, slot 2) picks pool[2] -> triggers auto-dispatch to all 4 clients!
    start_standard_bp(1);
    let key0 = pool_items[0].chart_key.clone();
    let key1 = pool_items[1].chart_key.clone();
    let key2 = pool_items[2].chart_key.clone();

    clients_5[0].send_bp_select(key0.clone(), false);
    assert!(wait_until(Duration::from_secs(5), || {
        matches!(list_pool()[0].status, PoolItemStatus::Banned { by_team: 1, .. })
    }));

    // Black out Bob right as Bob taps Ban!
    proxies_5[1].set_blackout(true);
    clients_5[1].send_bp_select(key1.clone(), false);
    thread::sleep(Duration::from_millis(450));
    proxies_5[1].set_blackout(false);
    assert!(
        wait_until(Duration::from_secs(6), || {
            matches!(list_pool()[1].status, PoolItemStatus::Banned { by_team: 2, .. })
        }),
        "Scenario 5: Bob's offline-queued BP Ban was not delivered upon reconnect!"
    );

    // Black out Dave briefly during chart auto-dispatch so Dave must recover chart download on reconnect!
    proxies_5[3].set_blackout(true);
    clients_5[2].send_bp_select(key2.clone(), true);
    thread::sleep(Duration::from_millis(500));
    proxies_5[3].set_blackout(false);

    // Wait for all 4 clients to receive the dispatched chart and report ChartReady
    assert!(
        wait_until(Duration::from_secs(12), || {
            for cl in &clients_5 {
                if cl.take_tournament_launch().is_some() {
                    cl.notify_chart_ready();
                }
            }
            let hub = list_hub_clients();
            hub.len() == 4 && hub.iter().all(|c| c.online && c.chart_ready)
        }),
        "Scenario 5: not all 4 tournament clients downloaded chart & reported ChartReady"
    );

    // Synchronized match start across all 4 devices
    let started_cnt = host_tournament_start_all().expect("host_tournament_start_all");
    assert_eq!(started_cnt, 4);
    let _ = take_pending_host_launch();

    // Per-player judgement plan across 200 notes:
    // Alice (Slot 0, Red):  200 Perfect -> 1,000,000 (drops offline during notes 70..130!)
    // Bob   (Slot 1, Blue): 190 Perfect, 10 Good      (drops offline during notes 90..155!)
    // Carol (Slot 2, Red):  195 Perfect, 5 Good       (sends duplicate replayed judgements!)
    // Dave  (Slot 3, Blue): 180 Perfect, 10 Good, 5 Bad, 5 Miss
    let note_kind_for = |player_idx: usize, note_id: u32| -> u8 {
        match player_idx {
            0 => 0,
            1 => {
                if note_id < 190 { 0 } else { 1 }
            }
            2 => {
                if note_id < 195 { 0 } else { 1 }
            }
            _ => {
                if note_id < 180 {
                    0
                } else if note_id < 190 {
                    1
                } else if note_id < 195 {
                    2
                } else {
                    3
                }
            }
        }
    };

    for n in 0..200u32 {
        if n == 70 {
            // Confirm Alice's pre-drop notes have reached the server, then sever mid-stream!
            assert!(wait_until(Duration::from_secs(4), || {
                list_hub_clients()
                    .iter()
                    .find(|c| c.slot == 0)
                    .is_some_and(|c| c.perfect >= 40)
            }));
            proxies_5[0].set_blackout(true);
        }
        if n == 90 {
            proxies_5[1].set_blackout(true);
        }
        if n == 130 {
            // Verify Alice's session & pre-drop score were NOT wiped while offline mid-round!
            assert!(wait_until(Duration::from_secs(4), || {
                list_hub_clients()
                    .iter()
                    .find(|c| c.slot == 0)
                    .is_some_and(|c| !c.online)
            }));
            let hub_mid = list_hub_clients();
            assert_eq!(hub_mid.len(), 4, "Disconnected player vanished from HubRegistry mid-round!");
            let alice_mid = hub_mid.iter().find(|c| c.slot == 0).unwrap();
            assert!(!alice_mid.online);
            assert!(alice_mid.perfect >= 40, "Alice's mid-round perfect count was wiped on disconnect!");
            proxies_5[0].set_blackout(false);
        }
        if n == 155 {
            proxies_5[1].set_blackout(false);
        }

        let t = 0.5 + n as f64 * 0.025;
        for (p_idx, cl) in clients_5.iter().enumerate() {
            let ev = MirrorJudgeEvent::Judged {
                time: t,
                line_id: 0,
                note_id: n,
                kind: note_kind_for(p_idx, n),
                diff: 0.001,
            };
            cl.send_frame(2, t, t, false, &[(0.1, 0.0)], std::slice::from_ref(&ev));
            // Intentionally inject duplicate wire-level judgement frame on Carol (Slot 2) every 5th note!
            if p_idx == 2 && n % 5 == 0 {
                cl.inject_raw_duplicate_frame(t + 0.001, ev);
            }
        }
        if n % 20 == 0 {
            thread::sleep(Duration::from_millis(25));
        }
    }

    // Wait for all 4 slots to converge to 200 judged notes on the server
    let converged_5 = wait_until(Duration::from_secs(15), || {
        let hub = list_hub_clients();
        hub.len() == 4
            && hub
                .iter()
                .all(|c| c.online && (c.perfect + c.good + c.bad + c.miss) == 200)
    });
    assert!(
        converged_5,
        "Scenario 5: 4 players did not converge to 200/200 judged notes: {:?}",
        list_hub_clients()
            .iter()
            .map(|c| (c.slot, c.online, c.perfect, c.good, c.bad, c.miss))
            .collect::<Vec<_>>()
    );

    let settlement = compute_tournament_settlement(0).expect("compute_tournament_settlement");
    assert_eq!(settlement.standings.len(), 4);

    let find_slot = |slot: u8| {
        settlement
            .standings
            .iter()
            .find(|p| p.slot == slot)
            .expect("find slot in settlement")
    };
    assert_eq!(find_slot(0).counts, [200, 0, 0, 0]);
    assert_eq!(find_slot(0).score, 1_000_000);
    assert_eq!(find_slot(0).max_combo, 200);
    assert_eq!(find_slot(1).counts, [190, 10, 0, 0]);
    assert_eq!(find_slot(2).counts, [195, 5, 0, 0]); // Zero double-counting despite duplicate replays!
    assert_eq!(find_slot(3).counts, [180, 10, 5, 5]);

    notify_tournament_round_ended();
    let summary = get_match_summary();
    assert_eq!(summary.red_wins, 1);
    assert_eq!(summary.blue_wins, 0);
    println!(
        "[Scenario 5] PASS — 4P BP, chart recovery, mid-round blackouts, and idempotent deduplication converged 100% (Red {}:{} Blue)!",
        summary.red_wins, summary.blue_wins
    );

    for cl in clients_5 {
        cl.shutdown();
    }
    drop(proxies_5);

    // ------------------------------------------------------------------------
    // SCENARIO 6: Danmaku @PLR Queue Parsing & Auto-Dequeue Verification
    // ------------------------------------------------------------------------
    println!("[Scenario 6] Live event @PLR danmaku queue & auto-dequeue verification...");
    prpr::meta_window::clear_queue();
    let r1 = prpr::meta_window::parse_plr_request("@PLR78617").expect("parse @PLR78617");
    assert_eq!(r1, ("#78617".to_string(), String::new()));
    prpr::meta_window::push_queue_item(r1.0, r1.1);

    let r2 = prpr::meta_window::parse_plr_request("点歌 @PLR全速向光").expect("parse @PLR全速向光");
    assert_eq!(r2, (String::new(), "全速向光".to_string()));
    prpr::meta_window::push_queue_item(r2.0, r2.1);

    let r3 = prpr::meta_window::parse_plr_request("@PLR99123+Ragnarok").expect("parse @PLR99123+Ragnarok");
    assert_eq!(r3, ("#99123".to_string(), "Ragnarok".to_string()));
    prpr::meta_window::push_queue_item(r3.0, r3.1);

    assert_eq!(prpr::meta_window::list_queue_items().len(), 3);
    assert!(prpr::meta_window::remove_matching_queue_item(Some(78617), "Other"));
    assert!(prpr::meta_window::remove_matching_queue_item(None, "全速向光"));
    assert!(prpr::meta_window::remove_matching_queue_item(Some(99123), "Ragnarok"));
    assert!(prpr::meta_window::list_queue_items().is_empty());
    println!("[Scenario 6] PASS — All @PLR formats parsed, enqueued, and auto-dequeued cleanly!");
}
