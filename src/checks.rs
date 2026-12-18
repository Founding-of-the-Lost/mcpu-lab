//! Validation suite: "is the card doing its job, exactly, and safely?" Every row is PASS/FAIL against an
//! independent check (full 1 GB readback compared on the host), not against the card's own claims.
use crate::syslog;
use crate::worker::{read_status, Ev, Job, Row, Verdict};
use scn2_host::{big, diff_lines, Card, LINES};
use std::fmt::Write as _;
use std::io;
use std::time::{Instant, SystemTime};

const CARD_HZ: f64 = 80e6; // SCN2 runs on the 80 MHz DDR3 controller clock

#[derive(Clone)]
pub struct Config {
    pub soak_frames: u32,
    pub permille: u32,
    pub heavy_permille: u32,
}

impl Config {
    pub fn quick() -> Self {
        Config { soak_frames: 100, permille: 10, heavy_permille: 500 }
    }
    pub fn full() -> Self {
        Config { soak_frames: 2000, permille: 10, heavy_permille: 500 }
    }
}

struct Rep<'a, 'b> {
    j: &'a Job<'b>,
    rows: Vec<Row>,
    ok: bool,
    timing: String,
}

impl Rep<'_, '_> {
    fn add(&mut self, name: &str, v: Verdict, detail: String) {
        if v == Verdict::Fail {
            self.ok = false;
        }
        self.j.row(name, v, detail.clone());
        self.rows.push(Row { name: name.into(), verdict: v, detail });
    }
    fn check(&mut self, name: &str, pass: bool, detail: String) -> bool {
        self.add(name, if pass { Verdict::Pass } else { Verdict::Fail }, detail);
        pass
    }
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f64 * p).round() as usize]
}

fn fresh_seed() -> u32 {
    let d = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    (d.subsec_nanos() ^ (d.as_secs() as u32).rotate_left(13) ^ 0x9e37_79b9) | 1
}

fn k_of(permille: u32) -> u32 {
    ((LINES as u64 * permille as u64) / 1000).max(1) as u32
}

pub fn validate(c: &mut Card, cfg: &Config, j: &Job) -> (bool, String) {
    let t_start = SystemTime::now();
    let mut r = Rep { j, rows: vec![], ok: true, timing: String::new() };
    let res = suite(c, cfg, &mut r, t_start);
    if let Err(e) = res {
        let msg = e.to_string();
        if msg == "cancelled" {
            r.add("Run", Verdict::Skipped, "cancelled by user - remaining checks not run".into());
            r.ok = false;
        } else {
            r.add("Run", Verdict::Fail, format!("stopped on an error: {msg}"));
        }
    }
    j.progress(1.0, if r.ok { "all checks passed" } else { "finished with failures" });
    let report = write_report(&r, cfg, t_start);
    (r.ok, report)
}

fn bail_if_cancelled(j: &Job) -> io::Result<()> {
    if j.cancelled() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }
    Ok(())
}

fn suite(c: &mut Card, cfg: &Config, r: &mut Rep, t_start: SystemTime) -> io::Result<()> {
    let j = r.j;
    // 1. card + driver + fence
    j.progress(0.01, "card and driver");
    let st = read_status(c)?;
    let fence_ok = st.ring_bus >> 32 == 0 && st.card_base as u64 == st.ring_bus && (1u32 << st.card_log2) == c.ring && st.armed;
    if !r.check(
        "Card, driver and DMA fence",
        fence_ok,
        format!(
            "driver ring {} KiB at bus {:#x}, armed {}; card fence base {:#x} size 2^{}{}",
            st.ring_kib, st.ring_bus, st.armed, st.card_base, st.card_log2,
            if st.swapped { "; byte-swapped PCIe image (handled)" } else { "" }
        ),
    ) {
        return Ok(());
    }
    if !r.check("DDR3 ready", c.ready().is_ok(), format!("SCN2 status {:#x}", c.s(0x04)?)) {
        return Ok(());
    }
    let (f0, v0, a0) = (c.r32(0x4fc)?, c.s(0x4c)? >> 16, c.s(0x30)?);
    c.adopt_ring()?;

    // 2. producer writes into DDR3 without any DMA
    j.progress(0.03, "producer write (no DMA)");
    let seed = fresh_seed();
    c.command(4)?;
    c.producer(1, 1, 0, seed)?;
    let w0 = c.s(0x20)?;
    c.command(1)?;
    let w = c.s(0x20)?.wrapping_sub(w0);
    let clk = c.s(0x2c)?;
    r.check("Card writes into its DDR3 (no DMA)", w == 1, format!("{w} line write(s), expected 1; took {:.1} us on the card", clk as f64 / CARD_HZ * 1e6));

    // 3. small exact deltas
    j.progress(0.05, "small deltas");
    let mut mirror = big();
    let mut small = String::new();
    let mut small_ok = true;
    for (i, k) in [1u32, 10, 100].into_iter().enumerate() {
        if i > 0 {
            c.producer(k, 1, 0, seed ^ k)?;
            c.command(1)?;
        }
        let s = c.sync(2, &mut mirror)?; // also checks END/ops and card-vs-ring line counts
        small_ok &= s.lines >= 1 && s.lines <= k as u64;
        let _ = write!(small, "{k} written -> {} sent ({} B); ", s.lines, s.bytes);
    }
    r.check("Small updates arrive (1 / 10 / 100 lines)", small_ok, small);
    bail_if_cancelled(j)?;

    // 4. completeness + no extras, against an independent before/after readback
    j.progress(0.08, "full readback (before)");
    let k1 = k_of(cfg.permille);
    let mut prev = big();
    c.command(4)?; // clear tracking: from here on the mirror must follow the card exactly
    c.sync(3, &mut prev)?;
    bail_if_cancelled(j)?;
    let seed2 = fresh_seed();
    c.producer(k1, 1, 0, seed2)?;
    let w0 = c.s(0x20)?;
    c.command(1)?;
    let written = c.s(0x20)?.wrapping_sub(w0);
    mirror.copy_from_slice(&prev);
    let d = c.sync(2, &mut mirror)?;
    j.progress(0.16, "full readback (after)");
    let mut check = big();
    c.sync(3, &mut check)?;
    let (changed, _) = diff_lines(&prev, &check);
    let (missing, first_missing) = diff_lines(&mirror, &check);
    drop(prev);
    let extra = d.lines.saturating_sub(changed);
    let complete = missing == 0;
    let tight = d.lines >= changed && extra <= changed / 100 + 16;
    r.check(
        "Catches every change",
        complete,
        format!(
            "{} of {} changed lines reached the PC{}",
            changed - missing.min(changed),
            changed,
            first_missing.map(|l| format!("; first missing line {l}")).unwrap_or_default()
        ),
    );
    r.check(
        "Sends only changes",
        tight,
        format!(
            "{} lines written by the card, {} really changed, {} sent ({} extra = rewritten with equal data); {:.2} MB sent for {:.2} MB of changes ({:.2}x)",
            written, changed, d.lines, extra, d.bytes as f64 / 1e6, changed as f64 * 64.0 / 1e6,
            d.bytes as f64 / (changed as f64 * 64.0).max(1.0)
        ),
    );
    bail_if_cancelled(j)?;

    // 5. soak: many frames, then one independent comparison; collect timing
    let n = cfg.soak_frames;
    c.producer(k1, 1, 0, fresh_seed())?;
    let (mut wall, mut frame_card, mut frame_host, mut sync_card, mut first, mut data) = (vec![], vec![], vec![], vec![], vec![], vec![]);
    let mut lines_total = 0u64;
    let t_soak = Instant::now();
    for f in 0..n {
        if f % 10 == 0 {
            bail_if_cancelled(j)?;
            j.progress(0.24 + 0.5 * f as f32 / n as f32, format!("long run: frame {f} of {n}"));
        }
        let t0 = Instant::now();
        c.command(1)?;
        let th = t0.elapsed().as_secs_f64();
        frame_card.push(c.s(0x2c)? as f64 / CARD_HZ);
        frame_host.push(th);
        let s = c.sync(2, &mut mirror)?;
        sync_card.push(c.s(0x2c)? as f64 / CARD_HZ);
        first.push(s.first_s);
        data.push(s.data_s);
        wall.push(t0.elapsed().as_secs_f64());
        lines_total += s.lines;
    }
    let soak_s = t_soak.elapsed().as_secs_f64();
    j.send(Ev::Frames(wall.iter().map(|x| x * 1e3).collect()));
    j.progress(0.76, "full readback (after long run)");
    c.sync(3, &mut check)?;
    let (bad, first_bad) = diff_lines(&mirror, &check);
    r.check(
        "Long run stays exact",
        bad == 0,
        format!(
            "{n} frames at {:.1} % ({lines_total} changed lines) in {soak_s:.1} s, then full 1 GB comparison: {}",
            cfg.permille as f64 / 10.0,
            if bad == 0 { "identical".to_string() } else { format!("{bad} lines differ (first {first_bad:?})") }
        ),
    );
    let (wm, w99, wmax) = (pct(&mut wall.clone(), 0.5), pct(&mut wall.clone(), 0.99), pct(&mut wall.clone(), 1.0));
    let (fc, fh) = (pct(&mut frame_card, 0.5), pct(&mut frame_host, 0.5));
    let (sc, fi, da) = (pct(&mut sync_card, 0.5), pct(&mut first, 0.5), pct(&mut data, 0.5));
    let breakdown = format!(
        "per frame (median of {n}): total {:.1} ms (p99 {:.1}, max {:.1})\n\
         - card writes the changes into DDR3: {:.2} ms on the card clock (host sees it done after {:.2} ms)\n\
         - sync: first changed data reaches the PC after {:.3} ms; all data in after {:.1} ms\n\
         - card-side sync time {:.1} ms (includes waiting for the PC to free ring space)\n\
         - PC-side extra after the card finished: {:.2} ms",
        wm * 1e3, w99 * 1e3, wmax * 1e3, fc * 1e3, fh * 1e3, fi * 1e3, da * 1e3, sc * 1e3, (da - sc).max(0.0) * 1e3
    );
    r.add("Where the time goes", Verdict::Info, breakdown.clone());
    r.timing = breakdown;

    // 6. heavy load: half the memory changes, the 4 MB ring wraps ~100x (back-pressure)
    bail_if_cancelled(j)?;
    j.progress(0.80, "heavy load (50 % changed)");
    let kh = k_of(cfg.heavy_permille);
    c.producer(kh, 1, 0, fresh_seed())?;
    c.command(1)?;
    let t0 = Instant::now();
    let dh = c.sync(2, &mut mirror)?;
    let th = t0.elapsed().as_secs_f64();
    c.sync(3, &mut check)?;
    let (bad, _) = diff_lines(&mirror, &check);
    r.check(
        "Heavy load stays exact",
        bad == 0,
        format!(
            "{:.0} % changed: {} lines, {:.0} MB through a {} KiB ring ({:.0} wraps) in {th:.2} s; full comparison: {}",
            cfg.heavy_permille as f64 / 10.0, dh.lines, dh.bytes as f64 / 1e6, c.ring >> 10, dh.bytes as f64 / c.ring as f64,
            if bad == 0 { "identical".into() } else { format!("{bad} lines differ") }
        ),
    );

    // 7. negative controls: prove the comparison can fail
    j.progress(0.90, "negative controls");
    let line = (fresh_seed() as usize) % LINES;
    mirror[line * 64 + 7] ^= 0x5a;
    let (n1, at) = diff_lines(&mirror, &check);
    mirror[line * 64 + 7] ^= 0x5a;
    r.check("Checker catches a corrupted byte", n1 == 1 && at == Some(line), format!("flipped one byte in line {line}: checker reports {n1} line(s) at {at:?}"));
    c.producer(k1, 1, 0, fresh_seed())?;
    c.command(1)?; // a frame the PC has not synced yet
    c.sync(3, &mut check)?; // FULL leaves the card's tracking untouched
    let (behind, _) = diff_lines(&mirror, &check);
    c.sync(2, &mut mirror)?;
    let (after, _) = diff_lines(&mirror, &check);
    r.check(
        "Checker catches a missed update, sync recovers",
        behind > 0 && after == 0,
        format!("unsynced frame: checker sees {behind} lines behind; after one sync: {after} differ"),
    );

    // 8. safety
    j.progress(0.96, "safety counters and system log");
    let (f1, v1, a1) = (c.r32(0x4fc)?, c.s(0x4c)? >> 16, c.s(0x30)?);
    r.check(
        "DMA safety fence never tripped",
        f1 & 0xffff == f0 & 0xffff && (f1 >> 16 & 0xff) == (f0 >> 16 & 0xff) && f1 >> 30 & 1 == 0 && v1 == v0,
        format!(
            "refused bursts {} -> {}, watchdog {} -> {}, ring violations {v0} -> {v1}, bridge dead {}",
            f0 & 0xffff, f1 & 0xffff, f0 >> 16 & 0xff, f1 >> 16 & 0xff, f1 >> 30 & 1
        ),
    );
    r.check("No card anomalies", a1 == a0, format!("anomaly counter {a0} -> {a1}"));
    let lg = syslog::since(t_start);
    match lg.error {
        Some(e) => r.add("Windows system log", Verdict::Skipped, format!("could not read the log: {e}")),
        None => {
            let mut d = format!("{} card-related error/warning event(s) since the run started", lg.relevant.len());
            for l in lg.relevant.iter().take(5) {
                let _ = write!(d, "\n  {l}");
            }
            if !lg.other.is_empty() {
                let _ = write!(d, "\n  ({} unrelated event(s), e.g. {})", lg.other.len(), lg.other[0]);
            }
            r.check("Windows system log clean", lg.relevant.is_empty(), d);
        }
    }
    Ok(())
}

fn utc(t: SystemTime) -> (String, String) {
    let s = t.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let (days, rem) = (s.div_euclid(86400), s.rem_euclid(86400));
    // civil-from-days (H. Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    let (hh, mm, ss) = (rem / 3600, rem / 60 % 60, rem % 60);
    (format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02} UTC"), format!("{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}"))
}

fn write_report(r: &Rep, cfg: &Config, t: SystemTime) -> String {
    let (when, tag) = utc(t);
    let mut s = format!(
        "MCPU Lab validation report\nstarted {when}\nconfig: {} soak frames at {:.1} %, heavy {:.0} %\nresult: {}\n\n",
        cfg.soak_frames, cfg.permille as f64 / 10.0, cfg.heavy_permille as f64 / 10.0, if r.ok { "PASS" } else { "FAIL" }
    );
    for row in &r.rows {
        let v = match row.verdict {
            Verdict::Pass => "PASS",
            Verdict::Fail => "FAIL",
            Verdict::Info => "INFO",
            Verdict::Skipped => "SKIP",
        };
        let _ = writeln!(s, "[{v}] {}\n       {}", row.name, row.detail.replace('\n', "\n       "));
    }
    let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("results"))).unwrap_or_else(|| "results".into());
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(format!("validate-{tag}.txt"));
    match std::fs::write(&path, &s) {
        Ok(()) => path.display().to_string(),
        Err(e) => format!("(report not saved: {e})"),
    }
}
