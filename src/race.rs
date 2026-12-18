//! "Spot the difference": a few small changes are hidden in 1 GB. The CPU has to look through all of it to find
//! them; the card wrote each change down as it happened. Each round is measured for real, then replayed in slow
//! motion with both sides at the same speed.
use crate::showcase::{CELLS_H, CELLS_W};
use crate::worker::{Cmd, RaceCfg, RaceRound};
use eframe::egui::{self, Color32, Pos2, Rect, RichText, Stroke};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Instant;

const GW: usize = 64; // squares across
const GH: usize = 62; // squares down: 64 x 62 squares, 256 KB each = the 992 MB data area
const SQ_CELLS: usize = 8; // a square is 8 x 8 heat cells
const NSQ: usize = GW * GH;
const CPU_ROUND_SHOWN_MS: f64 = 2000.0; // one typical CPU round takes this long on screen

const C_CPU: Color32 = Color32::from_rgb(110, 170, 255);
const C_CARD: Color32 = Color32::from_rgb(70, 230, 130);
const GREY: Color32 = Color32::from_rgb(150, 150, 150);
const UNCHECKED: Color32 = Color32::from_rgb(28, 31, 38);
const CHECKED: Color32 = Color32::from_rgb(70, 74, 84);
const TARGET: Color32 = Color32::from_rgb(150, 60, 60);

struct Played {
    r: RaceRound,
    card: Vec<(usize, f64)>, // (square, real ms when the card delivers it)
    cpu: Vec<(usize, f64)>,  // (square, real ms when the CPU's search reaches it)
}

fn squares(cells: &[u32]) -> Vec<usize> {
    // first (lowest-address) cell per square, so the order follows memory order
    let mut first = vec![u32::MAX; NSQ];
    for &c in cells {
        let (x, y) = (c as usize % CELLS_W, c as usize / CELLS_W);
        let q = (y / SQ_CELLS).min(GH - 1) * GW + (x / SQ_CELLS).min(GW - 1);
        first[q] = first[q].min(c);
    }
    let mut v: Vec<(u32, usize)> = first.iter().enumerate().filter(|(_, f)| **f != u32::MAX).map(|(q, &f)| (f, q)).collect();
    v.sort();
    v.into_iter().map(|(_, q)| q).collect()
}

impl Played {
    fn new(r: RaceRound) -> Self {
        let span = (r.card_ms - r.card_from_ms).max(0.0);
        let cs = squares(&r.card_cells);
        let n = cs.len().max(1) as f64;
        let card = cs.iter().enumerate().map(|(i, &q)| (q, r.card_from_ms + span * (i as f64 + 1.0) / n)).collect();
        // the CPU's search covers the 1 GB at an even pace; a change is found when the search reaches its square
        let cpu = squares(&r.cpu_cells).into_iter().map(|q| (q, r.cpu_ms * (q as f64 + 1.0) / NSQ as f64)).collect();
        Played { r, card, cpu }
    }
}

pub struct Race {
    cfg: RaceCfg,
    running: bool,
    state: String,
    result: Option<(bool, String)>,
    rounds: Vec<Played>,
    start: Option<Instant>,
    slow: f64,
    confirm: bool,
}

impl Race {
    pub fn new() -> Self {
        let all = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        Race {
            cfg: RaceCfg { rounds: 40, spots: 50, threads: all },
            running: false,
            state: String::new(),
            result: None,
            rounds: vec![],
            start: None,
            slow: 1.0,
            confirm: false,
        }
    }
    pub fn running(&self) -> bool {
        self.running
    }
    pub fn on_state(&mut self, s: String) {
        self.state = s;
    }
    pub fn on_round(&mut self, r: RaceRound) {
        self.rounds.push(Played::new(r));
        if self.rounds.len() as u32 >= self.cfg.rounds {
            self.begin();
        }
    }
    fn begin(&mut self) {
        if self.rounds.is_empty() {
            return;
        }
        let mut c: Vec<f64> = self.rounds.iter().map(|p| p.r.cpu_ms).collect();
        c.sort_by(|a, b| a.partial_cmp(b).unwrap());
        self.slow = (CPU_ROUND_SHOWN_MS / c[c.len() / 2].max(1e-6)).max(1.0);
        self.start = Some(Instant::now());
    }
    pub fn on_done(&mut self, ok: bool, detail: String) {
        self.running = false;
        if self.start.is_none() {
            self.begin();
        }
        self.state = if detail.starts_with("stopped") { detail.clone() } else { "finished".into() };
        if !detail.starts_with("stopped") {
            self.result = Some((ok, detail));
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, tx: &Sender<Cmd>, cancel: &AtomicBool, other_busy: bool) {
        ui.heading("Spot the difference");
        ui.label(RichText::new(format!("Somewhere in 1 GB of memory, {} small pieces just changed. Who finds them all first?", self.cfg.spots)).size(17.0));
        ui.label("Your CPU has to look through the whole 1 GB to find them. The card wrote down every change as it happened, so it doesn't have to look.");
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!self.running, |ui| {
                ui.label("Changes per round");
                ui.add(egui::Slider::new(&mut self.cfg.spots, 5..=2000).logarithmic(true));
                ui.label("  Rounds");
                ui.add(egui::Slider::new(&mut self.cfg.rounds, 1..=50));
                let all = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
                ui.label("  CPU cores used");
                ui.add(egui::Slider::new(&mut self.cfg.threads, 1..=all));
            });
        });
        ui.horizontal(|ui| {
            if !self.running {
                if ui.add_enabled(!other_busy, egui::Button::new(RichText::new("▶ Start the race").strong().size(16.0))).clicked() {
                    self.confirm = true;
                }
            } else if ui.button(RichText::new("■ Stop").size(16.0)).clicked() {
                cancel.store(true, Ordering::Relaxed);
            }
            if !self.state.is_empty() {
                if self.running {
                    ui.spinner();
                }
                ui.label(RichText::new(&self.state).color(GREY));
            }
        });
        if let Some((ok, d)) = &self.result {
            ui.label(
                RichText::new(if *ok { format!("✔ Both copies checked against the real data, all 1 GB: {d}") } else { format!("✘ Copy check: {d}") })
                    .color(if *ok { C_CARD } else { Color32::from_rgb(230, 80, 70) })
                    .strong(),
            );
        }
        ui.separator();
        if self.rounds.is_empty() {
            ui.label(RichText::new("Press Start. Each round is measured for real first, then shown here in slow motion.").color(GREY));
        } else {
            self.arena(ui);
            self.tally(ui);
        }
        ui.add_space(8.0);
        ui.label(RichText::new("Fine print: only finding the changes and bringing the PC's copy up to date is timed, not making the changes. Times are measured each round; the order the squares light up in within a round is drawn evenly. With many thousands of changes the CPU catches up; try the slider. The Change mirror page has the full comparison.").small().color(GREY));
        if self.confirm {
            egui::Window::new("Start the race?").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ui.ctx(), |ui| {
                ui.label("The card will write into PC memory (DMA) inside the driver's fenced buffer.");
                ui.label("Save your work first. Uses about 3 GB of RAM while it runs.");
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Start").strong()).clicked() {
                        self.confirm = false;
                        self.running = true;
                        self.result = None;
                        self.rounds.clear();
                        self.start = None;
                        self.state = "starting".into();
                        let _ = tx.send(Cmd::RaceRun(self.cfg));
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm = false;
                    }
                });
            });
        }
    }

    fn arena(&mut self, ui: &mut egui::Ui) {
        let Some(t0) = self.start else {
            ui.label(RichText::new(format!("Measuring rounds: {} of {} done…", self.rounds.len(), self.cfg.rounds)).color(GREY));
            return;
        };
        let real = t0.elapsed().as_secs_f64() * 1e3 / self.slow; // real milliseconds on the shared race clock
        let n = self.rounds.len();
        // where each side is: it runs its measured rounds back to back and stops after the last one
        let pos = |ms: &dyn Fn(&Played) -> f64| {
            let total: f64 = self.rounds.iter().map(|p| ms(p)).sum();
            if real >= total {
                return (n, n - 1, ms(&self.rounds[n - 1]), total, true);
            }
            let mut rem = real;
            let mut i = 0;
            while i + 1 < n && rem >= ms(&self.rounds[i]) {
                rem -= ms(&self.rounds[i]);
                i += 1;
            }
            (i, i, rem, total, false)
        };
        let (cpu_done, ci, ct, cpu_total, cpu_fin) = pos(&|p: &Played| p.r.cpu_ms);
        let (card_done, ki, kt, card_total, card_fin) = pos(&|p: &Played| p.r.card_ms);
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("Race clock: {:.0} ms of real time", real.min(cpu_total.max(card_total)))).strong().size(16.0));
            ui.label(RichText::new(format!("   shown {:.0}× slower than real life, same clock for both", self.slow)).color(GREY));
            if ui.button("↻ Restart").clicked() {
                self.start = Some(Instant::now());
            }
            if !(cpu_fin && card_fin) && ui.button("⏭ Skip to the end").clicked() {
                let end = cpu_total.max(card_total) * self.slow;
                self.start = Instant::now().checked_sub(std::time::Duration::from_secs_f64(end / 1e3));
            }
        });
        ui.vertical_centered(|ui| {
            let (txt, col) = if cpu_fin && card_fin {
                if card_total <= cpu_total {
                    (format!("All {n} rounds: card {card_total:.0} ms, CPU {cpu_total:.0} ms. The card finished {:.1}× sooner", cpu_total / card_total.max(1e-9)), C_CARD)
                } else {
                    (format!("All {n} rounds: CPU {cpu_total:.0} ms, card {card_total:.0} ms. Your CPU finished {:.1}× sooner", card_total / cpu_total.max(1e-9)), C_CPU)
                }
            } else if card_fin {
                (format!("The card finished all {n} rounds in {card_total:.0} ms. Your CPU is on round {} of {n}…", cpu_done + 1), C_CARD)
            } else if cpu_fin {
                (format!("Your CPU finished all {n} rounds in {cpu_total:.0} ms. The card is on round {} of {n}…", card_done + 1), C_CPU)
            } else {
                (format!("Race to {n} rounds: CPU on round {} · card on round {}", cpu_done + 1, card_done + 1), if card_done >= cpu_done { C_CARD } else { C_CPU })
            };
            ui.label(RichText::new(txt).size(22.0).strong().color(col));
        });
        ui.columns(2, |cols| {
            let p = &self.rounds[ci];
            lane(&mut cols[0], &format!("Your CPU  ({} cores, data in DDR5)", p.r.threads), C_CPU, &p.cpu, p.r.cpu_ms, ct, true, cpu_done, n, cpu_fin.then_some(cpu_total));
            let p = &self.rounds[ki];
            lane(&mut cols[1], "The card", C_CARD, &p.card, p.r.card_ms, kt, false, card_done, n, card_fin.then_some(card_total));
        });
        ui.ctx().request_repaint();
    }

    fn tally(&mut self, ui: &mut egui::Ui) {
        if self.rounds.is_empty() {
            return;
        }
        let mut c: Vec<f64> = self.rounds.iter().map(|p| p.r.cpu_ms).collect();
        let mut k: Vec<f64> = self.rounds.iter().map(|p| p.r.card_ms).collect();
        c.sort_by(|a, b| a.partial_cmp(b).unwrap());
        k.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let (mc, mk) = (c[c.len() / 2], k[k.len() / 2]);
        let wins = self.rounds.iter().filter(|p| p.r.card_ms <= p.r.cpu_ms).count();
        let verdict = if mk <= mc { format!("the card is {:.1}× faster", mc / mk.max(1e-9)) } else { format!("your CPU is {:.1}× faster", mk / mc.max(1e-9)) };
        ui.add_space(6.0);
        ui.label(
            RichText::new(format!(
                "Measured: {} rounds. Card faster in {wins} of them. Typical round: CPU {mc:.1} ms, card {mk:.1} ms, so {verdict}. That's {:.0} rounds per second for your CPU vs {:.0} for the card.",
                self.rounds.len(),
                1000.0 / mc.max(1e-9),
                1000.0 / mk.max(1e-9)
            ))
            .size(16.0)
            .strong(),
        );
        let avg = |f: &dyn Fn(&Played) -> usize| self.rounds.iter().map(|p| f(p)).sum::<usize>() as f64 / self.rounds.len() as f64;
        ui.label(
            RichText::new(format!(
                "Slowest round: CPU {:.1} ms, card {:.1} ms. Spots per round on average: CPU {:.1}, card {:.1} (each side gets {} changes of 4 KB; one that straddles two squares counts as two spots).",
                c[c.len() - 1],
                k[k.len() - 1],
                avg(&|p: &Played| p.cpu.len()),
                avg(&|p: &Played| p.card.len()),
                self.cfg.spots
            ))
            .color(GREY),
        );
    }
}

/// One side of the race: the 1 GB as a grid of squares.
#[allow(clippy::too_many_arguments)]
fn lane(ui: &mut egui::Ui, title: &str, col: Color32, finds: &[(usize, f64)], total_ms: f64, real: f64, scans: bool, rounds_done: usize, n: usize, finished: Option<f64>) {
    let t = real.min(total_ms);
    let done = real >= total_ms;
    let found = finds.iter().filter(|f| f.1 <= t).count();
    ui.label(RichText::new(title).color(col).strong().size(17.0));
    match finished {
        Some(all) => {
            ui.label(RichText::new(format!("✔ Finished: {n} of {n}")).size(30.0).strong().color(col));
            ui.label(RichText::new(format!("all {n} rounds took {all:.0} ms")).size(15.0));
        }
        None => {
            ui.label(RichText::new(format!("Round {} of {n}", rounds_done + 1)).size(30.0).strong().color(col));
            ui.label(RichText::new(format!("this round: {t:.1} of {total_ms:.1} ms")).size(15.0));
        }
    }
    let looked = if scans { format!("Looked through: {:.0} of 992 MB", 992.0 * t / total_ms.max(1e-9)) } else { "Looked through: nothing, it kept notes".to_string() };
    ui.label(RichText::new(looked).size(15.0));
    ui.label(RichText::new(format!("Found: {found} of {}", finds.len())).size(15.0));
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, w * GH as f32 / GW as f32), egui::Sense::hover());
    let p = ui.painter_at(rect);
    let (sw, sh) = (rect.width() / GW as f32, rect.height() / GH as f32);
    let sq = |q: usize| {
        let (x, y) = ((q % GW) as f32, (q / GW) as f32);
        Rect::from_min_size(Pos2::new(rect.min.x + x * sw, rect.min.y + y * sh), egui::vec2(sw, sh))
    };
    // how far the CPU's search has got, as a share of the squares
    let reached = if scans { ((NSQ as f64) * t / total_ms.max(1e-9)) as usize } else { 0 };
    for q in 0..NSQ {
        p.rect_filled(sq(q).shrink(0.5), 1.0, if q < reached { CHECKED } else { UNCHECKED });
    }
    if scans && !done {
        let y = rect.min.y + (reached / GW) as f32 * sh;
        p.rect_filled(Rect::from_min_max(Pos2::new(rect.min.x, y), Pos2::new(rect.max.x, y + sh)), 0.0, col.gamma_multiply(0.6));
    }
    let fresh = total_ms * 0.08;
    for &(q, at) in finds {
        let r = sq(q);
        if at <= t {
            p.rect_filled(r.expand(1.0), 1.0, col);
            if !done && t - at < fresh {
                p.circle_stroke(r.center(), sw * 3.0, Stroke::new(2.5, col));
            }
        } else {
            p.rect_stroke(r.shrink(0.5), 1.0, Stroke::new(1.0, TARGET));
        }
    }
    ui.label(
        RichText::new(if done { format!("✔ All {} found in {total_ms:.1} ms", finds.len()) } else if scans { "searching…".into() } else { "receiving the changes…".into() })
            .color(if done { col } else { GREY })
            .size(15.0),
    );
    let _ = CELLS_H;
}
