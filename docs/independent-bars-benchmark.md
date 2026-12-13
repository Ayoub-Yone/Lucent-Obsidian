# Liquid Glass benchmark

| Build | CPU (% of machine) | Working set (MiB) | Private commit (MiB) | Dedicated VRAM (MiB) | Shared GPU memory (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Before · one bar | 1.17 | 151.75 | 167.93 | 44.29 | 47.03 |
| After · one bar | 1.10 | 147.98 | 167.72 | 44.28 | 47.03 |
| After · two bars | 2.00 | 160.11 | 198.75 | 65.05 | 53.19 |

Windows 11 Pro build 26300, Ryzen 5 3600 with 12 logical processors, GeForce RTX 4060 Ti, one 1920 × 1080 display. Compared isolated Rust 1.100.1 Release builds. The reference is `4959745`, the head of the workspace branch before independent bars. The candidate uses the independent-bars commit with the startup-resize fix. The harness leaves the Windows taskbar enabled and uses a separate database. Both builds used the same small clock-and-search layout on the top bar. The two-bar run added a clock-and-search dock at the bottom. Both display edges had the same 30 Hz animated backdrop workload across the runs.

Each mode has two approximately 20-second samples after a five-second warm-up, with 41 observations per run. CPU is the change in process CPU time divided by elapsed time and logical processor count. Working set and private commit are process counters. Dedicated and shared GPU memory are WDDM process counters. The table shows the median of the two run values. The harness confirmed a 208 × 122 first DXGI crop on the top bar and a 166 × 112 first crop on the bottom bar, when present. It rejected runs with changed foreground or bar visibility.

The final baseline sample was repeated with the same workload after Windows reused a PID. The harness now reads only the log lines appended after each launch. An earlier attempt with the reference bar at the bottom entered fallback and was excluded. The candidate's resize fix started both bars with live capture.

The differences between single-bar runs are small given the sample count and run-to-run spread. Adding a second animated bar to the candidate cost about **0.91 CPU percentage points**, **12.13 MiB working set**, and **20.77 MiB dedicated VRAM** on this fixture. The renderer shares desktop duplication on the measured display. Each bar still needs a separate surface, a crop and its own redraws. Interactive dual-monitor, idle and battery measurements remain open.

[Per-run measurements and executable hashes](independent-bars-benchmark.json).
