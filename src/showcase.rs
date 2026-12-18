//! Host-side pieces of the showcases: the same 1 GB "keep a copy up to date" job done entirely in host RAM (DDR5),
//! thread CPU accounting, and the benchmark workloads used by "Keeps your PC free".
use scn2_host::LINES;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub const CELLS_W: usize = 512;
pub const CELLS_H: usize = 496;
pub const CELLS: usize = CELLS_W * CELLS_H; // 253,952 cells
pub const LINES_PER_CELL: usize = LINES / CELLS; // 64 lines = 4 KiB = 2 card groups
pub const GROUPS_PER_CELL: u32 = (LINES_PER_CELL / 32) as u32;

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentThread() -> *mut c_void;
    fn GetThreadTimes(t: *mut c_void, c: *mut u64, e: *mut u64, k: *mut u64, u: *mut u64) -> i32;
}
#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(ms: u32) -> u32;
}

/// 1 ms timer resolution so sleep-based waiting wakes up promptly.
pub fn fine_timer() {
    // SAFETY: plain Win32 call.
    unsafe { timeBeginPeriod(1) };
}

/// CPU seconds (user + kernel) used by the calling thread so far.
pub fn thread_cpu() -> f64 {
    let (mut c, mut e, mut k, mut u) = (0u64, 0u64, 0u64, 0u64);
    // SAFETY: pseudo-handle of the current thread, four valid out-pointers.
    unsafe { GetThreadTimes(GetCurrentThread(), &mut c, &mut e, &mut k, &mut u) };
    (k + u) as f64 * 1e-7
}

fn xs(s: &mut u64) -> u64 {
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    *s
}

/// 1 GB of data in host RAM plus the copy kept up to date by diffing (the CPU's way of doing the card's job).
pub struct HostWorld {
    pub cur: Vec<u8>,
    pub mirror: Vec<u8>,
    seed: u64,
}

impl HostWorld {
    pub fn new() -> Self {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64 ^ Instant::now().elapsed().as_nanos() as u64;
        let mut cur = vec![0u8; LINES * 64];
        for w in cur.chunks_exact_mut(8) {
            w.copy_from_slice(&xs(&mut seed).to_le_bytes());
        }
        let mirror = cur.clone();
        HostWorld { cur, mirror, seed }
    }
    /// The "producer": k random start lines, `run` consecutive lines each, fresh random data (same as the card's).
    pub fn produce(&mut self, k: usize, run: usize) {
        for _ in 0..k {
            let l0 = (xs(&mut self.seed) % LINES as u64) as usize;
            for l in l0..(l0 + run).min(LINES) {
                for w in self.cur[l * 64..(l + 1) * 64].chunks_exact_mut(8) {
                    w.copy_from_slice(&xs(&mut self.seed).to_le_bytes());
                }
            }
        }
    }
    /// Find changed lines, copy them into the mirror, fill the heat map.
    pub fn diff(&mut self, threads: usize, heat: &mut [u32]) -> (u64, f64) {
        diff_into(&self.cur, &mut self.mirror, threads, heat)
    }
    pub fn identical(&self) -> bool {
        self.cur == self.mirror
    }
}

/// Compare `cur` against `mirror` line by line on `threads` threads, copy changed lines into the mirror and count
/// them per heat cell. Returns (changed lines, CPU seconds summed over the worker threads).
pub fn diff_into(cur: &[u8], mirror: &mut [u8], threads: usize, heat: &mut [u32]) -> (u64, f64) {
    let cells_per = CELLS.div_ceil(threads.max(1));
    let per = cells_per * LINES_PER_CELL * 64;
    std::thread::scope(|sc| {
        let hs: Vec<_> = cur
            .chunks(per)
            .zip(mirror.chunks_mut(per))
            .zip(heat.chunks_mut(cells_per))
            .map(|((c, m), h)| {
                sc.spawn(move || {
                    let c0 = thread_cpu();
                    let mut n = 0u64;
                    for (i, (cl, ml)) in c.chunks_exact(64).zip(m.chunks_exact_mut(64)).enumerate() {
                        if cl != ml {
                            ml.copy_from_slice(cl);
                            n += 1;
                            h[i / LINES_PER_CELL] += 1;
                        }
                    }
                    (n, thread_cpu() - c0)
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).fold((0, 0.0), |a, b| (a.0 + b.0, a.1 + b.1))
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Workload {
    Compute,
    Memory,
}

impl Workload {
    pub fn name(self) -> &'static str {
        match self {
            Workload::Compute => "Compute (integer math, all cores)",
            Workload::Memory => "Memory (streaming copies, all cores)",
        }
    }
    pub fn unit(self) -> &'static str {
        match self {
            Workload::Compute => "M ops/s",
            Workload::Memory => "GB/s",
        }
    }
}

/// Run a workload on `threads` threads for `secs`; returns its score. `stop` ends it early.
pub fn run_workload(w: Workload, secs: f64, threads: usize, stop: &AtomicBool) -> f64 {
    let done = AtomicBool::new(false);
    let total = AtomicU64::new(0);
    let t0 = Instant::now();
    std::thread::scope(|sc| {
        for t in 0..threads {
            let (done, total) = (&done, &total);
            sc.spawn(move || match w {
                Workload::Compute => {
                    let mut s = 0x1234_5678_9abc_def1u64 ^ t as u64;
                    let mut acc = 0u64;
                    let mut n = 0u64;
                    while !done.load(Ordering::Relaxed) {
                        for _ in 0..100_000 {
                            acc = acc.wrapping_mul(6364136223846793005).wrapping_add(xs(&mut s));
                        }
                        n += 100_000;
                    }
                    std::hint::black_box(acc);
                    total.fetch_add(n, Ordering::Relaxed);
                }
                Workload::Memory => {
                    let src = vec![t as u8; 32 << 20];
                    let mut dst = vec![0u8; 32 << 20];
                    let mut n = 0u64;
                    while !done.load(Ordering::Relaxed) {
                        dst.copy_from_slice(&src);
                        std::hint::black_box(&dst);
                        n += (32 << 20) as u64;
                    }
                    total.fetch_add(n, Ordering::Relaxed);
                }
            });
        }
        while t0.elapsed().as_secs_f64() < secs && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(20));
        }
        done.store(true, Ordering::Relaxed);
    });
    let el = t0.elapsed().as_secs_f64();
    let n = total.load(Ordering::Relaxed) as f64;
    match w {
        Workload::Compute => n / el / 1e6,
        Workload::Memory => n * 2.0 / el / 1e9, // read + write
    }
}
