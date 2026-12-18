//! MCPU Lab: one window for the card. Card status (live, read-only), Validate (is it doing its job, exactly and
//! safely), and the showcases (planned, see plans\mcpu-lab-gui-plan.md).
#![windows_subsystem = "windows"]
mod race;
mod checks;
mod showcase;
mod syslog;
mod ui_show;
mod worker;

use eframe::egui::{self, Color32, RichText};
use egui_plot::{Bar, BarChart, Plot};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use worker::{Cmd, Ev, Row, Status, Verdict};

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Status,
    Validate,
    Race,
    Mirror,
    Free,
    Timing,
    Search,
}

struct App {
    tab: Tab,
    tx: Sender<Cmd>,
    rx: Receiver<Ev>,
    cancel: Arc<AtomicBool>,
    status: Status,
    live: bool,
    running: bool,
    confirm: Option<checks::Config>,
    full: bool,
    rows: Vec<Row>,
    log: Vec<String>,
    progress: (f32, String),
    frames_ms: Vec<f64>,
    result: Option<(bool, String)>,
    show: ui_show::ShowState,
    race: race::Race,
}

const GREEN: Color32 = Color32::from_rgb(60, 170, 90);
const RED: Color32 = Color32::from_rgb(210, 70, 60);
const GREY: Color32 = Color32::from_rgb(140, 140, 140);
const BLUE: Color32 = Color32::from_rgb(90, 140, 210);

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let (tx, wrx) = channel();
        let (wtx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (c2, ctx) = (cancel.clone(), cc.egui_ctx.clone());
        std::thread::spawn(move || worker::run(wrx, wtx, c2, ctx));
        App {
            tab: Tab::Status, tx, rx, cancel, status: Status::default(), live: true, running: false, confirm: None, full: false,
            rows: vec![], log: vec![], progress: (0.0, String::new()), frames_ms: vec![], result: None, show: ui_show::ShowState::new(), race: race::Race::new(),
        }
    }

    fn pump(&mut self) {
        while let Ok(e) = self.rx.try_recv() {
            match e {
                Ev::Status(s) => self.status = s,
                Ev::Row(r) => self.rows.push(r),
                Ev::Progress(f, w) => self.progress = (f, w),
                Ev::Frames(v) => self.frames_ms = v,
                Ev::Done { pass, report } => {
                    self.running = false;
                    self.log.push(format!("validation {} - report: {report}", if pass { "PASSED" } else { "FAILED" }));
                    self.result = Some((pass, report));
                }
                Ev::MirrorState(s) => {
                    self.log.push(format!("mirror: {s}"));
                    self.show.on_state(s);
                }
                Ev::Mirror(f) => self.show.on_frame(f),
                Ev::Verified { ok, detail } => {
                    self.log.push(format!("mirror check: {} - {detail}", if ok { "identical" } else { "FAILED" }));
                    self.show.on_verified(ok, detail);
                }
                Ev::RaceState(s) => {
                    self.log.push(format!("race: {s}"));
                    self.race.on_state(s);
                }
                Ev::Round(r) => self.race.on_round(r),
                Ev::RaceDone { ok, detail } => {
                    self.log.push(format!("race: done - {detail}"));
                    let _ = ok;
                    self.race.on_done(ok, detail);
                }
                Ev::FreeSeg(s) => self.show.on_free_seg(s),
                Ev::FreeDone(s) => {
                    self.log.push(format!("keeps-your-PC-free: {s}"));
                    self.show.on_free_done(s);
                }
            }
        }
    }

    fn light(ui: &mut egui::Ui, on: bool, text: &str) {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
        ui.painter().circle_filled(rect.center(), 5.5, if on { GREEN } else { RED });
        ui.label(text);
    }

    fn status_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("Card status");
        ui.label("Live, read-only. Nothing here changes the card.");
        ui.add_space(6.0);
        let s = self.status.clone();
        if !s.open {
            ui.colored_label(RED, format!("Card not available: {}", s.error));
            ui.label("Is the PC freshly restarted with the card image flashed, and is another tool (scn2-host) holding the card?");
        }
        egui::Grid::new("st").striped(true).num_columns(2).spacing([24.0, 6.0]).show(ui, |ui| {
            ui.label("Card connected");
            ui.horizontal(|ui| Self::light(ui, s.open, if s.swapped { "yes (byte-swapped PCIe image, handled)" } else { "yes" }));
            ui.end_row();
            ui.label("DDR3 ready");
            ui.horizontal(|ui| Self::light(ui, s.scn2 & 0x10 != 0, &format!("status {:#x}", s.scn2)));
            ui.end_row();
            ui.label("DMA ring (driver)");
            ui.horizontal(|ui| Self::light(ui, s.armed, &format!("{} KiB at bus {:#x}, armed {}", s.ring_kib, s.ring_bus, s.armed)));
            ui.end_row();
            let fence_ok = s.open && s.card_base as u64 == s.ring_bus && s.ring_kib > 0 && (1u64 << s.card_log2) == (s.ring_kib as u64) << 10;
            ui.label("Card fence matches driver");
            ui.horizontal(|ui| Self::light(ui, fence_ok, &format!("base {:#x}, size 2^{}", s.card_base, s.card_log2)));
            ui.end_row();
            ui.label("Safety fence");
            ui.horizontal(|ui| {
                let clean = s.open && s.fence & 0xffff == 0 && s.fence >> 16 & 0xff == 0 && s.fence >> 30 & 1 == 0 && s.viol == 0;
                Self::light(ui, clean, &format!(
                    "refused bursts {}, watchdog {}, ring violations {}, bridge dead {}",
                    s.fence & 0xffff, s.fence >> 16 & 0xff, s.viol, s.fence >> 30 & 1
                ))
            });
            ui.end_row();
            ui.label("Anomalies");
            ui.horizontal(|ui| Self::light(ui, s.open && s.anomalies == 0, &s.anomalies.to_string()));
            ui.end_row();
            ui.label("Frames / line writes");
            ui.label(format!("{} / {}", s.frames, s.line_writes));
            ui.end_row();
            ui.label("Last sync: lines sent");
            ui.label(s.lines_sent.to_string());
            ui.end_row();
            ui.label("Ring write / read pointer");
            ui.label(format!("{} / {}  ({})", s.wp, s.rp, if s.wp == s.rp { "drained" } else { "data pending" }));
            ui.end_row();
            ui.label("Sync operations");
            ui.label(s.ops.to_string());
            ui.end_row();
        });
        ui.add_space(10.0);
        if ui.checkbox(&mut self.live, "Live status (holds the card; untick to let command-line tools use it)").changed() {
            let _ = self.tx.send(Cmd::SetLive(self.live));
        }
    }

    fn validate_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("Validate: is the card doing its job?");
        ui.label("Every check is compared against an independent full 1 GB readback on the PC, not against the card's own counters.");
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!self.running && !self.show.busy() && !self.race.running(), |ui| {
                ui.radio_value(&mut self.full, false, "Quick (100 frames, ~1.5 min)");
                ui.radio_value(&mut self.full, true, "Full (2000 frames, ~6 min)");
                if ui.button(RichText::new("Run validation").strong()).clicked() {
                    self.confirm = Some(if self.full { checks::Config::full() } else { checks::Config::quick() });
                }
            });
            if self.running && ui.button("Cancel").clicked() {
                self.cancel.store(true, Ordering::Relaxed);
            }
        });
        if self.running || self.result.is_some() {
            ui.add(egui::ProgressBar::new(self.progress.0).text(self.progress.1.clone()));
        }
        if let Some((pass, path)) = &self.result {
            ui.label(RichText::new(if *pass { "ALL CHECKS PASSED" } else { "SOME CHECKS FAILED" }).size(20.0).strong().color(if *pass { GREEN } else { RED }));
            ui.label(format!("Report saved: {path}"));
        }
        ui.add_space(6.0);
        egui::ScrollArea::vertical().id_salt("rows").max_height(ui.available_height() - 230.0).show(ui, |ui| {
            egui::Grid::new("rows").striped(true).num_columns(3).spacing([14.0, 8.0]).show(ui, |ui| {
                for r in &self.rows {
                    let (t, c) = match r.verdict {
                        Verdict::Pass => ("PASS", GREEN),
                        Verdict::Fail => ("FAIL", RED),
                        Verdict::Info => ("INFO", BLUE),
                        Verdict::Skipped => ("SKIP", GREY),
                    };
                    ui.label(RichText::new(t).strong().color(c));
                    ui.label(RichText::new(&r.name).strong());
                    ui.label(&r.detail);
                    ui.end_row();
                }
            });
        });
        if !self.frames_ms.is_empty() {
            ui.label("Time per frame during the long run (ms), histogram:");
            let (lo, hi) = self.frames_ms.iter().fold((f64::MAX, 0f64), |(a, b), &x| (a.min(x), b.max(x)));
            let nb = 40usize;
            let w = ((hi - lo) / nb as f64).max(0.01);
            let mut counts = vec![0u32; nb + 1];
            for &x in &self.frames_ms {
                counts[(((x - lo) / w) as usize).min(nb)] += 1;
            }
            let bars: Vec<Bar> = counts.iter().enumerate().map(|(i, &n)| Bar::new(lo + (i as f64 + 0.5) * w, n as f64).width(w * 0.9)).collect();
            Plot::new("hist").height(150.0).allow_scroll(false).allow_drag(false).show(ui, |p| p.bar_chart(BarChart::new(bars).color(BLUE)));
        }
    }

    fn planned(ui: &mut egui::Ui, title: &str, what: &str, needs: &str) {
        ui.heading(title);
        ui.add_space(6.0);
        ui.label(what);
        ui.add_space(6.0);
        ui.colored_label(GREY, format!("Planned. {needs}"));
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _f: &mut eframe::Frame) {
        self.pump();
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("MCPU Lab");
                ui.separator();
                let s = &self.status;
                Self::light(ui, s.open && s.scn2 & 0x10 != 0, if s.open { "card ready" } else { "card not available" });
                if self.running {
                    ui.separator();
                    ui.spinner();
                    ui.label(&self.progress.1);
                }
            });
        });
        egui::SidePanel::left("nav").resizable(false).default_width(190.0).show(ctx, |ui| {
            ui.add_space(6.0);
            ui.selectable_value(&mut self.tab, Tab::Status, "Card status");
            ui.selectable_value(&mut self.tab, Tab::Validate, "Validate");
            ui.separator();
            ui.label(RichText::new("Showcases").color(GREY));
            ui.selectable_value(&mut self.tab, Tab::Race, "Spot the difference");
            ui.selectable_value(&mut self.tab, Tab::Mirror, "Change mirror");
            ui.selectable_value(&mut self.tab, Tab::Free, "Keeps your PC free");
            ui.selectable_value(&mut self.tab, Tab::Timing, "Steady timing");
            ui.selectable_value(&mut self.tab, Tab::Search, "Pattern search");
        });
        egui::TopBottomPanel::bottom("log").resizable(true).default_height(90.0).show(ctx, |ui| {
            egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                for l in &self.log {
                    ui.monospace(l);
                }
            });
        });
        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            Tab::Status => self.status_tab(ui),
            Tab::Validate => self.validate_tab(ui),
            Tab::Race => {
                let busy = self.running || self.show.busy();
                egui::ScrollArea::vertical().show(ui, |ui| self.race.ui(ui, &self.tx, &self.cancel, busy));
            }
            Tab::Mirror => {
                let busy = self.running || self.show.free_running() || self.race.running();
                egui::ScrollArea::vertical().show(ui, |ui| self.show.mirror_tab(ui, &self.tx, busy));
            }
            Tab::Free => {
                let busy = self.running || self.show.mirror_running() || self.race.running();
                egui::ScrollArea::vertical().show(ui, |ui| self.show.free_tab(ui, &self.tx, &self.cancel, busy));
            }
            Tab::Timing => Self::planned(ui, "Steady timing", "Response-time histograms, card vs CPU, with a button that loads the PC.", "Needs a small card feature (new build)."),
            Tab::Search => Self::planned(ui, "Pattern search", "Many patterns searched over 1 GB at once: each side searches its own copy; the card's time should stay flat as patterns are added, the CPU's should climb. The measured crossover is shown as it is.", "Needs new card logic (several builds)."),
        });
        if let Some(cfg) = self.confirm.clone() {
            egui::Window::new("Start validation?").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label("This run makes the card write into PC memory (DMA), inside the driver's fenced buffer.");
                ui.label("Save your work first. It uses about 3 GB of RAM while it runs.");
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Start").strong()).clicked() {
                        self.rows.clear();
                        self.frames_ms.clear();
                        self.result = None;
                        self.running = true;
                        self.progress = (0.0, "starting".into());
                        self.log.push(format!("validation started ({} soak frames)", cfg.soak_frames));
                        let _ = self.tx.send(Cmd::Validate(cfg.clone()));
                        self.confirm = None;
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm = None;
                    }
                });
            });
        }
    }
}

fn main() -> eframe::Result<()> {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1150.0, 780.0]).with_title("MCPU Lab"),
        ..Default::default()
    };
    eframe::run_native("MCPU Lab", opts, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
