//! Standalone TCP Network Environment Impairment Proxy for Phira Live (`PLC <-> NetChaos <-> PLS`).
//!
//! Usage example:
//!   cargo run -p prpr --example net_chaos_proxy -- --listen 127.0.0.1:29583 --target 127.0.0.1:29483 \
//!       --latency-ms 50 --jitter-ms 40 --loss-pct 18 --stall-ms 280 --bandwidth-kbps 256 --chunk-bytes 64 \
//!       --drop-every-ms 12000 --blackout-ms 2500

use rand::{rngs::StdRng, Rng, SeedableRng};
use std::{
    env,
    io::{Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug)]
struct ProxyConfig {
    listen: SocketAddr,
    target: SocketAddr,
    latency_ms: u64,
    jitter_ms: u64,
    loss_pct: u8,
    stall_ms: u64,
    bandwidth_kbps: u64,
    chunk_bytes: usize,
    drop_every_ms: u64,
    blackout_ms: u64,
    duration_sec: u64,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            listen: "127.0.0.1:29583".parse().unwrap(),
            target: "127.0.0.1:29483".parse().unwrap(),
            latency_ms: 40,
            jitter_ms: 30,
            loss_pct: 15,
            stall_ms: 240,
            bandwidth_kbps: 512,
            chunk_bytes: 256,
            drop_every_ms: 0,
            blackout_ms: 2000,
            duration_sec: 0,
        }
    }
}

struct SharedState {
    cfg: ProxyConfig,
    blackout: AtomicBool,
    stop: AtomicBool,
    active: Mutex<Vec<(TcpStream, TcpStream)>>,
    conns: AtomicUsize,
    drops: AtomicUsize,
    stalls: AtomicUsize,
    tx_bytes: AtomicU64,
    rx_bytes: AtomicU64,
}

fn parse_args() -> ProxyConfig {
    let mut cfg = ProxyConfig::default();
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let k = args[i].as_str();
        let next_val = args.get(i + 1).map(|s| s.as_str());
        match (k, next_val) {
            ("--listen", Some(v)) => {
                cfg.listen = v.parse().expect("invalid --listen SocketAddr");
                i += 2;
            }
            ("--target", Some(v)) => {
                cfg.target = v.parse().expect("invalid --target SocketAddr");
                i += 2;
            }
            ("--latency-ms", Some(v)) => {
                cfg.latency_ms = v.parse().expect("invalid --latency-ms");
                i += 2;
            }
            ("--jitter-ms", Some(v)) => {
                cfg.jitter_ms = v.parse().expect("invalid --jitter-ms");
                i += 2;
            }
            ("--loss-pct", Some(v)) => {
                cfg.loss_pct = v.parse::<u8>().expect("invalid --loss-pct").min(100);
                i += 2;
            }
            ("--stall-ms", Some(v)) => {
                cfg.stall_ms = v.parse().expect("invalid --stall-ms");
                i += 2;
            }
            ("--bandwidth-kbps", Some(v)) => {
                cfg.bandwidth_kbps = v.parse().expect("invalid --bandwidth-kbps");
                i += 2;
            }
            ("--chunk-bytes", Some(v)) => {
                cfg.chunk_bytes = v.parse::<usize>().expect("invalid --chunk-bytes").clamp(1, 16384);
                i += 2;
            }
            ("--drop-every-ms", Some(v)) => {
                cfg.drop_every_ms = v.parse().expect("invalid --drop-every-ms");
                i += 2;
            }
            ("--blackout-ms", Some(v)) => {
                cfg.blackout_ms = v.parse().expect("invalid --blackout-ms");
                i += 2;
            }
            ("--duration-sec", Some(v)) => {
                cfg.duration_sec = v.parse().expect("invalid --duration-sec");
                i += 2;
            }
            ("--help" | "-h", _) => {
                println!(
                    "Phira Live Network Chaos Proxy\n\
                     Options:\n\
                       --listen <ip:port>        Proxy listen address (default 127.0.0.1:29583)\n\
                       --target <ip:port>        PLS target address (default 127.0.0.1:29483)\n\
                       --latency-ms <ms>         Base one-way latency (default 40)\n\
                       --jitter-ms <ms>          Random jitter range (default 30)\n\
                       --loss-pct <0..100>       Packet-loss stall percentage (default 15)\n\
                       --stall-ms <ms>           Max RTO stall burst duration (default 240)\n\
                       --bandwidth-kbps <KB/s>   Bandwidth limit in KB/s, 0=unlimited (default 512)\n\
                       --chunk-bytes <1..16384>  Max TCP fragment size (default 256)\n\
                       --drop-every-ms <ms>      Periodic temporary link drop interval, 0=off\n\
                       --blackout-ms <ms>        Blackout duration per drop (default 2000)\n\
                       --duration-sec <sec>      Auto-exit after N seconds, 0=run forever"
                );
                std::process::exit(0);
            }
            _ => {
                i += 1;
            }
        }
    }
    cfg
}

fn pump(mut r: TcpStream, mut w: TcpStream, st: Arc<SharedState>, c2s: bool, seed: u64) {
    let (tx, rx) = std::sync::mpsc::sync_channel::<(Instant, Vec<u8>)>(512);
    let st_w = Arc::clone(&st);
    let frag = st.cfg.chunk_bytes.clamp(1, 16384);
    let wh = thread::spawn(move || {
        while let Ok((deliver_at, data)) = rx.recv() {
            if st_w.stop.load(Ordering::Relaxed) || st_w.blackout.load(Ordering::Relaxed) {
                break;
            }
            let now = Instant::now();
            if deliver_at > now {
                thread::sleep(deliver_at - now);
            }
            if st_w.blackout.load(Ordering::Relaxed) {
                break;
            }
            let mut ok = true;
            for slice in data.chunks(frag) {
                if w.write_all(slice).is_err() {
                    ok = false;
                    break;
                }
            }
            if !ok || w.flush().is_err() {
                break;
            }
            if c2s {
                st_w.tx_bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
            } else {
                st_w.rx_bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
            }
        }
        let _ = w.shutdown(Shutdown::Both);
    });

    let mut rng = StdRng::seed_from_u64(seed);
    let mut buf = [0u8; 4096];
    let mut win_t = Instant::now();
    let mut win_b = 0u64;
    let mut prev_t = Instant::now();

    loop {
        if st.stop.load(Ordering::Relaxed) || st.blackout.load(Ordering::Relaxed) {
            break;
        }
        let n = match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if st.blackout.load(Ordering::Relaxed) {
            break;
        }
        if st.cfg.bandwidth_kbps > 0 {
            let bps = st.cfg.bandwidth_kbps * 1024;
            win_b += n as u64;
            let need = win_b as f64 / bps as f64;
            let got = win_t.elapsed().as_secs_f64();
            if need > got {
                thread::sleep(Duration::from_secs_f64((need - got).min(1.5)));
            }
            if win_t.elapsed() >= Duration::from_millis(500) {
                win_t = Instant::now();
                win_b = 0;
            }
        }
        let mut delay = st.cfg.latency_ms
            + if st.cfg.jitter_ms > 0 {
                rng.gen_range(0..=st.cfg.jitter_ms)
            } else {
                0
            };
        if st.cfg.loss_pct > 0 && rng.gen_range(0..100) < st.cfg.loss_pct {
            delay += rng.gen_range((st.cfg.stall_ms / 3).max(10)..=st.cfg.stall_ms.max(20));
            st.stalls.fetch_add(1, Ordering::Relaxed);
        }
        let deliver_at = (Instant::now() + Duration::from_millis(delay)).max(prev_t);
        prev_t = deliver_at;
        if tx.send((deliver_at, buf[..n].to_vec())).is_err() {
            break;
        }
    }
    drop(tx);
    let _ = r.shutdown(Shutdown::Both);
    let _ = wh.join();
}

fn main() {
    let cfg = parse_args();
    let listener = TcpListener::bind(cfg.listen).expect("failed to bind --listen address");
    println!(
        "[NetChaosProxy] {} -> {} | latency={}ms±{}ms loss={}% stall<={}ms bw={}KB/s chunk={}B",
        cfg.listen,
        cfg.target,
        cfg.latency_ms,
        cfg.jitter_ms,
        cfg.loss_pct,
        cfg.stall_ms,
        cfg.bandwidth_kbps,
        cfg.chunk_bytes
    );

    let st = Arc::new(SharedState {
        cfg,
        blackout: AtomicBool::new(false),
        stop: AtomicBool::new(false),
        active: Mutex::new(Vec::new()),
        conns: AtomicUsize::new(0),
        drops: AtomicUsize::new(0),
        stalls: AtomicUsize::new(0),
        tx_bytes: AtomicU64::new(0),
        rx_bytes: AtomicU64::new(0),
    });

    if cfg.drop_every_ms > 0 {
        let st_drop = Arc::clone(&st);
        thread::spawn(move || loop {
            thread::sleep(Duration::from_millis(st_drop.cfg.drop_every_ms));
            if st_drop.stop.load(Ordering::Relaxed) {
                break;
            }
            st_drop.blackout.store(true, Ordering::SeqCst);
            if let Ok(mut g) = st_drop.active.lock() {
                for (c, u) in g.drain(..) {
                    let _ = c.shutdown(Shutdown::Both);
                    let _ = u.shutdown(Shutdown::Both);
                    st_drop.drops.fetch_add(1, Ordering::Relaxed);
                }
            }
            println!("[NetChaosProxy] Blackout ON ({}ms)", st_drop.cfg.blackout_ms);
            thread::sleep(Duration::from_millis(st_drop.cfg.blackout_ms));
            st_drop.blackout.store(false, Ordering::SeqCst);
            println!("[NetChaosProxy] Blackout OFF");
        });
    }

    if cfg.duration_sec > 0 {
        let st_dur = Arc::clone(&st);
        let listen_addr = cfg.listen;
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(st_dur.cfg.duration_sec));
            st_dur.stop.store(true, Ordering::SeqCst);
            let _ = TcpStream::connect_timeout(&listen_addr, Duration::from_millis(50));
        });
    }

    let mut seq = 0u64;
    for incoming in listener.incoming().flatten() {
        if st.stop.load(Ordering::SeqCst) {
            break;
        }
        if st.blackout.load(Ordering::SeqCst) {
            let _ = incoming.shutdown(Shutdown::Both);
            continue;
        }
        let Ok(upstream) = TcpStream::connect_timeout(&cfg.target, Duration::from_millis(1000)) else {
            let _ = incoming.shutdown(Shutdown::Both);
            continue;
        };
        let _ = incoming.set_nodelay(true);
        let _ = upstream.set_nodelay(true);
        st.conns.fetch_add(1, Ordering::Relaxed);
        if let (Ok(ck), Ok(uk)) = (incoming.try_clone(), upstream.try_clone()) {
            if let Ok(mut g) = st.active.lock() {
                g.push((ck, uk));
            }
        }
        let (Ok(cr), Ok(ur)) = (incoming.try_clone(), upstream.try_clone()) else {
            continue;
        };
        seq += 1;
        let s1 = Arc::clone(&st);
        let s2 = Arc::clone(&st);
        thread::spawn(move || pump(cr, upstream, s1, true, 0x1234_5678 ^ seq));
        thread::spawn(move || pump(ur, incoming, s2, false, 0x8765_4321 ^ seq));
    }

    println!(
        "[NetChaosProxy] Done: conns={} drops={} stalls={} c2s={}B s2c={}B",
        st.conns.load(Ordering::Relaxed),
        st.drops.load(Ordering::Relaxed),
        st.stalls.load(Ordering::Relaxed),
        st.tx_bytes.load(Ordering::Relaxed),
        st.rx_bytes.load(Ordering::Relaxed),
    );
}
