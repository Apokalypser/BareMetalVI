# Status (numbers only)

Rows come from `tools/macos/bench.sh --rows`, which reads `tools/macos/run-summary.sh` output for each run log. Scene: the house scene, a saved profile copied fresh for every run and driven by a fixed key script (Enter at 35 s and 100 s). Each run is headless with the host's default switches, 280 seconds, 3 runs, console model series-s (the launcher fixes it). Machine: Mac17,8 (MacBook Pro, Apple M5 Pro), 48 GB. The runs went through the shared queue one at a time; the queue's launcher normally sets six non-default switches, so each was set back to its built-in default (empty or the equivalent value; the output size and upscaler switches log a harmless "expected" line when empty). Peak memory is the largest process footprint on the draw-count lines, sampled every 64 frames. P10 fps is taken from the run summary's frame-rate rows. Seconds to world is `-` because the world-frame line needs a capture switch these runs do not set. Date: 2026-12-01.

| commit | scene | mode | median fps | p10 fps | seconds to world | refused programs | draws without a pipeline | GPU errors | ended | peak memory |
|---|---|---|---|---|---|---|---|---|---|---|
| 76c23fa63 | house | headless | 30.0 | 25.5 | - | 27 | 0 (0.0%) | 0 | time limit | 12298 MB |
| 76c23fa63 | house | headless | 30.0 | 19.4 | - | 90 | 27912 (2.0%) | 0 | time limit | 15676 MB |
| 76c23fa63 | house | headless | 30.0 | 20.7 | - | 88 | 23790 (1.8%) | 0 | watchdog/kill line | 15790 MB |

spread: median fps 30.0-30.0

Run 1 shows far fewer recorded draws than runs 2 and 3 (its last draw-count line has a very small count); read its draw columns with care.
