//! Card thread: owns the card handle (the driver allows one open handle), polls read-only status while idle and runs
//! jobs on request: validation, a continuous mirror session (showcase "Change mirror") and the "Keeps your PC free"
//! comparison. Talks to the UI only through channels.
use crate::checks;
use crate::showcase::{self, diff_into, thread_cpu, HostWorld, Workload, CELLS, GROUPS_PER_CELL};
use scn2_host::{big, Card, LINES};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
pub struct Status {
    pub open: bool,
    pub error: String,
    pub swapped: bool,
    pub ring_bus: u64,
    pub ring_kib: u32,
    pub armed: bool,
    pub card_base: u32,
    pub card_log2: u32,
    pub scn2: u32,
    pub fence: u32,
    pub viol: u32,
    pub frames: u32,
    pub line_writes: u32,
    pub lines_sent: u32,
    pub anomalies: u32,
    pub ops: u32,
    pub wp: u32,
    pub rp: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Fail,
    Info,
    Skipped,
}

#[derive(Clone)]
pub struct Row {
    pub name: String,
    pub verdict: Verdict,
    pub detail: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Method {
    Card,
    Ddr5,
    PcieCopy,
}

impl Method {
    pub fn name(self) -> &'static str {
        match self {
            Method::Card => "Card finds the changes (DDR3 + filter)",
            Method::Ddr5 => "CPU, data already in DDR5",
            Method::PcieCopy => "CPU, copy 1 GB over PCIe + diff",
        }
    }
    pub fn short(self) -> &'static str {
        match self {
            Method::Card => "Card",
            Method::Ddr5 => "CPU (DDR5)",
            Method::PcieCopy => "CPU (PCIe copy)",
        }
    }
    pub fn uses_card(self) -> bool {
        self != Method::Ddr5
    }
}

#[derive(Clone, Copy)]
pub struct MirrorCfg {
    pub method: Method,
    pub rate_pct: f64,
    pub run: u32,
    pub fps_cap: f32,
    pub sleep_wait: bool,
    pub threads: usize,
}

pub struct MirrorFrame {
    pub method: Method,
    pub frame: u64,
    pub ms: f64,
    pub lines: u64,
    pub bytes: u64,
    pub cpu_ms: f64,
    pub heat: Vec<u32>,
    /// ms after the start of the update when finding/receiving changes began
    pub find_from_ms: f64,
    pub rate_pct: f64,
    pub run: u32,
    pub threads: usize,
    pub sleep_wait: bool,
}

#[derive(Clone)]
pub struct FreeCfg {
    pub secs: f64,
    pub fps: f32,
    pub rate_pct: f64,
    pub workloads: Vec<Workload>,
    pub mirror_threads: usize,
}

#[derive(Clone)]
pub struct FreeSeg {
    pub workload: Workload,
    pub background: &'static str,
    pub score: f64,
    pub frames: u64,
    pub fps: f64,
    pub cores_used: f64,
    pub verified: Option<bool>,
}

/// "Spot the difference": the same number of small changes hidden in 1 GB, on the card and in DDR5.
#[derive(Clone, Copy)]
pub struct RaceCfg {
    pub rounds: u32,
    pub spots: u32,
    pub threads: usize,
}

/// One measured round. Cells are 4 KB patches (index into the CELLS_W x CELLS_H map) that changed.
#[derive(Clone)]
pub struct RaceRound {
    pub round: u32,
    pub card_ms: f64,
    pub card_from_ms: f64,
    pub card_cells: Vec<u32>,
    pub cpu_ms: f64,
    pub cpu_cells: Vec<u32>,
    pub threads: usize,
}

pub enum Cmd {
    RaceRun(RaceCfg),
    Validate(checks::Config),
    SetLive(bool),
    MirrorStart(MirrorCfg),
    MirrorSet(MirrorCfg),
    MirrorStop,
    MirrorVerify,
    FreeRun(FreeCfg),
}

pub enum Ev {
    Status(Status),
    Row(Row),
    Progress(f32, String),
    Frames(Vec<f64>),
    Done { pass: bool, report: String },
    MirrorState(String),
    Mirror(MirrorFrame),
    Verified { ok: bool, detail: String },
    FreeSeg(FreeSeg),
    FreeDone(String),
    RaceState(String),
    Round(RaceRound),
    RaceDone { ok: bool, detail: String },
}

pub struct Job<'a> {
    pub tx: &'a Sender<Ev>,
    pub cancel: &'a AtomicBool,
    pub ctx: &'a eframe::egui::Context,
}

impl Job<'_> {
    pub fn send(&self, e: Ev) {
        let _ = self.tx.send(e);
        self.ctx.request_repaint();
    }
    pub fn row(&self, name: &str, verdict: Verdict, detail: impl Into<String>) {
        self.send(Ev::Row(Row { name: name.into(), verdict, detail: detail.into() }));
    }
    pub fn progress(&self, f: f32, what: impl Into<String>) {
        self.send(Ev::Progress(f, what.into()));
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

pub fn read_status(c: &mut Card) -> io::Result<Status> {
    let (bus, size, armed, ..) = c.dma_info()?;
    Ok(Status {
        open: true,
        error: String::new(),
        swapped: c.swap,
        ring_bus: bus,
        ring_kib: size.saturating_sub(4096) >> 10,
        armed,
        card_base: c.s(0x40)?,
        card_log2: c.s(0x44)?,
        scn2: c.s(0x04)?,
        fence: c.r32(0x4fc)?,
        viol: c.s(0x4c)? >> 16,
        frames: c.s(0x1c)?,
        line_writes: c.s(0x20)?,
        lines_sent: c.s(0x24)?,
        anomalies: c.s(0x30)?,
        ops: c.s(0x58)?,
        wp: c.s(0x54)?,
        rp: c.s(0x50)?,
    })
}

fn k_for(rate_pct: f64, run: u32) -> u32 {
    ((LINES as f64 * rate_pct / 100.0 / run.max(1) as f64).round() as u32).max(1)
}

fn seed() -> u32 {
    (Instant::now().elapsed().subsec_nanos() ^ std::process::id().rotate_left(7) ^ 0x2545_f491) | 1
}

/// A running mirror: the buffers it needs depend on the method.
struct Session {
    cfg: MirrorCfg,
    mirror: Vec<u8>,
    cur: Vec<u8>,
    host: Option<HostWorld>,
    frame: u64,
    applied: Option<(u32, u32)>,
}

fn session_start(card: Option<&mut Card>, cfg: MirrorCfg, job: &Job) -> io::Result<Session> {
    let mut s = Session { cfg, mirror: Vec::new(), cur: Vec::new(), host: None, frame: 0, applied: None };
    match cfg.method {
        Method::Ddr5 => {
            job.send(Ev::MirrorState("preparing 2 x 1 GB in host RAM".into()));
            s.host = Some(HostWorld::new());
        }
        Method::Card | Method::PcieCopy => {
            let c = card.ok_or_else(|| io::Error::other("card not available"))?;
            c.ready()?;
            c.adopt_ring()?;
            job.send(Ev::MirrorState("copying the card's 1 GB once to start (about 8 s)".into()));
            c.command(4)?;
            s.mirror = big();
            c.sync(3, &mut s.mirror)?;
            if cfg.method == Method::PcieCopy {
                s.cur = big();
            }
        }
    }
    job.send(Ev::MirrorState("running".into()));
    Ok(s)
}

fn session_frame(card: Option<&mut Card>, s: &mut Session) -> io::Result<MirrorFrame> {
    let cfg = s.cfg;
    let k = k_for(cfg.rate_pct, cfg.run);
    let mut heat = vec![0u32; CELLS];
    let (t0, cpu0) = (Instant::now(), thread_cpu());
    let mut find_from_ms = 0.0;
    let (lines, bytes, extra_cpu) = match cfg.method {
        Method::Ddr5 => {
            let h = s.host.as_mut().unwrap();
            h.produce(k as usize, cfg.run as usize); // the data source: untimed, like the card's producer
            let (t1, c1) = (Instant::now(), thread_cpu());
            let (n, cpu) = h.diff(cfg.threads, &mut heat);
            let _ = (t1, c1);
            s.frame += 1;
            let ms = t1.elapsed().as_secs_f64() * 1e3;
            return Ok(MirrorFrame {
                method: cfg.method, frame: s.frame, ms, lines: n, bytes: 0, cpu_ms: cpu * 1e3, heat, find_from_ms: 0.0, rate_pct: cfg.rate_pct,
                run: cfg.run, threads: cfg.threads, sleep_wait: cfg.sleep_wait,
            });
        }
        Method::Card => {
            let c = card.ok_or_else(|| io::Error::other("card not available"))?;
            if s.applied != Some((k, cfg.run)) {
                c.producer(k * cfg.run, cfg.run, 0, seed())?; // the card counts total lines, k is clumps
                s.applied = Some((k, cfg.run));
            }
            c.poll_sleep = cfg.sleep_wait;
            c.command(1)?;
            c.heat = std::mem::take(&mut heat);
            c.heat_div = GROUPS_PER_CELL;
            let ts = t0.elapsed().as_secs_f64() * 1e3;
            let r = c.sync(2, &mut s.mirror);
            heat = std::mem::take(&mut c.heat);
            c.poll_sleep = false;
            let st = r?;
            find_from_ms = ts + st.first_s * 1e3;
            (st.lines, st.bytes, 0.0)
        }
        Method::PcieCopy => {
            let c = card.ok_or_else(|| io::Error::other("card not available"))?;
            if s.applied != Some((k, cfg.run)) {
                c.producer(k * cfg.run, cfg.run, 0, seed())?; // the card counts total lines, k is clumps
                s.applied = Some((k, cfg.run));
            }
            c.poll_sleep = cfg.sleep_wait;
            c.command(1)?;
            let r = c.sync(3, &mut s.cur);
            c.poll_sleep = false;
            let st = r?;
            find_from_ms = t0.elapsed().as_secs_f64() * 1e3;
            let (n, cpu) = diff_into(&s.cur, &mut s.mirror, cfg.threads, &mut heat);
            (n, st.bytes, cpu)
        }
    };
    s.frame += 1;
    Ok(MirrorFrame {
        method: cfg.method,
        frame: s.frame,
        ms: t0.elapsed().as_secs_f64() * 1e3,
        lines,
        bytes,
        cpu_ms: (thread_cpu() - cpu0 + extra_cpu) * 1e3,
        heat,
        find_from_ms,
        rate_pct: cfg.rate_pct,
        run: cfg.run,
        threads: cfg.threads,
        sleep_wait: cfg.sleep_wait,
    })
}

fn session_verify(card: Option<&mut Card>, s: &mut Session, job: &Job) -> io::Result<(bool, String)> {
    match s.cfg.method {
        Method::Ddr5 => {
            let ok = s.host.as_ref().unwrap().identical();
            Ok((ok, format!("frame {}: copy vs data in DDR5 {}", s.frame, if ok { "identical" } else { "DIFFERENT" })))
        }
        _ => {
            let c = card.ok_or_else(|| io::Error::other("card not available"))?;
            job.send(Ev::MirrorState("verifying: reading the card's full 1 GB (about 8 s)".into()));
            let mut check = big();
            c.sync(3, &mut check)?;
            let (bad, first) = scn2_host::diff_lines(&s.mirror, &check);
            job.send(Ev::MirrorState("running".into()));
            Ok((
                bad == 0,
                format!(
                    "frame {}: PC copy vs full readback of the card's 1 GB: {}",
                    s.frame,
                    if bad == 0 { "identical".into() } else { format!("{bad} lines differ (first {first:?})") }
                ),
            ))
        }
    }
}

/// "Keeps your PC free": for each workload, run it alone, then with the card keeping the 1 GB copy up to date, then
/// with the CPU doing the same job on data in DDR5, all at the same update rate.
fn free_compare(card: Option<&mut Card>, cfg: &FreeCfg, job: &Job) -> io::Result<String> {
    let all = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let c = card.ok_or_else(|| io::Error::other("card not available"))?;
    c.ready()?;
    c.adopt_ring()?;
    job.progress(0.01, "copying the card's 1 GB once to start (about 8 s)");
    c.command(4)?;
    let mut cmirror = big();
    c.sync(3, &mut cmirror)?;
    let k = k_for(cfg.rate_pct, 1);
    c.producer(k, 1, 0, seed())?;
    job.progress(0.05, "preparing 2 x 1 GB in host RAM");
    let mut host = HostWorld::new();
    let mut report = format!(
        "Keeps your PC free: {} s per segment, background copy kept up to date at {} updates/s, {:.2} % changed per update\n",
        cfg.secs, cfg.fps, cfg.rate_pct
    );
    let backgrounds: [(&'static str, Option<Method>); 3] = [("Nothing", None), ("Card", Some(Method::Card)), ("CPU (DDR5)", Some(Method::Ddr5))];
    let nseg = (cfg.workloads.len() * 3) as f32;
    let mut seg_i = 0f32;
    for &w in &cfg.workloads {
        for &(bgname, bg) in &backgrounds {
            if job.cancelled() {
                return Err(io::Error::other("cancelled"));
            }
            job.progress(0.08 + 0.9 * seg_i / nseg, format!("{} with background: {bgname}", w.name()));
            seg_i += 1.0;
            let period = Duration::from_secs_f64(1.0 / cfg.fps.max(0.1) as f64);
            let mut frames = 0u64;
            let mut mirror_cpu = 0.0;
            let mut err: Option<io::Error> = None;
            let t_seg = Instant::now();
            let score = std::thread::scope(|sc| {
                let h = sc.spawn(|| showcase::run_workload(w, cfg.secs, all, job.cancel));
                while !h.is_finished() {
                    let tf = Instant::now();
                    match bg {
                        None => {}
                        Some(Method::Card) => {
                            let c0 = thread_cpu();
                            c.poll_sleep = true;
                            let r = c.command(1).and_then(|_| c.sync(2, &mut cmirror));
                            c.poll_sleep = false;
                            mirror_cpu += thread_cpu() - c0;
                            if let Err(e) = r {
                                err = Some(e);
                                break;
                            }
                            frames += 1;
                        }
                        Some(_) => {
                            host.produce(k as usize, 1);
                            let mut heat = vec![0u32; CELLS];
                            let (_, cpu) = host.diff(cfg.mirror_threads, &mut heat);
                            mirror_cpu += cpu;
                            frames += 1;
                        }
                    }
                    let el = tf.elapsed();
                    if el < period {
                        std::thread::sleep(if bg.is_none() { Duration::from_millis(20) } else { period - el });
                    }
                }
                h.join().unwrap_or(0.0)
            });
            if let Some(e) = err {
                return Err(e);
            }
            let secs = t_seg.elapsed().as_secs_f64();
            let verified = match bg {
                None => None,
                Some(Method::Card) => {
                    job.progress(0.08 + 0.9 * seg_i / nseg, "verifying the card's copy (full 1 GB readback, about 8 s)");
                    let mut check = big();
                    c.sync(3, &mut check)?;
                    Some(scn2_host::diff_lines(&cmirror, &check).0 == 0)
                }
                Some(_) => Some(host.identical()),
            };
            let seg = FreeSeg { workload: w, background: bgname, score, frames, fps: frames as f64 / secs, cores_used: mirror_cpu / secs, verified };
            report.push_str(&format!(
                "{:40} background {:11} score {:9.1} {:8} | copy updates {:5} ({:5.2}/s), background CPU {:.2} cores, copy check {}\n",
                w.name(), bgname, score, w.unit(), frames, seg.fps, seg.cores_used,
                match verified { None => "-", Some(true) => "identical", Some(false) => "DIFFERENT" }
            ));
            job.send(Ev::FreeSeg(seg));
        }
    }
    let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("results"))).unwrap_or_else(|| "results".into());
    let _ = std::fs::create_dir_all(&dir);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let path = dir.join(format!("pc-free-{t}.txt"));
    let _ = std::fs::write(&path, &report);
    Ok(path.display().to_string())
}

fn changed_cells(heat: &[u32]) -> Vec<u32> {
    heat.iter().enumerate().filter(|(_, h)| **h > 0).map(|(i, _)| i as u32).collect()
}

/// Rounds of: the card's writer makes `spots` changes (64 lines = 4 KB each) in the card's 1 GB, then the card
/// delivers them to the PC's copy; the CPU's side makes the same number of changes in DDR5 and finds them by
/// comparing all 1 GB. Making the changes is not timed on either side; finding + delivering is.
/// At the end both copies are checked against the real data in full.
fn race(card: Option<&mut Card>, cfg: RaceCfg, job: &Job) -> io::Result<(bool, String)> {
    let c = card.ok_or_else(|| io::Error::other("card not available"))?;
    c.ready()?;
    c.adopt_ring()?;
    job.send(Ev::RaceState("getting ready: copying the card's 1 GB to the PC once (about 8 s)".into()));
    c.command(4)?;
    let mut cm = big();
    c.sync(3, &mut cm)?;
    c.producer(cfg.spots * 64, 64, 0, seed())?; // total lines: spots clumps of 64 lines (same as the CPU side)
    job.send(Ev::RaceState("getting ready: setting up 1 GB in your PC's own memory".into()));
    let mut host = HostWorld::new();
    for r in 1..=cfg.rounds {
        if job.cancelled() {
            break;
        }
        job.send(Ev::RaceState(format!("measuring round {r} of {}", cfg.rounds)));
        // card
        c.poll_sleep = false;
        c.command(1)?;
        c.heat = vec![0u32; CELLS];
        c.heat_div = GROUPS_PER_CELL;
        let t = Instant::now();
        let res = c.sync(2, &mut cm);
        let card_ms = t.elapsed().as_secs_f64() * 1e3;
        let heat = std::mem::take(&mut c.heat);
        let st = res?;
        // CPU on DDR5
        host.produce(cfg.spots as usize, 64);
        let mut heat2 = vec![0u32; CELLS];
        let t = Instant::now();
        host.diff(cfg.threads, &mut heat2);
        let cpu_ms = t.elapsed().as_secs_f64() * 1e3;
        job.send(Ev::Round(RaceRound {
            round: r,
            card_ms,
            card_from_ms: (st.first_s * 1e3).min(card_ms),
            card_cells: changed_cells(&heat),
            cpu_ms,
            cpu_cells: changed_cells(&heat2),
            threads: cfg.threads,
        }));
    }
    job.send(Ev::RaceState("checking both copies against the real data, all 1 GB each (about 8 s)".into()));
    let mut check = big();
    c.sync(3, &mut check)?;
    let (bad, _) = scn2_host::diff_lines(&cm, &check);
    drop(check);
    let cpu_ok = host.identical();
    let detail = format!(
        "card's copy: {} · CPU's copy: {}",
        if bad == 0 { "exact".to_string() } else { format!("{bad} pieces WRONG") },
        if cpu_ok { "exact" } else { "WRONG" }
    );
    Ok((bad == 0 && cpu_ok, detail))
}

pub fn run(rx: Receiver<Cmd>, tx: Sender<Ev>, cancel: Arc<AtomicBool>, ctx: eframe::egui::Context) {
    showcase::fine_timer();
    let mut card: Option<Card> = None;
    let mut live = true;
    let mut session: Option<Session> = None;
    let mut last_status = Instant::now() - Duration::from_secs(5);
    loop {
        let job = Job { tx: &tx, cancel: &cancel, ctx: &ctx };
        let cmd = if session.is_some() {
            match rx.try_recv() {
                Ok(c) => Some(c),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => return,
            }
        } else {
            match rx.recv_timeout(Duration::from_millis(700)) {
                Ok(c) => Some(c),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                Err(_) => return,
            }
        };
        let needs_card = matches!(cmd, Some(Cmd::Validate(_)) | Some(Cmd::FreeRun(_)) | Some(Cmd::MirrorStart(_)) | Some(Cmd::RaceRun(_)));
        if needs_card && card.is_none() {
            card = Card::open().ok();
        }
        match cmd {
            Some(Cmd::SetLive(on)) => {
                live = on;
                if !on && session.is_none() {
                    card = None; // release the handle so the command-line tools can open the card
                    job.send(Ev::Status(Status { error: "card released (live status off)".into(), ..Default::default() }));
                }
            }
            Some(Cmd::Validate(cfg)) => {
                session = None;
                cancel.store(false, Ordering::Relaxed);
                match card.as_mut() {
                    Some(c) => {
                        let (pass, report) = checks::validate(c, &cfg, &job);
                        job.send(Ev::Done { pass, report });
                    }
                    None => {
                        job.row("Card + driver", Verdict::Fail, "cannot open the card (is another tool using it?)");
                        job.send(Ev::Done { pass: false, report: String::new() });
                    }
                }
            }
            Some(Cmd::MirrorStart(cfg)) => {
                session = None;
                match session_start(card.as_mut(), cfg, &job) {
                    Ok(s) => session = Some(s),
                    Err(e) => job.send(Ev::MirrorState(format!("could not start: {e}"))),
                }
            }
            Some(Cmd::MirrorSet(cfg)) => {
                if let Some(s) = session.as_mut() {
                    if s.cfg.method == cfg.method {
                        s.cfg = cfg;
                    }
                }
            }
            Some(Cmd::MirrorStop) => {
                session = None;
                job.send(Ev::MirrorState("stopped".into()));
            }
            Some(Cmd::MirrorVerify) => {
                if let Some(s) = session.as_mut() {
                    match session_verify(card.as_mut(), s, &job) {
                        Ok((ok, detail)) => job.send(Ev::Verified { ok, detail }),
                        Err(e) => job.send(Ev::Verified { ok: false, detail: format!("verify failed: {e}") }),
                    }
                }
            }
            Some(Cmd::RaceRun(cfg)) => {
                session = None;
                cancel.store(false, Ordering::Relaxed);
                match race(card.as_mut(), cfg, &job) {
                    Ok((ok, detail)) => job.send(Ev::RaceDone { ok, detail }),
                    Err(e) => job.send(Ev::RaceDone { ok: false, detail: format!("stopped: {e}") }),
                }
            }
            Some(Cmd::FreeRun(cfg)) => {
                session = None;
                cancel.store(false, Ordering::Relaxed);
                match free_compare(card.as_mut(), &cfg, &job) {
                    Ok(path) => job.send(Ev::FreeDone(format!("done - report saved: {path}"))),
                    Err(e) => job.send(Ev::FreeDone(format!("stopped: {e}"))),
                }
            }
            None => {}
        }
        // one mirror frame per loop while a session runs
        if let Some(s) = session.as_mut() {
            let t0 = Instant::now();
            match session_frame(card.as_mut(), s) {
                Ok(f) => job.send(Ev::Mirror(f)),
                Err(e) => {
                    session = None;
                    job.send(Ev::MirrorState(format!("stopped on an error: {e}")));
                }
            }
            if let Some(s) = session.as_ref() {
                if s.cfg.fps_cap > 0.0 {
                    let p = Duration::from_secs_f64(1.0 / s.cfg.fps_cap as f64);
                    let el = t0.elapsed();
                    if el < p {
                        std::thread::sleep(p - el);
                    }
                }
            }
        }
        if !live || last_status.elapsed() < Duration::from_millis(700) {
            continue;
        }
        last_status = Instant::now();
        if card.is_none() {
            match Card::open() {
                Ok(c) => card = Some(c),
                Err(e) => {
                    job.send(Ev::Status(Status { error: e.to_string(), ..Default::default() }));
                    continue;
                }
            }
        }
        if let Some(c) = card.as_mut() {
            match read_status(c) {
                Ok(s) => job.send(Ev::Status(s)),
                Err(e) => {
                    card = None;
                    job.send(Ev::Status(Status { error: format!("status read failed: {e}"), ..Default::default() }));
                }
            }
        }
    }
}
