# MCPU Lab: GUI for validation + showcases (requested 2026-12-09)

Goal (user's words): data that shows the card "is doing its job and works as intended", plus numerous visual
showcases of things that are normally hard where the card dominates **on a level playing field**. The user does
not want the card made to look better than the CPU. Everything should be easy to run from one GUI.

## App
Rust + egui/eframe, a single Windows exe (requireAdministrator: the mcpubar driver needs admin). Reuse the card
access code from v38\host-scn2 (Card, sync, swap fix, adopt_ring) and v38\ddr5-bench.

## Tabs
1. Card status: detect, image/version, DDR3 ready, fence/ring/watchdog counters live, Windows System-log DMA/IOMMU check.
2. Validate: one button, PASS/FAIL per row:
   - completeness (every written line sent) and no extras (sent / changed ~ 1)
   - full 1 GB readback byte-identical, negative controls (flip a byte, skip a line)
   - soak (10k+ frames), stress (ring nearly full, slow host, 100 % change), safety counters
   - latency breakdown from host timestamps + card clocks counter: card scan / PCIe link / Windows software
3. Showcase "Change mirror": live view of the 1 GB world. Card vs copy-over-PCIe vs DDR5-local, change-rate slider.
4. Showcase "Keeps your PC free": CPU benchmark score with no job / CPU mirroring / card mirroring. Needs a
   sleep-based host wait instead of busy polling.
5. Showcase "Steady timing": latency histograms card vs CPU under a load button. Needs a small card echo/timestamp
   feature (new build).
6. Showcase "Pattern search": N patterns over 1 GB, each side its own copy (card DDR3, CPU DDR5), only matches cross
   PCIe. The card should stay flat vs N and the CPU climb; show the measured crossover honestly. Needs new matcher
   logic (largest piece).
7. Results: every run saved with date, image, settings and hardware; CSV/report export.

## Rules
- A score is shown only when its validation gates pass; the validation state sits next to every number.
- Always show the fair baseline (DDR5-local) alongside the PCIe-copy baseline.
- Same DMA safeguards. Ask before flashes, test-signing changes and restarts.

## Order
1. Shell + Card status + Validate (no FPGA build).
2. Change mirror + Keeps-PC-free (current v38 c20 image, host-side sleep wait).
3. Steady timing (card build + flash).
4. Pattern search (card builds + flashes).
