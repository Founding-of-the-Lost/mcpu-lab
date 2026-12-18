# mcpu-lab

A Windows app (one window, one `.exe`) for the MCPU change-filter card. It shows whether the card works, checks
that it does its job exactly and safely, and runs visual side-by-side demos: the card vs your own CPU doing the same
job. The rule for every demo: a level playing field, and a number is shown only when its correctness check passed.

Technically: Rust + egui/eframe (glow renderer). A worker thread talks to the card through the `mcpubar` driver,
using the `scn2-host` library from [mcpu-change-filter](https://github.com/Founding-of-the-Lost/mcpu-change-filter). The exe
requests Administrator rights (embedded manifest), because the driver only opens for administrators.

## Tabs

| Tab | What it shows |
|---|---|
| **Card status** | Live, read-only: card detected, image, DDR3 ready, DMA ring and fence, watchdog / refusal / violation counters. Changes nothing on the card. |
| **Validate** | One button, PASS/FAIL per row, always against an independent full 1 GB readback on the PC (not the card's own counters): every change arrives, only changes are sent, long run stays exact, heavy load (50 %) stays exact, the checker catches a flipped byte and a missed update, DMA fence never tripped, no card anomalies, Windows System log clean. Also a per-frame time breakdown (card writes / sync / PC side). Writes a text report. |
| **Spot the difference** | A race. Each round, 50 small changes (4 KB each) are hidden in 1 GB. The card's side: its writer makes them in the card's DDR3 and the card delivers them to the PC's copy. The CPU's side: the same number of changes in the PC's own DDR5, found by comparing all 1 GB (all threads by default). Making the changes is not timed on either side; finding and delivering is. 40 rounds by default (1-50), each measured for real, then replayed in slow motion on a 64x62 grid of squares at the same scale for both sides. At the end both copies are checked against the real data. |
| **Change mirror** | 1 GB that keeps changing, and a PC copy that must match after every update. Pick who finds the changes: the card, the CPU with the data already in DDR5, or the CPU after copying 1 GB over PCIe. Sliders for change rate, clumping, CPU threads, sleep vs spin wait, updates per second. Live heat map (one dot = 4 KB), time and CPU cost per update, a Verify button, and a comparison table across methods. |
| **Keeps your PC free** | A benchmark (integer compute or memory streaming, all cores) runs while a 1 GB copy is kept up to date in the background at the same rate, either by the card or by the CPU. Shows how much of the PC is left for the benchmark. Each copy is checked exact after its run. |
| Steady timing | Planned (needs a small card feature). |
| Pattern search | Planned (needs new card logic). |

## Status

- Card status and Validate: run on hardware; an example report is in
  [results/validate-20261210-031319.txt](results/validate-20261210-031319.txt) (PASS, 100 soak frames at 1 %).
- Spot the difference: run on hardware (2026-12-09). Typical round (50 changed 4 KB blocks spread over the 1 GB buffer): the card
  found and delivered them in about 1.9 ms; the CPU diffing its own DDR5 copy took about 27.8 ms. Only the
  "find the changes" step is timed on both sides (making the changes is not). Both copies verified exact afterwards.
  No saved log is included.
- Change mirror, Keeps your PC free: implemented and run on the author's PC; no saved results are included here.
- Steady timing, Pattern search: placeholders only.

What to expect, honestly: with the data already in PC memory, a modern CPU beats this card at 1 % changes and
above (see the mcpu-change-filter README). The card's PCIe Gen1 x1 link moves about 141 MB/s. The card wins on
CPU time left free and at very low change rates, and when the data is produced on the card. The demos show the
measured numbers either way.

## Requirements

- Kintex-7 Base C card flashed with the **v38 image** from mcpu-change-filter, after a full power cycle.
- The v38 `mcpubar.sys` driver installed (test-signed: Windows test signing must be on).
- DDR3 initialised for this boot: `ddrinit.exe COMn 1024 fast` (from [k7-ddr3](https://github.com/Founding-of-the-Lost/k7-ddr3)),
  which sets SCN2 "ready" only after a clean 1 GiB BIST.
- Run as Administrator. Close `scn2-host` first (only one program can hold the card).
- Free RAM: about 3 GB for Validate, 1-2 GB for Change mirror, more for Spot the difference (card copy + 1 GB DDR5 world).
- The validation and demos make the card write into PC memory (DMA), always inside the driver's fenced ring. The
  app asks before starting; save your work first.

## Build

The `scn2-host` dependency comes from the sibling repo as a Cargo **git dependency** (Cargo finds the package by name
inside `mcpu-change-filter`). Before the first build, replace `OWNER` in `Cargo.toml` with the account that hosts
that repo. If you have both repos checked out side by side, switch to the commented `path = ...` line instead.
`Cargo.lock` was made with the old path dependency; Cargo updates that entry on the first build.

Native, on Windows (MSVC or GNU Rust toolchain):

```sh
cargo build --release          # target/release/mcpu-lab.exe
```

Cross-compile from WSL/Linux (what the author uses):

```sh
./labbuild.sh                  # x86_64-pc-windows-gnu + mingw-w64 linker -> ./MCPU-Lab.exe
```

`labbuild.sh` puts the Cargo target dir on the Linux side (`CARGO_TARGET_DIR`, default `/opt/mcpu-lab-target`)
because builds on `/mnt/c` are slow.

## Layout

```
src/main.rs       window, tabs, Card status + Validate UI
src/worker.rs     background thread: card access, mirror / race / PC-free jobs
src/checks.rs     validation suite
src/race.rs       "Spot the difference"
src/ui_show.rs    "Change mirror" and "Keeps your PC free" UI
src/showcase.rs   host-side 1 GB world in DDR5, thread CPU accounting, benchmark workloads
src/syslog.rs     Windows System event log check
build.rs          embeds the requireAdministrator manifest
labbuild.sh       cross-build script
docs/             the GUI plan
results/          example validation report
```

## Related repos

- [mcpu-change-filter](https://github.com/Founding-of-the-Lost/mcpu-change-filter): the card design, driver variant and `host-scn2` library this app uses.
- [k7-ddr3](https://github.com/Founding-of-the-Lost/k7-ddr3): DDR3 init tool (`ddrinit`).
- [k7-pcie-driver](https://github.com/Founding-of-the-Lost/k7-pcie-driver): the Windows test-signed driver.
- [k7-pcie-endpoint](https://github.com/Founding-of-the-Lost/k7-pcie-endpoint): the PCIe endpoint base.
- [mcpu-notes](https://github.com/Founding-of-the-Lost/mcpu-notes): project hub (idea, retrospective, reviews).

License: MIT, see `LICENSE`. Copyright (c) 2026 Founding-of-the-Lost. Third-party parts keep their own licenses: files adapted from LiteX/LitePCIe/LiteDRAM keep their BSD-2-Clause notices, and anything derived from the UCI handwritten-digits dataset stays under CC BY 4.0 with its attribution. No AMD/Xilinx files are included.
