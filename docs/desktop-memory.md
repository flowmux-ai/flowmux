<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Flowmux desktop memory comparison, 2026-12-20

We compared [GTK 0.16.3](https://github.com/flowmux-ai/flowmux/releases/tag/v0.16.3)
with the [Electron 0.17.0 packages built from a60cb9bf](https://github.com/flowmux-ai/flowmux/actions/runs/50631622186).
Electron used more memory at startup on both systems. Adding eleven idle
tabs cost less with Electron. After 60,000 lines of output, the macOS GTK
host alone accounted for 122.3 MiB and Electron used less memory overall.
Ubuntu still favored GTK.

These packages predate the limit on the terminal's GPU glyph cache. Before that
limit, long output with many colors could fill more than 1 GiB of GPU memory.
Flowmux now clears the cache at about 8 million pixels, or at up to 32 million
while output refills it quickly.

## Whole app and shells

All measurements are in MiB. Compare the two apps within each OS. macOS
reports the sum of physical footprints (`ri_phys_footprint`). Linux reports
proportional set size (PSS), which divides shared pages among their users.
Summing RSS can count a shared page several times. For example, on Ubuntu
the initial RSS totals were 317.9 and 710.5 MiB, while PSS differed by 50.4 MiB.

| Stage | macOS GTK | macOS Electron | Ubuntu GTK | Ubuntu Electron |
| --- | ---: | ---: | ---: | ---: |
| 1 idle tab | 59.3 | 128.7 | 269.3 | 319.7 |
| 4 idle tabs | 90.7 | 156.0 | 299.1 | 333.2 |
| 12 idle tabs | 167.2 | 183.7 | 324.6 | 363.2 |
| 12 tabs after output | 298.0 | 212.1 | 329.1 | 382.4 |
| 12 tabs after further idle time | 293.7 | 202.0 | 329.1 | 374.9 |
| 1 tab left after closing 11 | 55.8 | 149.7 | 298.9 | 354.4 |

We computed changes within each launch before taking the median across
launches. These differences can vary from subtracting the columns above.

| Change | macOS GTK | macOS Electron | Ubuntu GTK | Ubuntu Electron |
| --- | ---: | ---: | ---: | ---: |
| Mean per added idle tab, 1 to 12 | +9.87 | +4.96 | +5.00 | +3.97 |
| Output and settling, 12 tabs | +126.5 | +21.1 | +4.5 | +11.7 |
| Closing 11 tabs | −239.0 | −51.4 | −28.3 | −20.6 |
| Final single tab relative to startup | −6.0 | +20.5 | +29.9 | +35.2 |

## What changed with tab count

On macOS, GTK ran 23 `flowmuxctl` processes and a separate host with 12 tabs.
The host grew from 10.8 to 122.3 MiB after output and exited when the extra
tabs closed. Electron's PTY host grew from 3.6 to 8.2 MiB. Its renderer used
40.0 MiB at startup, 71.3 MiB after output settled and 60.8 MiB after closing
11 tabs. The remaining tab still had scrollback. A single close cycle cannot
distinguish retained history, caches and allocator reuse from a leak.

On Ubuntu, GTK added a helper per tab. Electron kept eight non-shell
processes throughout the run.

## Method and scope

- Each OS used one disposable runner. We verified package checksums and
  launched each app three times with fresh profiles, in GTK/Electron,
  Electron/GTK and GTK/Electron order. We counted live Bash processes as
  well as tabs. On macOS we included GTK's launchd host and children by
  matching the profile's socket. The Electron host was also tracked by PID.
- We waited five seconds after the first tab was ready and three seconds
  at four and twelve tabs. We sent 5,000 colored lines of 63 visible ASCII
  characters to each tab in turn and verified its completion marker on
  screen. Sampling started five seconds after output, then again after
  another 15 seconds following that sample group. The final group started
  six seconds after closing eleven tabs.
- Each stage uses five samples spaced about 350 ms apart. The tables show
  the median of three launch medians. One initial macOS GTK sample omitted
  one exited process with zero RSS and no footprint reading. Excluding
  that entire sample would change 59.3 to 58.9 MiB.
- The shipped defaults produced different grid sizes. On macOS 15.8.3
  arm64, GTK used 100 × 40 and Electron 73 × 28. On Ubuntu 24.04.5 x86-64
  under Xvfb, GTK used 96 × 37 and Electron 96 × 38. Lines fit all four
  grids. This test covers Bash in one window. It does not measure AI agents,
  dedicated GPU memory, external window servers, peak startup or sustained
  leak rates. Windows had no comparable GTK package.

## Evidence

- [Per-launch medians and RSS](design-assets/desktop-memory-a60cb9bf.csv)
  and [360 samples](design-assets/desktop-memory-a60cb9bf-samples.csv).
  Sample component columns partition the primary metric by process group.
  Linux groups the truncated Electron process names together. Each sample
  index runs from 0 to 4 within its stage.
- [Ubuntu job](https://github.com/flowmux-ai/flowmux/actions/runs/50636415206/job/156246570650)
  and [measurement script](https://github.com/flowmux-ai/flowmux/blob/6a749f7339690cb3ab3228cb33e821d7d6e9e03b/scripts/compare-gtk-rss.py).
  Only the Ubuntu job from this run is included. The initial macOS probe
  missed shells outside the GTK process tree and failed its count check.
- [Corrected macOS run](https://github.com/flowmux-ai/flowmux/actions/runs/50637504294)
  and [measurement script](https://github.com/flowmux-ai/flowmux/blob/6ab5e9f31a9c2bc3e02124687a7d4ff675cca824/scripts/compare-gtk-rss.py).
  The rerun included the separate host, requested Bash explicitly for new
  tabs and waited for all shells to appear.
