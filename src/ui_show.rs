//! UI for the showcases "Change mirror" and "Keeps your PC free".
use crate::showcase::{Workload, CELLS, CELLS_H, CELLS_W};
use crate::worker::{Cmd, FreeCfg, FreeSeg, Method, MirrorCfg, MirrorFrame};
use eframe::egui::{self, Color32, ColorImage, RichText, TextureHandle, TextureOptions};
use egui_plot::{Bar, BarChart, Legend, Plot};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

const GREEN: Color32 = Color32::from_rgb(60, 170, 90);
const RED: Color32 = Color32::from_rgb(210, 70, 60);
const GREY: Color32 = Color32::from_rgb(140, 140, 140);
const C_CARD: Color32 = Color32::from_rgb(70, 190, 120);
const C_DDR5: Color32 = Color32::from_rgb(90, 140, 210);
const C_PCIE: Color32 = Color32::from_rgb(200, 120, 70);
const C_NONE: Color32 = Color32::from_rgb(150, 150, 150);

fn mcolor(m: Method) -> Color32 {
    match m {
        Method::Card => C_CARD,
        Method::Ddr5 => C_DDR5,
        Method::PcieCopy => C_PCIE,
    }
}

fn median(v: &[f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    s[s.len() / 2]
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    method: u8,
    rate_milli: u32, // rate in 1/1000 %
    run: u32,
    threads: usize,
    sleep: bool,
}

pub struct ShowState {
    // mirror
    cfg: MirrorCfg,
    running: bool,
    state: String,
    verified: Option<(bool, String)>,
    recent: VecDeque<(f64, f64, u64, u64)>,
    frames: u64,
    disp: Vec<f32>,
    tex: Option<TextureHandle>,
    dirty: bool,
    table: BTreeMap<Key, (Vec<f64>, Vec<f64>, Vec<f64>)>,
    confirm_mirror: bool,
    // free
    fcfg: FreeCfg,
    fw_compute: bool,
    fw_memory: bool,
    fsegs: Vec<FreeSeg>,
    frunning: bool,
    fstatus: String,
    confirm_free: bool,
    all_threads: usize,
}

impl ShowState {
    pub fn new() -> Self {
        let all = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        ShowState {
            cfg: MirrorCfg { method: Method::Card, rate_pct: 1.0, run: 1, fps_cap: 0.0, sleep_wait: true, threads: all },
            running: false,
            state: "stopped".into(),
            verified: None,
            recent: VecDeque::new(),
            frames: 0,
            disp: vec![0.0; CELLS],
            tex: None,
            dirty: true,
            table: BTreeMap::new(),
            confirm_mirror: false,
            fcfg: FreeCfg { secs: 10.0, fps: 4.0, rate_pct: 1.0, workloads: vec![], mirror_threads: all },
            fw_compute: true,
            fw_memory: true,
            fsegs: vec![],
            frunning: false,
            fstatus: String::new(),
            confirm_free: false,
            all_threads: all,
        }
    }

    pub fn busy(&self) -> bool {
        self.running || self.frunning
    }
    pub fn mirror_running(&self) -> bool {
        self.running
    }
    pub fn free_running(&self) -> bool {
        self.frunning
    }

    pub fn on_state(&mut self, s: String) {
        if s.starts_with("stopped") || s.starts_with("could not") {
            self.running = false;
        }
        self.state = s;
    }
    pub fn on_verified(&mut self, ok: bool, d: String) {
        self.verified = Some((ok, d));
    }
    pub fn on_free_seg(&mut self, s: FreeSeg) {
        self.fsegs.push(s);
    }
    pub fn on_free_done(&mut self, s: String) {
        self.frunning = false;
        self.fstatus = s;
    }
    pub fn on_frame(&mut self, f: MirrorFrame) {
        for v in self.disp.iter_mut() {
            *v *= 0.82;
        }
        for (d, &h) in self.disp.iter_mut().zip(f.heat.iter()) {
            if h > 0 {
                *d = 1.0;
            }
        }
        self.dirty = true;
        self.frames = f.frame;
        self.recent.push_back((f.ms, f.cpu_ms, f.lines, f.bytes));
        while self.recent.len() > 60 {
            self.recent.pop_front();
        }
        let key = Key {
            method: f.method as u8,
            rate_milli: (f.rate_pct * 1000.0).round() as u32,
            run: f.run,
            threads: if f.method == Method::Card { 0 } else { f.threads },
            sleep: f.method != Method::Ddr5 && f.sleep_wait,
        };
        let e = self.table.entry(key).or_default();
        if e.0.len() < 500 {
            e.0.push(f.ms);
            e.1.push(f.cpu_ms);
            e.2.push(f.lines as f64);
        }
    }

    fn texture(&mut self, ctx: &egui::Context) -> &TextureHandle {
        if self.dirty || self.tex.is_none() {
            let mut img = ColorImage::new([CELLS_W, CELLS_H], Color32::BLACK);
            for (p, &v) in img.pixels.iter_mut().zip(self.disp.iter()) {
                *p = if v < 0.02 {
                    Color32::from_rgb(18, 20, 26)
                } else {
                    // dark blue -> cyan -> yellow as the change gets fresher
                    let t = v.clamp(0.0, 1.0);
                    let r = (40.0 + 215.0 * (t * t)) as u8;
                    let g = (60.0 + 160.0 * t) as u8;
                    let b = (120.0 + 80.0 * (1.0 - t)) as u8;
                    Color32::from_rgb(r, g, b)
                };
            }
            match &mut self.tex {
                Some(t) => t.set(img, TextureOptions::NEAREST),
                None => self.tex = Some(ctx.load_texture("heat", img, TextureOptions::NEAREST)),
            }
            self.dirty = false;
        }
        self.tex.as_ref().unwrap()
    }

    pub fn mirror_tab(&mut self, ui: &mut egui::Ui, tx: &Sender<Cmd>, other_busy: bool) {
        ui.heading("Change mirror");
        section(ui, "What this shows", |ui| {
            ui.label("There is 1 GB of data that keeps changing. Your PC keeps its own copy, and that copy must match exactly after every update.");
            ui.label("The hard part is FINDING what changed in a whole gigabyte. You choose who does the finding, then compare speed and PC cost.");
        });
        let before = (self.cfg.rate_pct, self.cfg.run, self.cfg.threads, self.cfg.sleep_wait, self.cfg.fps_cap);
        ui.columns(2, |cols| {
            // ---------------- left: steps ----------------
            let ui = &mut cols[0];
            section(ui, "Step 1 - Who finds the changes?", |ui| {
                ui.add_enabled_ui(!self.running, |ui| {
                    for (m, what) in [
                        (Method::Card, "The data lives on the card. The card notes every write as it happens and sends only the changed pieces over the cable."),
                        (Method::Ddr5, "The data lives in your PC's own RAM. The CPU compares all 1 GB against its copy. Fair head-to-head: no cable involved."),
                        (Method::PcieCopy, "The data lives on the card, but the PC copies the whole 1 GB over the cable every time and compares it itself. Shows why the card exists."),
                    ] {
                        let sel = self.cfg.method == m;
                        if ui.selectable_label(sel, RichText::new(format!("{}  {}", if sel { "▶" } else { "  " }, m.name())).color(mcolor(m)).strong()).clicked() {
                            self.cfg.method = m;
                        }
                        ui.label(RichText::new(what).small().color(GREY));
                        ui.add_space(4.0);
                    }
                    if self.running {
                        ui.label(RichText::new("Stop to switch method.").small().color(GREY));
                    }
                });
            });
            section(ui, "Step 2 - Settings (can change while running)", |ui| {
                egui::Grid::new("mcfg").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                    ui.label("How much changes per update").on_hover_text("1 % of 1 GB is about 10 MB");
                    ui.add(egui::Slider::new(&mut self.cfg.rate_pct, 0.01..=50.0).logarithmic(true).suffix(" %"));
                    ui.end_row();
                    ui.label("Changes come in clumps of").on_hover_text("1 = scattered single 64-byte pieces; higher = runs of neighbouring pieces, like real files changing in chunks");
                    ui.add(egui::Slider::new(&mut self.cfg.run, 1..=256).logarithmic(true).suffix(" lines"));
                    ui.end_row();
                    if self.cfg.method != Method::Card {
                        ui.label("CPU threads used to compare");
                        ui.add(egui::Slider::new(&mut self.cfg.threads, 1..=self.all_threads));
                        ui.end_row();
                    }
                    if self.cfg.method.uses_card() {
                        ui.label("While the card works, the PC").on_hover_text("sleeping costs almost no CPU; spinning reacts a little faster but keeps one core busy");
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut self.cfg.sleep_wait, true, "sleeps");
                            ui.radio_value(&mut self.cfg.sleep_wait, false, "spins");
                        });
                        ui.end_row();
                    }
                    ui.label("Max updates per second");
                    ui.add(egui::Slider::new(&mut self.cfg.fps_cap, 0.0..=30.0).custom_formatter(|v, _| if v == 0.0 { "no limit".into() } else { format!("{v:.0}") }));
                    ui.end_row();
                });
            });
            section(ui, "Step 3 - Run and check", |ui| {
                ui.horizontal(|ui| {
                    if !self.running {
                        if ui.add_enabled(!other_busy, egui::Button::new(RichText::new("▶ Start").strong().size(16.0))).clicked() {
                            if self.cfg.method.uses_card() {
                                self.confirm_mirror = true;
                            } else {
                                self.start(tx);
                            }
                        }
                    } else {
                        if ui.button(RichText::new("■ Stop").size(16.0)).clicked() {
                            let _ = tx.send(Cmd::MirrorStop);
                        }
                        if ui.button(RichText::new("✔ Verify the copy now").size(16.0)).on_hover_text("compares the PC's copy with the real data, all 1 GB").clicked() {
                            let _ = tx.send(Cmd::MirrorVerify);
                        }
                    }
                });
                ui.label(RichText::new(format!("Status: {}", self.state)).color(GREY));
                match &self.verified {
                    Some((ok, d)) => {
                        ui.label(RichText::new(if *ok { "✔ COPY VERIFIED IDENTICAL" } else { "✘ COPY CHECK FAILED" }).color(if *ok { GREEN } else { RED }).strong().size(16.0));
                        ui.label(RichText::new(d).small().color(GREY));
                    }
                    None => {
                        ui.label(RichText::new("Not verified yet - press Verify while it runs.").color(GREY));
                    }
                }
            });
            // ---------------- right: live results ----------------
            let ui = &mut cols[1];
            section(ui, &format!("Live - {}", self.cfg.method.short()), |ui| {
                if self.recent.is_empty() {
                    ui.label(RichText::new("Press Start to see live numbers.").color(GREY));
                } else {
                    let ms: Vec<f64> = self.recent.iter().map(|r| r.0).collect();
                    let cpu: Vec<f64> = self.recent.iter().map(|r| r.1).collect();
                    let (mm, mc) = (median(&ms), median(&cpu));
                    let (lines, bytes) = self.recent.back().map(|r| (r.2, r.3)).unwrap();
                    egui::Grid::new("live").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                        tile(ui, &format!("{mm:.1} ms"), "time for one update (typical)");
                        tile(ui, &format!("{:.1}", 1000.0 / mm.max(0.001)), "updates per second");
                        ui.end_row();
                        tile(ui, &format!("{mc:.1} ms"), "your PC's CPU time per update");
                        tile(ui, &format!("{:.1} MB", lines as f64 * 64.0 / 1e6), "data that changed (last update)");
                        ui.end_row();
                        tile(ui, &self.frames.to_string(), "updates done");
                        if bytes > 0 {
                            tile(ui, &format!("{:.1} MB", bytes as f64 / 1e6), "sent over the cable (last update)");
                        } else {
                            tile(ui, "0 MB", "sent over the cable (none needed)");
                        }
                        ui.end_row();
                    });
                }
            });
            section(ui, "Map of the 1 GB", |ui| {
                ui.label(RichText::new("Each dot is a 4 KB patch. Bright = just changed, fading = changed a moment ago, dark = unchanged.").small().color(GREY));
                let ctx = ui.ctx().clone();
                let tex = self.texture(&ctx).clone();
                let w = ui.available_width();
                ui.image((tex.id(), egui::vec2(w, w * CELLS_H as f32 / CELLS_W as f32)));
            });
        });
        if self.running && before != (self.cfg.rate_pct, self.cfg.run, self.cfg.threads, self.cfg.sleep_wait, self.cfg.fps_cap) {
            let _ = tx.send(Cmd::MirrorSet(self.cfg));
        }
        // ---------------- comparison ----------------
        section(ui, &format!("Compare - at {:.2} % changed, clumps of {}", self.cfg.rate_pct, self.cfg.run), |ui| {
            let cur = ((self.cfg.rate_pct * 1000.0).round() as u32, self.cfg.run);
            let mut best: Vec<(Method, f64, f64, usize, String)> = vec![];
            for m in [Method::Card, Method::Ddr5, Method::PcieCopy] {
                let pick = self
                    .table
                    .iter()
                    .filter(|(k, _)| k.method == m as u8 && (k.rate_milli, k.run) == cur)
                    .max_by_key(|(k, v)| (if m == Method::Card || k.threads == self.cfg.threads { 1 } else { 0 }, v.0.len()));
                if let Some((k, v)) = pick {
                    let how = match m {
                        Method::Card => if k.sleep { "PC sleeps".into() } else { "PC spins".into() },
                        _ => format!("{} threads", k.threads),
                    };
                    best.push((m, median(&v.0), median(&v.1), v.0.len(), how));
                }
            }
            if best.is_empty() {
                ui.label(RichText::new("Run at least one method at these settings; then run another to compare them here.").color(GREY));
                return;
            }
            let tmax = best.iter().map(|b| b.1).fold(0.0, f64::max);
            let cmax = best.iter().map(|b| b.2).fold(0.0, f64::max);
            ui.columns(2, |c| {
                c[0].label(RichText::new("Time per update (shorter is better)").strong());
                for b in &best {
                    hbar(&mut c[0], b.0.short(), b.1, tmax, mcolor(b.0), &format!("{:.1} ms  ({}, {} updates)", b.1, b.4, b.3));
                }
                c[1].label(RichText::new("PC CPU time per update (shorter is better)").strong());
                for b in &best {
                    hbar(&mut c[1], b.0.short(), b.2, cmax, mcolor(b.0), &format!("{:.1} ms", b.2));
                }
            });
            // plain-language verdict: card vs each other method
            if let Some(card) = best.iter().find(|b| b.0 == Method::Card) {
                for o in best.iter().filter(|b| b.0 != Method::Card) {
                    let t = if card.1 <= o.1 { format!("the card is {:.1}x faster", o.1 / card.1.max(1e-9)) } else { format!("{} is {:.1}x faster", o.0.short(), card.1 / o.1.max(1e-9)) };
                    let c = if card.2 <= o.2 { format!("the card uses {:.1}x less PC CPU", o.2 / card.2.max(1e-9)) } else { format!("{} uses {:.1}x less PC CPU", o.0.short(), card.2 / o.2.max(1e-9)) };
                    ui.label(RichText::new(format!("Card vs {}: {t}, and {c}.", o.0.short())).strong());
                }
            } else {
                ui.label(RichText::new("Run the Card at these settings too to get a verdict.").color(GREY));
            }
            ui.add_space(4.0);
            egui::CollapsingHeader::new("All measurements this session").show(ui, |ui| {
                egui::Grid::new("mtab").striped(true).num_columns(7).spacing([16.0, 4.0]).show(ui, |ui| {
                    for h in ["Who finds the changes", "Changed", "Clumps", "Threads / wait", "ms per update", "PC CPU ms", "updates"] {
                        ui.label(RichText::new(h).strong());
                    }
                    ui.end_row();
                    for (k, v) in &self.table {
                        let m = [Method::Card, Method::Ddr5, Method::PcieCopy][k.method as usize];
                        ui.label(RichText::new(m.short()).color(mcolor(m)));
                        ui.label(format!("{:.2} %", k.rate_milli as f64 / 1000.0));
                        ui.label(k.run.to_string());
                        ui.label(match m {
                            Method::Card => if k.sleep { "sleep".into() } else { "spin".into() },
                            Method::Ddr5 => format!("{} thr", k.threads),
                            Method::PcieCopy => format!("{} thr, {}", k.threads, if k.sleep { "sleep" } else { "spin" }),
                        });
                        ui.label(format!("{:.1}", median(&v.0)));
                        ui.label(format!("{:.1}", median(&v.1)));
                        ui.label(v.0.len().to_string());
                        ui.end_row();
                    }
                });
            });
        });
        if self.confirm_mirror {
            egui::Window::new("Start the card mirror?").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ui.ctx(), |ui| {
                ui.label("The card will write into PC memory (DMA) continuously, inside the driver's fenced buffer.");
                ui.label("Save your work first. Uses about 1-2 GB of RAM.");
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Start").strong()).clicked() {
                        self.confirm_mirror = false;
                        self.start(tx);
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm_mirror = false;
                    }
                });
            });
        }
    }

    fn start(&mut self, tx: &Sender<Cmd>) {
        self.running = true;
        self.verified = None;
        self.recent.clear();
        self.disp.iter_mut().for_each(|v| *v = 0.0);
        self.dirty = true;
        self.state = "starting".into();
        let _ = tx.send(Cmd::MirrorStart(self.cfg));
    }

    pub fn free_tab(&mut self, ui: &mut egui::Ui, tx: &Sender<Cmd>, cancel: &Arc<AtomicBool>, other_busy: bool) {
        ui.heading("Keeps your PC free");
        ui.label("A benchmark runs on all cores while a 1 GB copy is kept up to date in the background, at the same update rate either way.");
        ui.label("Lower background cost = more of your PC left for the benchmark. Each copy is checked exact after its run.");
        ui.add_space(4.0);
        ui.add_enabled_ui(!self.frunning, |ui| {
            egui::Grid::new("fcfg").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                ui.label("Benchmarks");
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.fw_compute, Workload::Compute.name());
                    ui.checkbox(&mut self.fw_memory, Workload::Memory.name());
                });
                ui.end_row();
                ui.label("Seconds per run");
                ui.add(egui::Slider::new(&mut self.fcfg.secs, 5.0..=30.0));
                ui.end_row();
                ui.label("Background updates per second");
                ui.add(egui::Slider::new(&mut self.fcfg.fps, 1.0..=8.0));
                ui.end_row();
                ui.label("Changed per update");
                ui.add(egui::Slider::new(&mut self.fcfg.rate_pct, 0.1..=10.0).logarithmic(true).suffix(" %"));
                ui.end_row();
                ui.label("CPU threads for the CPU's diff");
                ui.add(egui::Slider::new(&mut self.fcfg.mirror_threads, 1..=self.all_threads));
                ui.end_row();
            });
        });
        ui.horizontal(|ui| {
            if !self.frunning {
                let any = self.fw_compute || self.fw_memory;
                if ui.add_enabled(any && !other_busy, egui::Button::new(RichText::new("Run comparison").strong())).clicked() {
                    self.confirm_free = true;
                }
            } else if ui.button("Cancel").clicked() {
                cancel.store(true, Ordering::Relaxed);
            }
            ui.label(RichText::new(&self.fstatus).color(GREY));
        });
        if !self.fsegs.is_empty() {
            ui.add_space(6.0);
            egui::Grid::new("ftab").striped(true).num_columns(7).spacing([16.0, 4.0]).show(ui, |ui| {
                for h in ["Benchmark", "Background job", "Score", "vs nothing", "Copy updates/s", "Background CPU", "Copy check"] {
                    ui.label(RichText::new(h).strong());
                }
                ui.end_row();
                for s in &self.fsegs {
                    let base = self.fsegs.iter().find(|b| b.workload == s.workload && b.background == "Nothing").map(|b| b.score).unwrap_or(s.score);
                    ui.label(s.workload.name());
                    ui.label(s.background);
                    ui.label(format!("{:.1} {}", s.score, s.workload.unit()));
                    ui.label(format!("{:+.1} %", (s.score / base.max(1e-9) - 1.0) * 100.0));
                    ui.label(if s.background == "Nothing" { "-".into() } else { format!("{:.2}", s.fps) });
                    ui.label(if s.background == "Nothing" { "-".into() } else { format!("{:.2} cores", s.cores_used) });
                    ui.label(match s.verified {
                        None => RichText::new("-"),
                        Some(true) => RichText::new("identical").color(GREEN),
                        Some(false) => RichText::new("DIFFERENT").color(RED),
                    });
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
            let ws: Vec<Workload> = [Workload::Compute, Workload::Memory].into_iter().filter(|w| self.fsegs.iter().any(|s| s.workload == *w)).collect();
            let mut charts: Vec<BarChart> = vec![];
            for (bi, (bg, col)) in [("Nothing", C_NONE), ("Card", C_CARD), ("CPU (DDR5)", C_DDR5)].into_iter().enumerate() {
                let bars: Vec<Bar> = ws
                    .iter()
                    .enumerate()
                    .filter_map(|(wi, w)| {
                        let base = self.fsegs.iter().find(|b| b.workload == *w && b.background == "Nothing")?.score;
                        let s = self.fsegs.iter().find(|b| b.workload == *w && b.background == bg)?;
                        Some(Bar::new(wi as f64 * 4.0 + bi as f64, 100.0 * s.score / base.max(1e-9)).width(0.9).name(w.name()))
                    })
                    .collect();
                charts.push(BarChart::new(bars).color(col).name(format!("background: {bg}")));
            }
            ui.label("Benchmark score with each background job (% of running alone):");
            Plot::new("free").height(200.0).legend(Legend::default()).allow_scroll(false).allow_drag(false).include_y(0.0).include_y(105.0).show(ui, |p| {
                for c in charts {
                    p.bar_chart(c);
                }
            });
        }
        if self.confirm_free {
            egui::Window::new("Run the comparison?").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ui.ctx(), |ui| {
                ui.label("The card will write into PC memory (DMA) during its runs, inside the driver's fenced buffer.");
                ui.label("It also loads every CPU core. Save your work first. Uses about 4 GB of RAM.");
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Start").strong()).clicked() {
                        self.confirm_free = false;
                        self.fsegs.clear();
                        self.frunning = true;
                        self.fstatus = "running".into();
                        let mut c = self.fcfg.clone();
                        c.workloads = [(self.fw_compute, Workload::Compute), (self.fw_memory, Workload::Memory)].into_iter().filter(|x| x.0).map(|x| x.1).collect();
                        let _ = tx.send(Cmd::FreeRun(c));
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm_free = false;
                    }
                });
            });
        }
    }
}

/// A titled, framed block.
fn section(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::group(ui.style()).inner_margin(10.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).strong().size(15.0));
        ui.add_space(4.0);
        add(ui);
    });
    ui.add_space(6.0);
}

/// One big number with a plain explanation under it.
fn tile(ui: &mut egui::Ui, v: &str, label: &str) {
    ui.vertical(|ui| {
        ui.label(RichText::new(v).size(22.0).strong());
        ui.label(RichText::new(label).color(GREY).small());
    });
}

/// Labelled horizontal bar scaled to `max`.
fn hbar(ui: &mut egui::Ui, name: &str, v: f64, max: f64, col: Color32, text: &str) {
    ui.horizontal(|ui| {
        ui.add_sized([110.0, 18.0], egui::Label::new(RichText::new(name).color(col)));
        let full = (ui.available_width() - 10.0).max(50.0);
        let w = (full * 0.55 * (v / max.max(1e-9)) as f32).max(2.0);
        let (r, _) = ui.allocate_exact_size(egui::vec2(w, 14.0), egui::Sense::hover());
        ui.painter().rect_filled(r, 2.0, col);
        ui.label(RichText::new(text).small());
    });
}

fn big(ui: &mut egui::Ui, v: &str, label: &str) {
    ui.vertical(|ui| {
        ui.label(RichText::new(v).size(22.0).strong());
        ui.label(RichText::new(label).color(GREY).small());
    });
    ui.add_space(14.0);
}
